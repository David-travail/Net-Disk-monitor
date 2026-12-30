//! Interface graphique du client NetDiskMonitor.
//!
//! Elle interroge périodiquement un ou plusieurs moteurs TCP (un onglet par moteur) et
//! affiche l'occupation des disques et les appareils du réseau dans une fenêtre eframe/egui.
//!
//! Fonctions :
//! - `EngineView::new` : ouvre l'onglet d'un moteur et démarre son interrogation.
//! - `EngineView::receive_updates` : applique les réponses reçues du moteur.
//! - `EngineView::show_monitoring_toggles` : active/désactive les surveillances.
//! - `EngineView::show_telegram_alerts_menu` : coche les événements notifiés sur Telegram.
//! - `EngineView::start_scan` : demande une analyse par disque ou par répertoire.
//! - `EngineView::show_directory_browser` : choisit les répertoires à analyser en
//!   parcourant les dossiers de la machine du moteur.
//! - `stacked_blocks` : répartit la hauteur entre blocs, avec poignées de redimensionnement.
//! - `EngineView::show_*` : dessinent chaque bloc (disques, fichiers, appareils, mouvements).
//! - `NetDiskMonitorApp::show_engine_tabs` / `show_engine_editor` : onglets des moteurs,
//!   ajout, modification et retrait ; la liste est enregistrée dans `config.toml` (`moteurs`).
//! - `NetDiskMonitorApp::update` : dessine et actualise la fenêtre.
//! - `main` : ouvre la fenêtre graphique ; les arguments facultatifs
//!   (`NetDisk-ui 192.168.1.50:7878 192.168.1.51`) remplacent la liste de `config.toml`.
//! - `engines_to_open` : choisit les moteurs à ouvrir (arguments, `moteurs`, `adresse_moteur`).
//! - `normalize_engine_address` : vérifie une adresse et ajoute le port par défaut.
//! - `save_engine_list` : enregistre la liste des moteurs en conservant les commentaires.
//! - `announce_ui_closing` : prévient les moteurs de la fermeture de l'IHM (ils notifient Telegram).
//! - `NetDiskMonitorApp::set_theme` : change d'apparence (module `theme`) et l'enregistre.
//! - `NetDiskMonitorApp::show_engine_sidebar` / `show_key_figures` : barre latérale des
//!   moteurs (thème Barre latérale) et chiffres clés (thème Nuit).
//! - `start_status_polling` : exécute les demandes d'état périodiques en arrière-plan.
//! - `request_engine` : transmet une requête au moteur via TCP.
//! - `format_bytes` : convertit une taille en unité lisible.
//! - `formats_disk_sizes_in_human_readable_units` : teste le formatage des tailles.

mod theme;

use common::{
    Config, DeviceDetails, DiskDetails, EngineEntry, EngineUsage, LargeFileDetails,
    MessageClientToEngine, MessageEngineToClient, NetworkEventDetails, NetworkEventKind,
    TelegramAlerts, MAX_ALIAS_CHARS, MAX_DIRECTORY_ENTRIES,
};
use eframe::egui;
use egui_extras::{Column, TableBuilder};
use std::{
    collections::HashSet,
    path::Path,
    sync::{
        mpsc::{self, Receiver},
        Arc, Mutex,
    },
    time::Duration,
};
use theme::Theme;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpStream,
    sync::mpsc::{self as tokio_mpsc, UnboundedSender},
};

/// Fichier de configuration de l'IHM, lu dans le dossier courant.
const CONFIG_PATH: &str = "config.toml";
/// Délai maximal pour établir la connexion TCP avec le moteur.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// Délai maximal de réponse du moteur pour les requêtes rapides.
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Default)]
struct MonitorData {
    disks: Vec<DiskDetails>,
    devices: Vec<DeviceDetails>,
    network_events: Vec<NetworkEventDetails>,
    large_files: Vec<LargeFileDetails>,
    selected_paths: HashSet<String>,
    last_error: Option<String>,
    status_message: Option<(bool, String)>,
    is_working: bool,
    has_scanned: bool,
    was_over_threshold: bool,
    threshold_percent: f32,
    confirm_deletion: bool,
    /// Disques décochés par l'utilisateur : les autres (y compris les nouveaux) sont analysés.
    scan_excluded_disks: HashSet<String>,
    /// Dernière analyse demandée, relancée pour actualiser la liste après une suppression.
    last_scan: Option<ScanTarget>,
    /// Mode d'analyse affiché : par disque ou par répertoire.
    scan_mode: ScanMode,
    /// Répertoires choisis pour l'analyse par répertoire (chemins de la machine du moteur).
    scan_directories: Vec<String>,
    /// État des surveillances rapporté par le moteur (`None` tant qu'il n'a pas répondu).
    monitoring: Option<(bool, bool)>,
    /// Événements notifiés sur Telegram et présence des identifiants côté moteur
    /// (`None` tant que le moteur n'a pas répondu).
    telegram_alerts: Option<(TelegramAlerts, bool)>,
    /// Charge CPU et mémoire du processus moteur.
    engine_usage: Option<EngineUsage>,
    /// Problème de détection des appareils signalé par le moteur.
    network_warning: Option<String>,
}

/// Un moteur affiché dans un onglet : connexion, données reçues et dialogues ouverts.
///
/// Chaque moteur a son propre thread d'interrogation, qui tourne même lorsque son onglet
/// n'est pas affiché (le moteur voit donc l'IHM connectée et l'état reste à jour).
struct EngineView {
    /// Nom affiché dans l'onglet.
    name: String,
    /// Adresse `hôte:port` du moteur.
    address: String,
    updates: Receiver<Result<MessageEngineToClient, String>>,
    requests: UnboundedSender<MessageClientToEngine>,
    data: MonitorData,
    /// Au moins une réponse (ou erreur) a été reçue depuis le démarrage de l'onglet.
    has_answered: bool,
    minimum_file_size_mio: u64,
    maximum_files: usize,
    /// Appareil en cours de renommage, avec le texte saisi.
    alias_edit: Option<AliasEdit>,
    /// Fenêtre de choix des répertoires, si elle est ouverte.
    directory_browser: Option<DirectoryBrowser>,
    /// Dernier répertoire affiché, pour rouvrir la fenêtre au même endroit.
    last_browsed_directory: String,
}

/// Fenêtre principale : un onglet par moteur.
struct NetDiskMonitorApp {
    engines: Vec<EngineView>,
    /// Indice de l'onglet affiché.
    active: usize,
    configuration_error: Option<String>,
    /// Résultat du dernier enregistrement de la liste des moteurs (succès, message).
    engines_message: Option<(bool, String)>,
    /// Fenêtre d'ajout ou de modification d'un moteur, si elle est ouverte.
    engine_editor: Option<EngineEditor>,
    minimum_file_size_mio: u64,
    maximum_files: usize,
    refresh_interval: Duration,
    layout: BlockLayout,
    /// Apparence choisie, et dernière appliquée au contexte egui.
    theme: Theme,
    applied_theme: Option<Theme>,
    /// Adresses des moteurs ouverts, lues à la fermeture pour les prévenir.
    open_addresses: Arc<Mutex<Vec<String>>>,
}

/// Saisie en cours d'un moteur (ajout si `index` vaut `None`, sinon modification).
struct EngineEditor {
    index: Option<usize>,
    name: String,
    address: String,
    error: Option<String>,
    /// Le focus clavier a déjà été placé dans le premier champ.
    focused: bool,
}

/// Analyse demandée au moteur.
#[derive(Clone)]
enum ScanTarget {
    /// Points de montage (vide : tous les disques), avec la taille minimale configurée.
    Disks(Vec<String>),
    /// Répertoires choisis, sans taille minimale.
    Directories(Vec<String>),
}

/// Mode d'analyse choisi dans le bloc « Fichiers volumineux ».
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum ScanMode {
    #[default]
    Disks,
    Directories,
}

/// Navigation dans les répertoires de la machine du moteur.
#[derive(Default)]
struct DirectoryBrowser {
    /// Répertoire affiché ; vide pour la liste des disques.
    path: String,
    parent: Option<String>,
    directories: Vec<String>,
    truncated: bool,
    error: Option<String>,
    /// Une liste a été demandée au moteur et n'est pas encore arrivée.
    loading: bool,
    /// Chemin saisi à la main.
    typed_path: String,
}

/// Saisie en cours d'un nom personnalisé.
struct AliasEdit {
    device: DeviceDetails,
    text: String,
    /// Le focus clavier a déjà été placé dans le champ de saisie.
    focused: bool,
}

impl EngineView {
    /// Ouvre un onglet de moteur et démarre son thread d'interrogation.
    ///
    /// Entrées : `entry`, nom et adresse du moteur ; `config`, réglages de l'IHM.
    /// Sortie : vue du moteur, avec des données initialement vides.
    fn new(entry: &EngineEntry, config: &Config) -> Self {
        let (updates_tx, updates_rx) = mpsc::channel();
        let (requests_tx, requests_rx) = tokio_mpsc::unbounded_channel();
        start_status_polling(
            updates_tx,
            requests_rx,
            entry.adresse.clone(),
            Duration::from_secs(config.intervalle_actualisation_ihm_secondes),
        );
        Self {
            name: entry.nom.clone(),
            address: entry.adresse.clone(),
            updates: updates_rx,
            requests: requests_tx,
            data: MonitorData::default(),
            has_answered: false,
            minimum_file_size_mio: config.taille_min_fichier_volumineux_mio,
            maximum_files: config.nombre_max_fichiers_volumineux,
            alias_edit: None,
            directory_browser: None,
            last_browsed_directory: String::new(),
        }
    }

    fn entry(&self) -> EngineEntry {
        EngineEntry {
            nom: self.name.clone(),
            adresse: self.address.clone(),
        }
    }

    /// Prévient le moteur que l'onglet se ferme. Le thread d'interrogation transmet ce
    /// dernier message, puis s'arrête car `self` (et donc son canal) est abandonné.
    fn close(self) {
        let _ = self.requests.send(MessageClientToEngine::UiClosing);
    }

    /// Occupation du disque le plus plein, en pourcentage, avec son nom.
    fn fullest_disk(&self) -> Option<(f32, &str)> {
        self.data
            .disks
            .iter()
            .filter(|disk| disk.total_bytes > 0)
            .map(|disk| {
                (
                    disk.used_bytes as f32 / disk.total_bytes as f32 * 100.0,
                    disk.name.as_str(),
                )
            })
            .max_by(|a, b| a.0.total_cmp(&b.0))
    }

    /// Appareils qui répondent (hors machine du moteur) et appareils absents.
    fn device_counts(&self) -> (usize, usize) {
        let others = self.data.devices.iter().filter(|d| !d.cette_machine);
        let absent = others.clone().filter(|d| d.scans_manques > 0).count();
        (others.count() - absent, absent)
    }

    /// État résumé pour la pastille de l'onglet.
    fn health(&self) -> EngineHealth {
        if !self.has_answered {
            EngineHealth::Unknown
        } else if self.data.last_error.is_some() {
            EngineHealth::Unreachable
        } else if self.data.was_over_threshold {
            EngineHealth::Warning
        } else {
            EngineHealth::Ok
        }
    }

    /// Vide les réponses en attente et met à jour les données visibles.
    ///
    /// Entrées : `self`, état de l'interface ; `context`, contexte egui à réveiller.
    /// Sortie : aucune ; les erreurs reçues sont conservées pour affichage.
    fn receive_updates(&mut self) {
        while let Ok(update) = self.updates.try_recv() {
            self.has_answered = true;
            match update {
                Ok(MessageEngineToClient::StatusSnapshot {
                    disk_info,
                    connected_devices,
                    seuil_alerte_disque_pourcentage,
                    surveillance_disque_active,
                    surveillance_reseau_active,
                    alertes_telegram,
                    telegram_configure,
                    ressources_moteur,
                    avertissement_reseau,
                    network_events,
                }) => {
                    self.data.network_warning = avertissement_reseau;
                    self.data.engine_usage = ressources_moteur;
                    self.data.telegram_alerts = Some((alertes_telegram, telegram_configure));
                    self.data.network_events = network_events;
                    self.data.monitoring =
                        Some((surveillance_disque_active, surveillance_reseau_active));
                    self.data.disks = disk_info;
                    self.data.devices = connected_devices;
                    self.data.last_error = None;
                    self.data.threshold_percent = seuil_alerte_disque_pourcentage;
                    let full_disks: Vec<String> = self
                        .data
                        .disks
                        .iter()
                        .filter(|disk| {
                            disk.total_bytes > 0
                                && disk.used_bytes as f64 / disk.total_bytes as f64 * 100.0
                                    >= f64::from(seuil_alerte_disque_pourcentage)
                        })
                        .map(|disk| disk.name.clone())
                        .collect();
                    let over_threshold = !full_disks.is_empty();
                    if over_threshold && !self.data.was_over_threshold {
                        self.data.was_over_threshold = true;
                        // Analyse automatique limitée aux disques qui dépassent le seuil.
                        if !self.data.is_working
                            && self.start_scan(ScanTarget::Disks(full_disks.clone()))
                        {
                            self.data.status_message = Some((
                                true,
                                format!(
                                    "Seuil atteint : analyse des fichiers volumineux de {}…",
                                    full_disks.join(", ")
                                ),
                            ));
                        }
                    } else if !over_threshold {
                        self.data.was_over_threshold = false;
                    }
                }
                Ok(MessageEngineToClient::LargeFilesSnapshot { files }) => {
                    self.data.large_files = files;
                    self.data.selected_paths.clear();
                    self.data.is_working = false;
                    self.data.has_scanned = true;
                    self.data.last_error = None;
                }
                Ok(MessageEngineToClient::DirectoryListing {
                    path,
                    parent,
                    directories,
                    tronque,
                    erreur,
                }) => {
                    // Réponse ignorée si la fenêtre a été fermée entre-temps.
                    if let Some(browser) = &mut self.directory_browser {
                        if erreur.is_none() {
                            self.last_browsed_directory = path.clone();
                        }
                        *browser = DirectoryBrowser {
                            typed_path: path.clone(),
                            path,
                            parent,
                            directories,
                            truncated: tronque,
                            error: erreur,
                            loading: false,
                        };
                    }
                }
                Ok(MessageEngineToClient::ActionResult { success, message }) => {
                    self.receive_action_result(success, message, false);
                }
                Ok(MessageEngineToClient::FilesDeleted { success, message }) => {
                    self.receive_action_result(success, message, true);
                }
                Err(error) => {
                    self.data.is_working = false;
                    if let Some(browser) = self
                        .directory_browser
                        .as_mut()
                        .filter(|browser| browser.loading)
                    {
                        browser.loading = false;
                        browser.error = Some(error.clone());
                    }
                    self.data.last_error = Some(error);
                }
            }
        }
    }

    /// Affiche les cases d'activation des surveillances et transmet les changements au moteur.
    ///
    /// Les cases restent grisées tant que l'état du moteur n'est pas connu.
    fn show_monitoring_toggles(&mut self, ui: &mut egui::Ui) {
        let (mut disk, mut network) = self.data.monitoring.unwrap_or((false, false));
        let enabled = self.data.monitoring.is_some();
        let hover = format!(
            "S'applique au moteur « {} » et est enregistré dans son config.toml \
             (conservé à son redémarrage).",
            self.name
        );
        let disk_changed = theme::toggle(ui, enabled, &mut disk, "Surveillance disque")
            .on_hover_text(&hover)
            .changed();
        let network_changed = theme::toggle(ui, enabled, &mut network, "Surveillance réseau")
            .on_hover_text(&hover)
            .changed();
        if disk_changed || network_changed {
            match self.requests.send(MessageClientToEngine::SetMonitoring {
                disque: disk,
                reseau: network,
            }) {
                Ok(()) => self.data.monitoring = Some((disk, network)),
                Err(error) => {
                    self.data.last_error = Some(format!(
                        "Impossible de modifier les surveillances : {error}"
                    ));
                }
            }
        }
    }

    /// Affiche le menu des événements notifiés sur Telegram et transmet les changements au moteur.
    ///
    /// Le menu reste grisé tant que l'état du moteur n'est pas connu.
    fn show_telegram_alerts_menu(&mut self, ui: &mut egui::Ui) {
        let Some((mut alerts, configured)) = self.data.telegram_alerts else {
            ui.add_enabled(false, egui::Button::new("Alertes Telegram"));
            return;
        };
        let before = alerts;
        let mut send_test = false;
        ui.menu_button("Alertes Telegram", |ui| {
            if !configured {
                ui.colored_label(
                    colors::warning(ui),
                    "Telegram n'est pas configuré sur le moteur : aucun message ne sera envoyé.",
                );
                ui.separator();
            }
            ui.checkbox(
                &mut alerts.seuil_disque,
                "Seuil d'occupation disque atteint",
            );
            ui.checkbox(&mut alerts.nouvel_appareil, "Nouvel appareil sur le réseau");
            ui.checkbox(
                &mut alerts.connexion_deconnexion,
                "Connexion / déconnexion d'un appareil",
            );
            ui.checkbox(
                &mut alerts.demarrage_arret,
                "Démarrage / arrêt du moteur et de l'IHM",
            );
            ui.separator();
            ui.weak(format!(
                "Appliqué immédiatement et enregistré dans le config.toml du moteur « {} ».",
                self.name
            ));
            ui.separator();
            if ui
                .add_enabled(configured, egui::Button::new("Envoyer un message de test"))
                .on_hover_text("Le moteur envoie tout de suite un message et affiche le résultat.")
                .clicked()
            {
                send_test = true;
                ui.close_menu();
            }
        });
        if send_test {
            match self.requests.send(MessageClientToEngine::TestTelegram) {
                Ok(()) => {
                    self.data.status_message =
                        Some((true, "Envoi du message Telegram de test…".into()));
                }
                Err(error) => {
                    self.data.last_error = Some(format!(
                        "Impossible de demander le message de test : {error}"
                    ));
                }
            }
        }
        if alerts != before {
            match self
                .requests
                .send(MessageClientToEngine::SetTelegramAlerts(alerts))
            {
                Ok(()) => self.data.telegram_alerts = Some((alerts, configured)),
                Err(error) => {
                    self.data.last_error = Some(format!(
                        "Impossible de modifier les alertes Telegram : {error}"
                    ));
                }
            }
        }
    }

    fn receive_action_result(&mut self, success: bool, message: String, refresh_files: bool) {
        self.data.is_working = false;
        self.data.last_error = None;
        self.data.status_message = Some((success, message));
        if refresh_files {
            self.data.selected_paths.clear();
            if let Some(target) = self.data.last_scan.clone() {
                self.start_scan(target);
            }
        }
    }

    /// Demande au moteur une analyse par disque (liste vide : tous les disques, taille
    /// minimale configurée) ou par répertoire (sans taille minimale).
    ///
    /// Sortie : `true` si la demande a été transmise ; sinon l'erreur est affichée.
    fn start_scan(&mut self, target: ScanTarget) -> bool {
        let request = match &target {
            ScanTarget::Disks(disques) => MessageClientToEngine::ScanLargeFiles {
                disques: disques.clone(),
            },
            ScanTarget::Directories(repertoires) => MessageClientToEngine::ScanDirectories {
                repertoires: repertoires.clone(),
            },
        };
        self.data.last_scan = Some(target);
        match self.requests.send(request) {
            Ok(()) => {
                self.data.is_working = true;
                true
            }
            Err(error) => {
                self.data.last_error = Some(format!(
                    "Impossible d'envoyer la demande d'analyse : {error}"
                ));
                false
            }
        }
    }

    /// Efface les résultats de l'analyse affichés, sans toucher aux fichiers sur le disque.
    fn clear_large_files(&mut self) {
        self.data.large_files.clear();
        self.data.selected_paths.clear();
        self.data.has_scanned = false;
        self.data.confirm_deletion = false;
        self.data.status_message = None;
    }

    /// Ouvre la fenêtre de choix des répertoires sur le dernier répertoire affiché.
    fn open_directory_browser(&mut self) {
        let path = self.last_browsed_directory.clone();
        self.directory_browser = Some(DirectoryBrowser {
            typed_path: path.clone(),
            path: path.clone(),
            ..DirectoryBrowser::default()
        });
        self.browse_directory(path);
    }

    /// Demande au moteur la liste des sous-répertoires de `path` (vide : les disques).
    fn browse_directory(&mut self, path: String) {
        let Some(browser) = &mut self.directory_browser else {
            return;
        };
        match self
            .requests
            .send(MessageClientToEngine::ListDirectory { path })
        {
            Ok(()) => {
                browser.loading = true;
                browser.error = None;
            }
            Err(error) => {
                browser.error = Some(format!("Impossible de demander la liste : {error}"));
            }
        }
    }

    /// Ajoute un répertoire à analyser, s'il n'est pas déjà choisi.
    fn add_scan_directory(&mut self, path: String) {
        if !self.data.scan_directories.contains(&path) {
            self.data.scan_directories.push(path);
        }
    }

    /// Disques cochés pour l'analyse, dans l'ordre d'affichage.
    fn selected_scan_disks(&self) -> Vec<String> {
        self.data
            .disks
            .iter()
            .map(|disk| disk.name.clone())
            .filter(|name| !self.data.scan_excluded_disks.contains(name))
            .collect()
    }
}

/// Couleurs de statut lisibles en thème clair comme en thème sombre.
mod colors {
    use super::theme;
    use eframe::egui::{Color32, Ui};

    /// Vert : connecté, succès.
    pub fn ok(ui: &Ui) -> Color32 {
        theme::palette(ui.ctx()).ok
    }

    /// Rouge : erreur, déconnexion, seuil dépassé.
    pub fn error(ui: &Ui) -> Color32 {
        theme::palette(ui.ctx()).error
    }

    /// Orange : avertissement (appareil qui ne répond plus, MAC privée).
    pub fn warning(ui: &Ui) -> Color32 {
        theme::palette(ui.ctx()).warning
    }

    /// Gris : élément atténué.
    pub fn dimmed(ui: &Ui) -> Color32 {
        theme::palette(ui.ctx()).muted
    }
}

/// Blocs affichés dans la zone centrale.
#[derive(Clone, Copy)]
enum Block {
    Disks,
    LargeFiles,
    Devices,
    Events,
}

/// Largeur de fenêtre à partir de laquelle les blocs sont répartis sur deux colonnes.
const TWO_COLUMNS_MIN_WIDTH: f32 = 1000.0;
/// Hauteur minimale d'un bloc, en pixels.
const MIN_BLOCK_HEIGHT: f32 = 70.0;
/// Hauteur de la poignée de redimensionnement entre deux blocs.
const SPLITTER_HEIGHT: f32 = 8.0;

/// Parts relatives de la hauteur attribuées à chaque bloc, modifiables à la souris.
#[derive(Clone, Copy)]
struct BlockLayout {
    /// Une colonne : disques, fichiers, appareils, mouvements.
    single: [f32; 4],
    /// Deux colonnes : disques et fichiers à gauche.
    left: [f32; 2],
    /// Deux colonnes : appareils et mouvements à droite.
    right: [f32; 2],
}

impl Default for BlockLayout {
    fn default() -> Self {
        Self {
            single: [1.0, 1.5, 1.5, 1.0],
            left: [1.0, 2.0],
            right: [2.0, 1.0],
        }
    }
}

/// Empile des blocs verticalement : chacun reçoit une part de la hauteur disponible
/// proportionnelle à son poids, et les poignées entre blocs modifient ces poids.
///
/// Entrées : `ui`, zone à remplir ; `weights`, poids
/// des blocs (mis à jour lors d'un glissement) ; `draw`, dessine le bloc d'indice donné.
fn stacked_blocks(
    ui: &mut egui::Ui,
    weights: &mut [f32],
    mut draw: impl FnMut(usize, &mut egui::Ui),
) {
    let count = weights.len();
    let width = ui.available_width();
    let total = (ui.available_height() - SPLITTER_HEIGHT * (count - 1) as f32)
        .max(MIN_BLOCK_HEIGHT * count as f32);
    let sum: f32 = weights.iter().sum();

    for index in 0..count {
        let height = total * weights[index] / sum;
        ui.allocate_ui_with_layout(
            egui::vec2(width, height),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                let palette = theme::palette(ui.ctx());
                theme::block_frame(&palette).show(ui, |ui| {
                    ui.set_min_size(ui.available_size());
                    draw(index, ui);
                });
            },
        );

        if index + 1 < count {
            let (rect, response) =
                ui.allocate_exact_size(egui::vec2(width, SPLITTER_HEIGHT), egui::Sense::drag());
            let response = response.on_hover_cursor(egui::CursorIcon::ResizeVertical);
            let stroke = if response.hovered() || response.dragged() {
                egui::Stroke::new(2.0_f32, theme::palette(ui.ctx()).accent)
            } else {
                egui::Stroke::NONE
            };
            ui.painter().hline(rect.x_range(), rect.center().y, stroke);
            if response.dragged() {
                let delta = response.drag_delta().y / total * sum;
                let minimum = MIN_BLOCK_HEIGHT / total * sum;
                let pair = weights[index] + weights[index + 1];
                let upper = (weights[index] + delta).clamp(minimum, (pair - minimum).max(minimum));
                weights[index] = upper;
                weights[index + 1] = pair - upper;
            }
        }
    }
}

/// Empile les blocs de `blocks` pour lesquels `visible` est vrai ; `weights` donne le poids
/// de chaque bloc de `blocks` (même ordre). Les poids des blocs masqués sont conservés,
/// pour retrouver la même répartition quand ils réapparaissent.
fn stacked_visible_blocks(
    ui: &mut egui::Ui,
    blocks: &[Block],
    weights: &mut [f32],
    visible: impl Fn(Block) -> bool,
    mut draw: impl FnMut(Block, &mut egui::Ui),
) {
    let shown: Vec<usize> = (0..blocks.len())
        .filter(|&index| visible(blocks[index]))
        .collect();
    if shown.is_empty() {
        return;
    }
    let mut shown_weights: Vec<f32> = shown.iter().map(|&index| weights[index]).collect();
    stacked_blocks(ui, &mut shown_weights, |position, ui| {
        draw(blocks[shown[position]], ui)
    });
    for (position, &index) in shown.iter().enumerate() {
        weights[index] = shown_weights[position];
    }
}

impl EngineView {
    /// Dessine le bloc demandé.
    ///
    /// Chaque bloc reçoit son propre espace d'identifiants : sans cela, les poignées de
    /// colonnes des tableaux `egui_extras` (dérivées de l'identifiant du parent) entrent
    /// en conflit d'un bloc à l'autre.
    fn show_block(&mut self, block: Block, ui: &mut egui::Ui) {
        let id = match block {
            Block::Disks => "block_disks",
            Block::LargeFiles => "block_large_files",
            Block::Devices => "block_devices",
            Block::Events => "block_events",
        };
        ui.push_id(id, |ui| match block {
            Block::Disks => self.show_disks(ui),
            Block::LargeFiles => self.show_large_files(ui),
            Block::Devices => self.show_devices(ui),
            Block::Events => self.show_events(ui),
        });
    }

    /// Affiche les erreurs et le dernier message d'action.
    fn show_messages(&self, ui: &mut egui::Ui) {
        if let Some(error) = &self.data.last_error {
            ui.colored_label(colors::error(ui), format!("Erreur : {error}"));
        }
        if let Some((success, message)) = &self.data.status_message {
            let color = if *success {
                colors::ok(ui)
            } else {
                colors::error(ui)
            };
            ui.colored_label(color, message);
        }
    }

    /// Bloc « Occupation des disques », dessiné dans le style du thème.
    fn show_disks(&mut self, ui: &mut egui::Ui) {
        theme::block_title(
            ui,
            "Occupation des disques",
            Some(format!(
                "Seuil d'alerte : {:.0} %",
                self.data.threshold_percent
            )),
        );
        if self.data.disks.is_empty() {
            ui.label("Aucun disque disponible. Vérifiez que le moteur est démarré.");
            return;
        }
        let threshold = self.data.threshold_percent;
        let lines: Vec<theme::DiskLine> = self
            .data
            .disks
            .iter()
            .map(|disk| theme::DiskLine {
                name: &disk.name,
                used: format_bytes(disk.used_bytes),
                total: format_bytes(disk.total_bytes),
                ratio: if disk.total_bytes == 0 {
                    0.0
                } else {
                    disk.used_bytes as f32 / disk.total_bytes as f32
                },
                threshold,
            })
            .collect();
        egui::ScrollArea::vertical()
            .id_salt("disks_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| theme::disks(ui, &lines));
    }

    /// Bloc « Fichiers volumineux » : analyse par disque ou par répertoire, sélection et
    /// suppression.
    fn show_large_files(&mut self, ui: &mut egui::Ui) {
        let working = self.data.is_working;
        // Sans liste de disques (surveillance disque désactivée), tous sont analysés.
        let disks_known = !self.data.disks.is_empty();
        let (target, label, missing_choice) = match self.data.scan_mode {
            ScanMode::Disks => {
                let selection = self.selected_scan_disks();
                let label = match (disks_known, selection.len()) {
                    (false, _) => "Analyser tous les disques".to_owned(),
                    (true, 1) => "Analyser le disque choisi".to_owned(),
                    (true, count) => format!("Analyser les {count} disques choisis"),
                };
                let missing =
                    (disks_known && selection.is_empty()).then_some("Cochez au moins un disque.");
                (ScanTarget::Disks(selection), label, missing)
            }
            ScanMode::Directories => {
                let directories = self.data.scan_directories.clone();
                let label = match directories.len() {
                    0 => "Analyser les répertoires choisis".to_owned(),
                    1 => "Analyser le répertoire choisi".to_owned(),
                    count => format!("Analyser les {count} répertoires choisis"),
                };
                let missing = directories
                    .is_empty()
                    .then_some("Ajoutez au moins un répertoire.");
                (ScanTarget::Directories(directories), label, missing)
            }
        };
        let can_scan = !working && missing_choice.is_none();
        theme::block_title(ui, "Fichiers volumineux", None);
        ui.horizontal_wrapped(|ui| {
            ui.add_enabled_ui(!working, |ui| {
                ui.selectable_value(&mut self.data.scan_mode, ScanMode::Disks, "Par disque")
                    .on_hover_text(format!(
                        "Disques entiers, fichiers d'au moins {} Mio",
                        self.minimum_file_size_mio
                    ));
                ui.selectable_value(
                    &mut self.data.scan_mode,
                    ScanMode::Directories,
                    "Par répertoire",
                )
                .on_hover_text("Répertoires choisis, sans taille minimale");
            });
            ui.separator();
            let mut button = ui.add_enabled(can_scan, egui::Button::new(label));
            if let Some(hint) = missing_choice {
                button = button.on_disabled_hover_text(hint);
            }
            if button.clicked() {
                self.data.last_error = None;
                self.data.status_message = None;
                self.start_scan(target);
            }
            let has_results = self.data.has_scanned || !self.data.large_files.is_empty();
            if ui
                .add_enabled(
                    !working && has_results,
                    egui::Button::new("Effacer la liste"),
                )
                .on_hover_text("Masquer les résultats de l'analyse (aucun fichier n'est supprimé)")
                .clicked()
            {
                self.clear_large_files();
            }
            if working {
                ui.spinner();
                ui.label("Opération en cours…");
            }
        });

        match self.data.scan_mode {
            ScanMode::Disks => {
                if disks_known {
                    self.show_scan_disk_choice(ui);
                }
                ui.label(format!(
                    "Fichiers d'au moins {} Mio ; les {} plus volumineux sont affichés.",
                    self.minimum_file_size_mio, self.maximum_files
                ));
            }
            ScanMode::Directories => {
                self.show_scan_directory_choice(ui);
                ui.label(format!(
                    "Tous les fichiers, sans taille minimale ; les {} plus volumineux sont affichés.",
                    self.maximum_files
                ));
            }
        }

        if self.data.large_files.is_empty() {
            if self.data.has_scanned {
                ui.label(match self.data.last_scan {
                    Some(ScanTarget::Directories(_)) => {
                        "Aucun fichier trouvé dans les répertoires accessibles."
                    }
                    _ => "Aucun fichier correspondant trouvé sur les disques accessibles.",
                });
            } else {
                ui.label("Lancez une analyse pour rechercher les fichiers volumineux.");
            }
            return;
        }

        // La ligne d'actions est placée en bas ; le tableau occupe le reste.
        egui::TopBottomPanel::bottom("large_files_actions")
            .frame(egui::Frame::NONE)
            .show_inside(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(format!(
                        "{} fichier(s) sélectionné(s)",
                        self.data.selected_paths.len()
                    ));
                    if ui
                        .add_enabled(
                            !self.data.is_working && !self.data.selected_paths.is_empty(),
                            egui::Button::new("Supprimer la sélection…"),
                        )
                        .clicked()
                    {
                        self.data.confirm_deletion = true;
                    }
                });
            });

        let row_height = ui.spacing().interact_size.y;
        let files = &self.data.large_files;
        let selected_paths = &mut self.data.selected_paths;
        TableBuilder::new(ui)
            .id_salt("large_files_table")
            .striped(true)
            .resizable(true)
            .auto_shrink([false, false])
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
            .column(Column::exact(24.0))
            .column(Column::remainder().at_least(120.0).clip(true))
            .column(Column::auto().at_least(80.0))
            .header(row_height, |mut header| {
                header.col(|_| {});
                header.col(|ui| {
                    ui.strong("Fichier");
                });
                header.col(|ui| {
                    ui.strong("Poids");
                });
            })
            .body(|body| {
                body.rows(row_height, files.len(), |mut row| {
                    let file = &files[row.index()];
                    row.col(|ui| {
                        let mut selected = selected_paths.contains(&file.path);
                        if ui.checkbox(&mut selected, "").changed() {
                            if selected {
                                selected_paths.insert(file.path.clone());
                            } else {
                                selected_paths.remove(&file.path);
                            }
                        }
                    });
                    row.col(|ui| {
                        ui.add(egui::Label::new(file_display_name(&file.path)).truncate())
                            .on_hover_text(&file.path);
                    });
                    row.col(|ui| {
                        ui.monospace(format_bytes(file.size_bytes));
                    });
                });
            });
    }

    /// Cases à cocher des disques à analyser.
    fn show_scan_disk_choice(&mut self, ui: &mut egui::Ui) {
        let working = self.data.is_working;
        ui.horizontal_wrapped(|ui| {
            ui.label("Disques :");
            let names: Vec<String> = self.data.disks.iter().map(|d| d.name.clone()).collect();
            for name in &names {
                let mut checked = !self.data.scan_excluded_disks.contains(name);
                if ui
                    .add_enabled(!working, egui::Checkbox::new(&mut checked, name.as_str()))
                    .changed()
                {
                    if checked {
                        self.data.scan_excluded_disks.remove(name);
                    } else {
                        self.data.scan_excluded_disks.insert(name.clone());
                    }
                }
            }
            if names.len() > 1 {
                ui.separator();
                if ui
                    .add_enabled(!working, egui::Button::new("Tous").small())
                    .clicked()
                {
                    self.data.scan_excluded_disks.clear();
                }
                if ui
                    .add_enabled(!working, egui::Button::new("Aucun").small())
                    .clicked()
                {
                    self.data.scan_excluded_disks.extend(names.iter().cloned());
                }
            }
        });
    }

    /// Liste des répertoires choisis, avec ajout (fenêtre de navigation) et retrait.
    fn show_scan_directory_choice(&mut self, ui: &mut egui::Ui) {
        let working = self.data.is_working;
        let mut removed = None;
        let mut open_browser = false;
        ui.horizontal_wrapped(|ui| {
            ui.label("Répertoires :");
            if self.data.scan_directories.is_empty() {
                ui.weak("aucun");
            }
            for (index, directory) in self.data.scan_directories.iter().enumerate() {
                ui.monospace(directory);
                if ui
                    .add_enabled(!working, egui::Button::new("✖").small())
                    .on_hover_text("Retirer ce répertoire")
                    .clicked()
                {
                    removed = Some(index);
                }
            }
            ui.separator();
            if ui
                .add_enabled(!working, egui::Button::new("Ajouter…"))
                .on_hover_text("Parcourir les répertoires de la machine du moteur")
                .clicked()
            {
                open_browser = true;
            }
            if self.data.scan_directories.len() > 1
                && ui
                    .add_enabled(!working, egui::Button::new("Aucun").small())
                    .on_hover_text("Retirer tous les répertoires")
                    .clicked()
            {
                self.data.scan_directories.clear();
            }
        });
        if let Some(index) = removed {
            self.data.scan_directories.remove(index);
        }
        if open_browser {
            self.open_directory_browser();
        }
    }

    /// Fenêtre de navigation dans les répertoires de la machine du moteur, pour choisir
    /// ceux à analyser. Elle reste ouverte pour en ajouter plusieurs.
    fn show_directory_browser(&mut self, context: &egui::Context) {
        let Some(browser) = &mut self.directory_browser else {
            return;
        };
        let chosen = &self.data.scan_directories;
        let mut navigate: Option<String> = None;
        let mut add: Option<String> = None;
        let mut close = false;
        egui::Window::new("Choisir les répertoires à analyser")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .show(context, |ui| {
                ui.set_min_width(480.0);
                ui.weak("Répertoires de la machine du moteur.");
                let loading = browser.loading;
                ui.horizontal(|ui| {
                    // À la racine d'un disque, « Parent » revient à la liste des disques.
                    let up = (!browser.path.is_empty())
                        .then(|| browser.parent.clone().unwrap_or_default());
                    if ui
                        .add_enabled(!loading && up.is_some(), egui::Button::new("⬆ Parent"))
                        .clicked()
                    {
                        navigate = up;
                    }
                    if ui
                        .add_enabled(
                            !loading && !browser.path.is_empty(),
                            egui::Button::new("Disques"),
                        )
                        .clicked()
                    {
                        navigate = Some(String::new());
                    }
                    let response = ui.add(
                        egui::TextEdit::singleline(&mut browser.typed_path)
                            .hint_text("Chemin absolu, ex. /home/pi")
                            .desired_width(260.0),
                    );
                    let submitted = response.lost_focus()
                        && ui.input(|input| input.key_pressed(egui::Key::Enter));
                    if ui
                        .add_enabled(!loading, egui::Button::new("Aller"))
                        .clicked()
                        || (submitted && !loading)
                    {
                        navigate = Some(browser.typed_path.trim().to_owned());
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("Répertoire :");
                    if browser.path.is_empty() {
                        ui.weak("liste des disques");
                    } else {
                        ui.monospace(&browser.path);
                    }
                    if loading {
                        ui.spinner();
                    }
                });
                if let Some(error) = &browser.error {
                    ui.colored_label(colors::error(ui), error);
                }
                if browser.truncated {
                    ui.colored_label(
                        colors::warning(ui),
                        format!(
                            "Seuls les {MAX_DIRECTORY_ENTRIES} premiers répertoires sont listés : \
                             saisissez le chemin pour aller plus loin."
                        ),
                    );
                }
                ui.separator();
                egui::ScrollArea::vertical()
                    .max_height(320.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        if !loading && browser.error.is_none() && browser.directories.is_empty() {
                            ui.weak("Aucun sous-répertoire.");
                        }
                        for directory in &browser.directories {
                            ui.horizontal(|ui| {
                                if ui
                                    .add_enabled(
                                        !chosen.contains(directory),
                                        egui::Button::new("+").small(),
                                    )
                                    .on_hover_text("Ajouter ce répertoire à l'analyse")
                                    .on_disabled_hover_text("Déjà choisi")
                                    .clicked()
                                {
                                    add = Some(directory.clone());
                                }
                                // Liste des disques : chemin complet ; sinon le nom seul.
                                let name = if browser.path.is_empty() {
                                    directory.clone()
                                } else {
                                    file_display_name(directory)
                                };
                                if ui
                                    .add_enabled(
                                        !loading,
                                        egui::Button::new(format!("📁 {name}")).frame(false),
                                    )
                                    .on_hover_text(format!("Ouvrir {directory}"))
                                    .clicked()
                                {
                                    navigate = Some(directory.clone());
                                }
                            });
                        }
                    });
                ui.separator();
                ui.horizontal(|ui| {
                    let can_add = !loading
                        && browser.error.is_none()
                        && !browser.path.is_empty()
                        && !chosen.contains(&browser.path);
                    if ui
                        .add_enabled(can_add, egui::Button::new("Ajouter ce répertoire"))
                        .on_hover_text(&browser.path)
                        .clicked()
                    {
                        add = Some(browser.path.clone());
                    }
                    if ui.button("Fermer").clicked()
                        || ui.input(|input| input.key_pressed(egui::Key::Escape))
                    {
                        close = true;
                    }
                });
            });

        if let Some(path) = add {
            self.add_scan_directory(path);
        }
        if close {
            self.directory_browser = None;
        } else if let Some(path) = navigate {
            self.browse_directory(path);
        }
    }

    /// Bloc « Appareils du réseau local ».
    fn show_devices(&mut self, ui: &mut egui::Ui) {
        let others = self
            .data
            .devices
            .iter()
            .filter(|d| !d.cette_machine)
            .count();
        let absent = self
            .data
            .devices
            .iter()
            .filter(|d| !d.cette_machine && d.scans_manques > 0)
            .count();
        theme::block_title(
            ui,
            "Appareils du réseau local",
            (!self.data.devices.is_empty()).then(|| match absent {
                0 => format!("{others} autre(s) appareil(s)"),
                _ => format!("{} connecté(s) · {absent} absent(s)", others - absent),
            }),
        );
        if let Some(warning) = &self.data.network_warning {
            ui.colored_label(colors::warning(ui), format!("⚠ {warning}"));
        }
        if self.data.devices.is_empty() {
            ui.label("Aucun appareil détecté dans la table ARP.");
            return;
        }

        let row_height = ui.spacing().interact_size.y;
        let devices = &self.data.devices;
        let mut edit_request = None;
        let dimmed = colors::dimmed(ui);
        TableBuilder::new(ui)
            .id_salt("devices_table")
            .striped(true)
            .resizable(true)
            .auto_shrink([false, false])
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
            .column(Column::initial(115.0).at_least(80.0).clip(true))
            .column(Column::initial(140.0).at_least(80.0).clip(true))
            .column(Column::remainder().at_least(100.0).clip(true))
            .column(Column::initial(170.0).at_least(80.0).clip(true))
            .column(Column::exact(28.0))
            .header(row_height, |mut header| {
                for title in ["Adresse IP", "Adresse MAC", "Nom", "État", ""] {
                    header.col(|ui| {
                        ui.strong(title);
                    });
                }
            })
            .body(|body| {
                body.rows(row_height, devices.len(), |mut row| {
                    let device = &devices[row.index()];
                    let responding = device.scans_manques == 0;
                    let color = if responding { None } else { Some(dimmed) };
                    let cell = |ui: &mut egui::Ui, text: egui::RichText| {
                        let text = match color {
                            Some(color) => text.color(color),
                            None => text,
                        };
                        ui.add(egui::Label::new(text).truncate())
                    };
                    row.col(|ui| {
                        cell(ui, egui::RichText::new(&device.ip));
                    });
                    row.col(|ui| {
                        let mac = if device.mac.is_empty() {
                            "—"
                        } else {
                            &device.mac
                        };
                        let response = cell(ui, egui::RichText::new(mac));
                        if device.mac.is_empty() {
                            response.on_hover_text("Adresse MAC non communiquée par le système.");
                        } else if device.has_private_mac() {
                            response.on_hover_text(
                                "Adresse MAC privée (aléatoire) : l'appareil peut en changer.",
                            );
                        }
                    });
                    row.col(|ui| {
                        let response = match &device.alias {
                            Some(alias) => cell(ui, egui::RichText::new(alias).strong()),
                            None => cell(
                                ui,
                                egui::RichText::new(device.hostname.as_deref().unwrap_or("—")),
                            ),
                        };
                        let detected = device.hostname.as_deref().unwrap_or("aucun");
                        let response = response
                            .on_hover_text(format!("Nom détecté sur le réseau : {detected}"));
                        if response.double_clicked() && !device.mac.is_empty() {
                            edit_request = Some(device.clone());
                        }
                    });
                    row.col(|ui| {
                        if device.cette_machine {
                            ui.label(
                                egui::RichText::new("cette machine")
                                    .color(colors::ok(ui))
                                    .strong(),
                            )
                            .on_hover_text("Machine sur laquelle tourne le moteur NetDiskMonitor.");
                        } else if responding {
                            ui.colored_label(colors::ok(ui), "connecté");
                        } else {
                            ui.colored_label(
                                colors::warning(ui),
                                format!("ne répond plus ({} scan(s))", device.scans_manques),
                            );
                        }
                    });
                    row.col(|ui| {
                        // Le nom personnalisé est associé à la MAC : impossible sans elle.
                        let button = ui
                            .add_enabled(!device.mac.is_empty(), egui::Button::new("✏").small())
                            .on_hover_text("Donner un nom à cet appareil")
                            .on_disabled_hover_text("Adresse MAC inconnue : nom impossible.");
                        if button.clicked() {
                            edit_request = Some(device.clone());
                        }
                    });
                });
            });

        if let Some(device) = edit_request {
            let text = device.alias.clone().unwrap_or_default();
            self.alias_edit = Some(AliasEdit {
                device,
                text,
                focused: false,
            });
        }
    }

    /// Fenêtre de saisie du nom personnalisé d'un appareil.
    fn show_alias_dialog(&mut self, context: &egui::Context) {
        let Some(edit) = &mut self.alias_edit else {
            return;
        };
        let mut action: Option<Option<String>> = None; // Some(nom) : envoyer ; None : rien
        let mut close = false;
        egui::Window::new("Nommer l'appareil")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .show(context, |ui| {
                egui::Grid::new("alias_device_info")
                    .num_columns(2)
                    .show(ui, |ui| {
                        ui.label("Adresse IP");
                        ui.monospace(&edit.device.ip);
                        ui.end_row();
                        ui.label("Adresse MAC");
                        ui.monospace(&edit.device.mac);
                        ui.end_row();
                        ui.label("Nom détecté");
                        ui.label(edit.device.hostname.as_deref().unwrap_or("aucun"));
                        ui.end_row();
                    });
                if edit.device.has_private_mac() {
                    ui.colored_label(
                        colors::warning(ui),
                        "Adresse MAC privée : si l'appareil en change, le nom ne le suivra pas.",
                    );
                }
                ui.add_space(6.0);
                let response = ui.add(
                    egui::TextEdit::singleline(&mut edit.text)
                        .hint_text("Ex. : Caméra entrée")
                        .char_limit(MAX_ALIAS_CHARS)
                        .desired_width(280.0),
                );
                if !edit.focused {
                    response.request_focus();
                    edit.focused = true;
                }
                let submitted =
                    response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button("Enregistrer").clicked() || submitted {
                        action = Some(Some(edit.text.trim().to_owned()));
                    }
                    if edit.device.alias.is_some() && ui.button("Retirer le nom").clicked() {
                        action = Some(Some(String::new()));
                    }
                    if ui.button("Annuler").clicked()
                        || ui.input(|input| input.key_pressed(egui::Key::Escape))
                    {
                        close = true;
                    }
                });
            });

        if let Some(Some(alias)) = action {
            let mac = edit.device.mac.clone();
            match self.requests.send(MessageClientToEngine::SetDeviceAlias {
                mac: mac.clone(),
                alias: alias.clone(),
            }) {
                Ok(()) => {
                    // Affichage immédiat, confirmé au prochain état reçu du moteur.
                    let alias = Some(alias).filter(|alias| !alias.is_empty());
                    for device in self.data.devices.iter_mut().filter(|d| d.mac == mac) {
                        device.alias = alias.clone();
                    }
                    close = true;
                }
                Err(error) => {
                    self.data.last_error =
                        Some(format!("Impossible d'enregistrer le nom : {error}"));
                }
            }
        }
        if close {
            self.alias_edit = None;
        }
    }

    /// Bloc « Mouvements récents » : connexions et déconnexions, la plus récente en premier.
    fn show_events(&mut self, ui: &mut egui::Ui) {
        theme::block_title(ui, "Mouvements récents", None);
        let movements: Vec<_> = self
            .data
            .network_events
            .iter()
            .rev()
            .filter(|event| event.kind != NetworkEventKind::Present)
            .collect();
        if movements.is_empty() {
            ui.label("Aucune connexion ni déconnexion depuis le démarrage du moteur.");
            return;
        }

        let row_height = ui.spacing().interact_size.y;
        TableBuilder::new(ui)
            .id_salt("events_table")
            .striped(true)
            .resizable(true)
            .auto_shrink([false, false])
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
            .column(Column::initial(150.0).at_least(80.0).clip(true))
            .column(Column::initial(100.0).at_least(70.0).clip(true))
            .column(Column::initial(250.0).at_least(100.0).clip(true))
            .column(Column::remainder().at_least(80.0).clip(true))
            .header(row_height, |mut header| {
                for title in ["Heure", "Mouvement", "Appareil", "Nom"] {
                    header.col(|ui| {
                        ui.strong(title);
                    });
                }
            })
            .body(|body| {
                body.rows(row_height, movements.len(), |mut row| {
                    let event = movements[row.index()];
                    row.col(|ui| {
                        ui.monospace(&event.timestamp);
                    });
                    row.col(|ui| {
                        let palette = theme::palette(ui.ctx());
                        let (label, prefix, color) = if event.kind == NetworkEventKind::Deconnexion
                        {
                            ("Déconnexion", "- DÉPART", palette.error)
                        } else {
                            ("Connexion", "+ CONNEXION", palette.ok)
                        };
                        match palette.events {
                            theme::EventStyle::Chip => theme::chip(ui, label, color),
                            theme::EventStyle::Prefix => {
                                ui.colored_label(color, prefix);
                            }
                            theme::EventStyle::Text => {
                                ui.colored_label(color, label);
                            }
                        }
                    });
                    row.col(|ui| {
                        ui.add(
                            egui::Label::new(format!("{} ({})", event.device.ip, event.device.mac))
                                .truncate(),
                        );
                    });
                    row.col(|ui| {
                        ui.add(
                            egui::Label::new(event.device.display_name().unwrap_or("—")).truncate(),
                        );
                    });
                });
            });
    }

    /// Fenêtre de confirmation de suppression des fichiers sélectionnés.
    fn show_deletion_dialog(&mut self, context: &egui::Context) {
        if !self.data.confirm_deletion {
            return;
        }
        egui::Window::new("Confirmer la suppression")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .show(context, |ui| {
                ui.label(format!(
                    "Supprimer définitivement {} fichier(s) sélectionné(s) ?",
                    self.data.selected_paths.len()
                ));
                ui.horizontal(|ui| {
                    if ui.button("Annuler").clicked() {
                        self.data.confirm_deletion = false;
                    }
                    if ui.button("Supprimer").clicked() {
                        let paths = self.data.selected_paths.iter().cloned().collect();
                        match self
                            .requests
                            .send(MessageClientToEngine::DeleteFiles { paths })
                        {
                            Ok(()) => {
                                self.data.is_working = true;
                                self.data.confirm_deletion = false;
                                self.data.last_error = None;
                                self.data.status_message = None;
                            }
                            Err(error) => {
                                self.data.last_error =
                                    Some(format!("Impossible d'envoyer la suppression : {error}"));
                            }
                        }
                    }
                });
            });
    }
}

/// Pastille affichée devant le nom d'un moteur dans son onglet.
#[derive(Clone, Copy, PartialEq, Eq)]
enum EngineHealth {
    /// Pas encore de réponse.
    Unknown,
    Ok,
    /// Un disque dépasse le seuil d'alerte.
    Warning,
    /// La dernière demande a échoué.
    Unreachable,
}

/// Port utilisé lorsque l'adresse saisie n'en précise pas.
const DEFAULT_ENGINE_PORT: u16 = 7878;

impl NetDiskMonitorApp {
    /// Crée la fenêtre et ouvre un onglet par moteur.
    ///
    /// Entrées : `engines`, moteurs à ouvrir (au moins un) ; `config`, réglages de l'IHM ;
    /// `configuration_error`, erreur de lecture de `config.toml` ; `open_addresses`, liste
    /// partagée avec `main` pour prévenir les moteurs à la fermeture.
    fn new(
        engines: Vec<EngineEntry>,
        config: Config,
        configuration_error: Option<String>,
        open_addresses: Arc<Mutex<Vec<String>>>,
    ) -> Self {
        let app = Self {
            engines: engines
                .iter()
                .map(|entry| EngineView::new(entry, &config))
                .collect(),
            active: 0,
            configuration_error,
            engines_message: None,
            engine_editor: None,
            minimum_file_size_mio: config.taille_min_fichier_volumineux_mio,
            maximum_files: config.nombre_max_fichiers_volumineux,
            refresh_interval: Duration::from_secs(config.intervalle_actualisation_ihm_secondes),
            layout: BlockLayout::default(),
            theme: Theme::from_key(&config.theme_ihm).unwrap_or_default(),
            applied_theme: None,
            open_addresses,
        };
        app.publish_addresses();
        app
    }

    /// Réglages communs à tous les onglets, pour ouvrir un nouveau moteur.
    fn view_config(&self) -> Config {
        Config {
            taille_min_fichier_volumineux_mio: self.minimum_file_size_mio,
            nombre_max_fichiers_volumineux: self.maximum_files,
            intervalle_actualisation_ihm_secondes: self.refresh_interval.as_secs(),
            ..Config::default()
        }
    }

    /// Met à jour la liste des adresses lue par `main` à la fermeture.
    fn publish_addresses(&self) {
        if let Ok(mut addresses) = self.open_addresses.lock() {
            *addresses = self
                .engines
                .iter()
                .map(|engine| engine.address.clone())
                .collect();
        }
    }

    /// Enregistre la liste des moteurs dans `config.toml` et mémorise le résultat.
    fn save_engines(&mut self) {
        let entries: Vec<EngineEntry> = self.engines.iter().map(EngineView::entry).collect();
        self.publish_addresses();
        self.engines_message = Some(match save_engine_list(Path::new(CONFIG_PATH), &entries) {
            Ok(()) => (
                true,
                "Liste des moteurs enregistrée dans config.toml.".into(),
            ),
            Err(error) => (
                false,
                format!("Liste des moteurs appliquée, mais enregistrement impossible : {error}"),
            ),
        });
    }

    /// Applique la saisie de la fenêtre d'édition : ajoute ou modifie un moteur.
    ///
    /// Sortie : `Err` avec le message à afficher si la saisie est refusée.
    fn apply_engine_editor(&mut self, editor: &EngineEditor) -> Result<(), String> {
        let address = normalize_engine_address(&editor.address)?;
        if self
            .engines
            .iter()
            .enumerate()
            .any(|(index, engine)| Some(index) != editor.index && engine.address == address)
        {
            return Err(format!("Le moteur {address} est déjà dans la liste."));
        }
        let name = match editor.name.trim() {
            "" => address.clone(),
            name => name.to_owned(),
        };
        let entry = EngineEntry {
            nom: name,
            adresse: address,
        };
        let config = self.view_config();
        match editor.index {
            None => {
                self.engines.push(EngineView::new(&entry, &config));
                self.active = self.engines.len() - 1;
            }
            Some(index) => {
                if self.engines[index].address == entry.adresse {
                    self.engines[index].name = entry.nom;
                } else {
                    // Nouvelle adresse : nouvelle connexion, l'ancien moteur est prévenu.
                    let old = std::mem::replace(
                        &mut self.engines[index],
                        EngineView::new(&entry, &config),
                    );
                    old.close();
                }
                self.active = index;
            }
        }
        self.save_engines();
        Ok(())
    }

    /// Ferme l'onglet d'indice `index` (le dernier moteur ne peut pas être retiré).
    fn remove_engine(&mut self, index: usize) {
        if self.engines.len() <= 1 || index >= self.engines.len() {
            return;
        }
        self.engines.remove(index).close();
        if self.active > index || self.active >= self.engines.len() {
            self.active = self.active.saturating_sub(1);
        }
        self.save_engines();
    }

    /// Barre d'onglets : un onglet par moteur, menu contextuel et bouton d'ajout.
    fn show_engine_tabs(&mut self, ui: &mut egui::Ui) {
        let mut edit = None;
        let mut remove = None;
        let mut add = false;
        let can_remove = self.engines.len() > 1;
        ui.horizontal_wrapped(|ui| {
            ui.label("Moteurs :");
            for (index, engine) in self.engines.iter().enumerate() {
                let (dot_color, state) = match engine.health() {
                    EngineHealth::Unknown => (colors::dimmed(ui), "connexion en cours…"),
                    EngineHealth::Ok => (colors::ok(ui), "connecté"),
                    EngineHealth::Warning => (colors::warning(ui), "disque au-delà du seuil"),
                    EngineHealth::Unreachable => (colors::error(ui), "injoignable"),
                };
                // Pastille dessinée : les polices d'egui n'ont pas de disque plein fiable.
                let response =
                    ui.selectable_label(index == self.active, format!("     {}", engine.name));
                ui.painter().circle_filled(
                    egui::pos2(response.rect.left() + 14.0, response.rect.center().y),
                    4.0,
                    dot_color,
                );
                let response = response.on_hover_text(format!(
                    "{} — {state}\nClic droit : modifier ou retirer",
                    engine.address
                ));
                if response.clicked() {
                    self.active = index;
                }
                engine_menu(&response, index, can_remove, &mut edit, &mut remove);
            }
            if ui
                .button("+ Ajouter un moteur")
                .on_hover_text("Ajouter l'adresse d'un autre moteur (ex. 192.168.1.50:7878)")
                .clicked()
            {
                add = true;
            }
        });
        self.handle_engine_actions(edit, remove, add);
    }

    /// Ouvre la fenêtre d'ajout ou de modification, ou retire un moteur, selon les
    /// actions demandées dans les onglets ou la barre latérale.
    fn handle_engine_actions(&mut self, edit: Option<usize>, remove: Option<usize>, add: bool) {
        if add {
            self.engine_editor = Some(EngineEditor {
                index: None,
                name: String::new(),
                address: String::new(),
                error: None,
                focused: false,
            });
        }
        if let Some(index) = edit {
            let engine = &self.engines[index];
            self.engine_editor = Some(EngineEditor {
                index: Some(index),
                name: engine.name.clone(),
                address: engine.address.clone(),
                error: None,
                focused: false,
            });
        }
        if let Some(index) = remove {
            self.remove_engine(index);
        }
    }

    /// Fenêtre d'ajout ou de modification d'un moteur.
    fn show_engine_editor(&mut self, context: &egui::Context) {
        let Some(mut editor) = self.engine_editor.take() else {
            return;
        };
        let title = if editor.index.is_some() {
            "Modifier le moteur"
        } else {
            "Ajouter un moteur"
        };
        let mut open = true;
        let mut submit = false;
        let mut cancel = false;
        egui::Window::new(title)
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .show(context, |ui| {
                egui::Grid::new("engine_editor_grid")
                    .num_columns(2)
                    .spacing([8.0, 6.0])
                    .show(ui, |ui| {
                        ui.label("Adresse :");
                        let address = ui.add(
                            egui::TextEdit::singleline(&mut editor.address)
                                .hint_text("192.168.1.50:7878")
                                .desired_width(220.0),
                        );
                        if !editor.focused {
                            address.request_focus();
                            editor.focused = true;
                        }
                        ui.end_row();
                        ui.label("Nom :");
                        ui.add(
                            egui::TextEdit::singleline(&mut editor.name)
                                .hint_text("facultatif, ex. Pi du salon")
                                .desired_width(220.0),
                        );
                        ui.end_row();
                    });
                ui.weak(format!(
                    "Port {DEFAULT_ENGINE_PORT} si l'adresse n'en précise pas. Le moteur distant doit \
                     écouter sur le réseau (adresse_ecoute_moteur = \"0.0.0.0:{DEFAULT_ENGINE_PORT}\")."
                ));
                if let Some(error) = &editor.error {
                    ui.colored_label(colors::error(ui), error);
                }
                ui.separator();
                ui.horizontal(|ui| {
                    let label = if editor.index.is_some() {
                        "Enregistrer"
                    } else {
                        "Ajouter"
                    };
                    if ui.button(label).clicked() {
                        submit = true;
                    }
                    if ui.button("Annuler").clicked() {
                        cancel = true;
                    }
                });
                if ui.input(|input| input.key_pressed(egui::Key::Enter)) {
                    submit = true;
                }
                if ui.input(|input| input.key_pressed(egui::Key::Escape)) {
                    cancel = true;
                }
            });
        if !open || cancel {
            return;
        }
        if submit {
            match self.apply_engine_editor(&editor) {
                Ok(()) => return,
                Err(error) => editor.error = Some(error),
            }
        }
        self.engine_editor = Some(editor);
    }
}

/// Menu « Apparence » : choix du thème de l'IHM.
fn theme_menu(ui: &mut egui::Ui, chosen: &mut Theme) {
    egui::ComboBox::from_id_salt("theme_choice")
        .selected_text(format!("Apparence : {}", chosen.label()))
        .show_ui(ui, |ui| {
            for theme in Theme::ALL {
                ui.selectable_value(chosen, theme, theme.label());
            }
        });
}

/// Menu contextuel d'un moteur (onglet ou carte de la barre latérale) : double-clic ou
/// « Modifier… » pour l'éditer, « Retirer » pour l'enlever de la liste.
fn engine_menu(
    response: &egui::Response,
    index: usize,
    can_remove: bool,
    edit: &mut Option<usize>,
    remove: &mut Option<usize>,
) {
    if response.double_clicked() {
        *edit = Some(index);
    }
    response.context_menu(|ui| {
        if ui.button("Modifier…").clicked() {
            *edit = Some(index);
            ui.close_menu();
        }
        if ui
            .add_enabled(can_remove, egui::Button::new("Retirer"))
            .on_disabled_hover_text("Il faut garder au moins un moteur.")
            .clicked()
        {
            *remove = Some(index);
            ui.close_menu();
        }
    });
}

impl NetDiskMonitorApp {
    /// Change d'apparence et enregistre le choix dans `config.toml` (`theme_ihm`).
    fn set_theme(&mut self, theme: Theme) {
        if theme == self.theme {
            return;
        }
        self.theme = theme;
        if let Err(error) = save_config_value(
            Path::new(CONFIG_PATH),
            "theme_ihm",
            theme.key().into(),
            "\n# Apparence de l'IHM : nuit, clair, console ou laterale (modifiable depuis l'IHM).\n",
        ) {
            self.engines_message = Some((
                false,
                format!("Apparence appliquée, mais enregistrement impossible : {error}"),
            ));
        }
    }

    /// Barre latérale des moteurs (thème Barre latérale) : une carte par moteur avec son
    /// état, son disque le plus plein et son nombre d'appareils.
    fn show_engine_sidebar(
        &mut self,
        ui: &mut egui::Ui,
        p: &theme::Palette,
        sb: &theme::Sidebar,
        chosen: &mut Theme,
    ) {
        let mut edit = None;
        let mut remove = None;
        let mut add = false;
        let can_remove = self.engines.len() > 1;
        ui.visuals_mut().override_text_color = Some(sb.text);
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(egui::vec2(22.0, 22.0), egui::Sense::hover());
            let center = rect.center();
            let stroke = egui::Stroke::new(2.0_f32, p.accent);
            ui.painter().circle_stroke(center, 9.0, stroke);
            ui.painter()
                .line_segment([center, center + egui::vec2(0.0, -5.5)], stroke);
            ui.painter()
                .line_segment([center, center + egui::vec2(4.0, 3.0)], stroke);
            ui.label(egui::RichText::new("NetDiskMonitor").size(17.0).strong());
        });
        ui.add_space(14.0);
        ui.label(egui::RichText::new("MOTEURS").size(11.5).color(sb.muted));
        ui.add_space(2.0);
        egui::ScrollArea::vertical()
            .auto_shrink([false, true])
            .max_height(ui.available_height() - 130.0)
            .show(ui, |ui| {
                for (index, engine) in self.engines.iter().enumerate() {
                    let selected = index == self.active;
                    let (dot, state) = match engine.health() {
                        EngineHealth::Unknown => (sb.muted, "connexion…"),
                        EngineHealth::Ok => (sb.ok, "connecté"),
                        EngineHealth::Warning => (sb.warning, "seuil"),
                        EngineHealth::Unreachable => (sb.error, "injoignable"),
                    };
                    let reachable = engine.health() != EngineHealth::Unreachable;
                    let fullest = engine.fullest_disk().filter(|_| reachable);
                    let (connected, _) = engine.device_counts();
                    let frame = egui::Frame::new()
                        .fill(if selected {
                            sb.card
                        } else {
                            egui::Color32::TRANSPARENT
                        })
                        .stroke(egui::Stroke::new(
                            1.0_f32,
                            if selected { p.accent } else { sb.border },
                        ))
                        .corner_radius(egui::CornerRadius::same(10))
                        .inner_margin(egui::Margin::same(10));
                    let response = frame
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                let (rect, _) = ui.allocate_exact_size(
                                    egui::vec2(10.0, 10.0),
                                    egui::Sense::hover(),
                                );
                                ui.painter().circle_filled(rect.center(), 4.5, dot);
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(&engine.name).strong().color(sb.text),
                                    )
                                    .truncate(),
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.label(egui::RichText::new(state).size(12.0).color(dot));
                                    },
                                );
                            });
                            let disk = fullest
                                .map(|(percent, _)| format!("Disque {percent:.0} %"))
                                .unwrap_or_else(|| "Disque —".into());
                            let devices = if reachable && engine.has_answered {
                                format!("{connected} appareils")
                            } else {
                                "— appareils".into()
                            };
                            ui.label(
                                egui::RichText::new(format!("{disk}   {devices}"))
                                    .size(12.0)
                                    .color(sb.muted),
                            );
                            let (rect, _) = ui.allocate_exact_size(
                                egui::vec2(ui.available_width(), 4.0),
                                egui::Sense::hover(),
                            );
                            ui.painter()
                                .rect_filled(rect, egui::CornerRadius::same(2), sb.border);
                            if let Some((percent, _)) = fullest {
                                let mut fill = rect;
                                fill.set_width(rect.width() * (percent / 100.0).clamp(0.0, 1.0));
                                ui.painter()
                                    .rect_filled(fill, egui::CornerRadius::same(2), dot);
                            }
                        })
                        .response
                        .interact(egui::Sense::click())
                        .on_hover_text(format!(
                            "{}\nClic droit : modifier ou retirer",
                            engine.address
                        ));
                    if response.clicked() {
                        self.active = index;
                    }
                    engine_menu(&response, index, can_remove, &mut edit, &mut remove);
                    ui.add_space(6.0);
                }
                let add_button =
                    egui::Button::new(egui::RichText::new("+ Ajouter un moteur").color(sb.text))
                        .fill(egui::Color32::TRANSPARENT)
                        .stroke(egui::Stroke::new(1.0_f32, sb.border))
                        .min_size(egui::vec2(ui.available_width(), 34.0));
                if ui.add(add_button).clicked() {
                    add = true;
                }
            });
        ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
            ui.scope(|ui| {
                // Le bouton du menu garde les couleurs du thème clair, lisibles sur blanc.
                ui.visuals_mut().override_text_color = Some(p.text);
                theme_menu(ui, chosen);
            });
            ui.add_space(4.0);
            ui.label(
                egui::RichText::new(format!(
                    "Actualisation toutes les {} s",
                    self.refresh_interval.as_secs()
                ))
                .size(12.0)
                .color(sb.muted),
            );
            let telegram = self
                .engines
                .iter()
                .filter(|engine| matches!(engine.data.telegram_alerts, Some((_, true))))
                .count();
            ui.label(
                egui::RichText::new(format!("Telegram configuré sur {telegram} moteur(s)"))
                    .size(12.0)
                    .color(sb.muted),
            );
            ui.separator();
        });
        self.handle_engine_actions(edit, remove, add);
    }

    /// Rangée de chiffres clés du moteur affiché (thème Nuit).
    fn show_key_figures(&self, ui: &mut egui::Ui, p: &theme::Palette) {
        let engine = &self.engines[self.active];
        let (disk_on, network_on) = engine.data.monitoring.unwrap_or((true, true));
        let threshold = engine.data.threshold_percent;
        let fullest = engine.fullest_disk();
        let (connected, absent) = engine.device_counts();
        let movements: Vec<_> = engine
            .data
            .network_events
            .iter()
            .filter(|event| event.kind != NetworkEventKind::Present)
            .collect();
        let telegram = engine.data.telegram_alerts;
        let figures: [(&str, String, String, egui::Color32); 4] = [
            match (disk_on, fullest) {
                (false, _) => (
                    "Disque le plus plein",
                    "—".into(),
                    "surveillance désactivée".into(),
                    p.muted,
                ),
                (true, None) => (
                    "Disque le plus plein",
                    "—".into(),
                    "aucun disque".into(),
                    p.muted,
                ),
                (true, Some((percent, name))) => (
                    "Disque le plus plein",
                    format!("{percent:.0} %"),
                    format!("{name} · seuil {threshold:.0} %"),
                    p.usage_color(percent, threshold),
                ),
            },
            if network_on {
                (
                    "Appareils connectés",
                    connected.to_string(),
                    match absent {
                        0 => "tous répondent".into(),
                        n => format!("{n} ne répond(ent) plus"),
                    },
                    p.text,
                )
            } else {
                (
                    "Appareils connectés",
                    "—".into(),
                    "surveillance désactivée".into(),
                    p.muted,
                )
            },
            (
                "Mouvements",
                movements.len().to_string(),
                movements
                    .last()
                    .and_then(|event| event.timestamp.get(11..16))
                    .map(|time| format!("dernier à {time}"))
                    .unwrap_or_else(|| "aucun depuis le démarrage".into()),
                p.text,
            ),
            match telegram {
                Some((alerts, true)) => {
                    let count = [
                        alerts.seuil_disque,
                        alerts.nouvel_appareil,
                        alerts.connexion_deconnexion,
                        alerts.demarrage_arret,
                    ]
                    .iter()
                    .filter(|enabled| **enabled)
                    .count();
                    (
                        "Telegram",
                        "Actif".into(),
                        format!("{count} alerte(s) cochée(s)"),
                        p.accent,
                    )
                }
                Some((_, false)) => (
                    "Telegram",
                    "Inactif".into(),
                    "non configuré sur ce moteur".into(),
                    p.muted,
                ),
                None => (
                    "Telegram",
                    "—".into(),
                    "en attente du moteur".into(),
                    p.muted,
                ),
            },
        ];
        ui.columns(4, |columns| {
            for (column, (label, value, detail, color)) in columns.iter_mut().zip(figures) {
                theme::block_frame(p).show(column, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        egui::RichText::new(label.to_uppercase())
                            .size(11.5)
                            .color(p.muted),
                    );
                    ui.label(egui::RichText::new(value).size(26.0).strong().color(color));
                    ui.add(
                        egui::Label::new(egui::RichText::new(detail).size(12.0).color(p.muted))
                            .truncate(),
                    );
                });
            }
        });
        ui.add_space(10.0);
    }

    /// Texte du pied de fenêtre : moteur affiché et ressources qu'il consomme.
    fn engine_usage_text(&self) -> String {
        let engine = &self.engines[self.active];
        match engine.data.engine_usage {
            Some(usage) => {
                let memory_percent = if usage.memoire_totale_octets == 0 {
                    0.0
                } else {
                    usage.memoire_octets as f64 / usage.memoire_totale_octets as f64 * 100.0
                };
                format!(
                    "CPU moteur {:.1} %  ·  Mémoire {} ({:.1} %)",
                    usage.cpu_pourcentage,
                    format_bytes(usage.memoire_octets),
                    memory_percent
                )
            }
            None => "CPU / mémoire moteur : mesure en cours…".into(),
        }
    }
}

impl eframe::App for NetDiskMonitorApp {
    /// Dessine la fenêtre et demande le traitement des réponses réseau disponibles.
    ///
    /// Les réponses de tous les moteurs sont traitées (analyse automatique au seuil
    /// comprise), mais seul le moteur choisi est dessiné. La mise en page suit le thème :
    /// onglets ou barre latérale, chiffres clés, pied de fenêtre. Les blocs se partagent la
    /// hauteur de la fenêtre ; au-delà de `TWO_COLUMNS_MIN_WIDTH` pixels de large, ils sont
    /// répartis sur deux colonnes.
    fn update(&mut self, context: &egui::Context, _frame: &mut eframe::Frame) {
        for engine in &mut self.engines {
            engine.receive_updates();
        }
        context.request_repaint_after(Duration::from_millis(250));
        self.active = self.active.min(self.engines.len() - 1);
        if self.applied_theme != Some(self.theme) {
            theme::apply(context, self.theme);
            self.applied_theme = Some(self.theme);
        }
        let p = theme::palette(context);
        let bar_frame = egui::Frame::new()
            .fill(p.bar)
            .inner_margin(egui::Margin::symmetric(16, 10))
            .stroke(egui::Stroke::new(1.0_f32, p.border));

        let mut chosen = self.theme;
        // La barre latérale, déclarée en premier, occupe toute la hauteur de la fenêtre.
        if let Some(sb) = p.sidebar {
            egui::SidePanel::left("engines_sidebar")
                .exact_width(260.0)
                .resizable(false)
                .frame(
                    egui::Frame::new()
                        .fill(sb.background)
                        .inner_margin(egui::Margin::same(14)),
                )
                .show(context, |ui| {
                    self.show_engine_sidebar(ui, &p, &sb, &mut chosen)
                });
        }

        let usage = self.engine_usage_text();
        egui::TopBottomPanel::top("header")
            .frame(bar_frame)
            .show(context, |ui| {
                ui.horizontal_wrapped(|ui| {
                    let engine = &mut self.engines[self.active];
                    if p.sidebar.is_some() {
                        ui.vertical(|ui| {
                            ui.label(egui::RichText::new(&engine.name).size(21.0).strong());
                            ui.label(
                                egui::RichText::new(format!("{} · {usage}", engine.address))
                                    .monospace()
                                    .size(12.0)
                                    .color(p.muted),
                            );
                        });
                        ui.add_space(12.0);
                    } else {
                        if p.monospace {
                            ui.label(egui::RichText::new("netdisk").strong().color(p.accent));
                            ui.spacing_mut().item_spacing.x = 0.0;
                            ui.label(egui::RichText::new("monitor").strong());
                            ui.label(egui::RichText::new("_").color(p.muted));
                            ui.spacing_mut().item_spacing.x = 8.0;
                        } else {
                            ui.label(
                                egui::RichText::new("NetDiskMonitor")
                                    .size(18.0)
                                    .strong()
                                    .color(p.heading),
                            );
                        }
                        ui.separator();
                        ui.strong(&engine.name)
                            .on_hover_text("Les réglages qui suivent concernent ce moteur.");
                    }
                    engine.show_monitoring_toggles(ui);
                    ui.separator();
                    engine.show_telegram_alerts_menu(ui);
                    // Menu « Apparence » : dans la barre latérale si elle existe, sinon à
                    // droite s'il reste de la place, sinon à la suite (sans chevauchement).
                    if p.sidebar.is_none() {
                        if ui.max_rect().right() - ui.cursor().min.x >= 250.0 {
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| theme_menu(ui, &mut chosen),
                            );
                        } else {
                            ui.separator();
                            theme_menu(ui, &mut chosen);
                        }
                    }
                });
                if p.sidebar.is_none() {
                    ui.add_space(4.0);
                    self.show_engine_tabs(ui);
                }
            });
        self.set_theme(chosen);

        // Les panneaux du bas doivent être déclarés avant le panneau central. Avec la barre
        // latérale, ces informations sont déjà dans l'en-tête.
        if p.sidebar.is_none() {
            let footer_frame = if p.footer_accent {
                egui::Frame::new()
                    .fill(p.accent)
                    .inner_margin(egui::Margin::symmetric(16, 6))
            } else {
                bar_frame.inner_margin(egui::Margin::symmetric(16, 7))
            };
            egui::TopBottomPanel::bottom("footer")
                .frame(footer_frame)
                .show(context, |ui| {
                    if p.footer_accent {
                        ui.visuals_mut().override_text_color = Some(p.on_accent);
                    }
                    let engine = &self.engines[self.active];
                    ui.horizontal(|ui| {
                        ui.label(format!("Moteur : {} ({})", engine.name, engine.address));
                        ui.separator();
                        ui.label(&usage).on_hover_text(
                            "Ressources consommées par le processus moteur lui-même. \
                             CPU : part de la capacité totale de la machine (tous cœurs).",
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(format!(
                                "Actualisation toutes les {} s",
                                self.refresh_interval.as_secs()
                            ));
                        });
                    });
                });
        }

        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(p.background)
                    .inner_margin(egui::Margin::same(if p.monospace { 10 } else { 16 })),
            )
            .show(context, |ui| {
                if let Some(error) = &self.configuration_error {
                    ui.colored_label(colors::error(ui), format!("Configuration : {error}"));
                }
                if let Some((success, message)) = &self.engines_message {
                    let color = if *success {
                        colors::ok(ui)
                    } else {
                        colors::error(ui)
                    };
                    ui.colored_label(color, message);
                }
                if p.key_figures {
                    self.show_key_figures(ui, &p);
                }
                let engine = &mut self.engines[self.active];
                engine.show_messages(ui);

                // Identifiants propres à chaque moteur : un onglet ne reprend pas l'état
                // (défilement, colonnes) d'un autre.
                ui.push_id(("engine", engine.address.clone()), |ui| {
                    // Les blocs d'une surveillance désactivée sont masqués (tous visibles tant
                    // que le moteur n'a pas donné l'état de ses surveillances).
                    let (disk_on, network_on) = engine.data.monitoring.unwrap_or((true, true));
                    let visible = |block: Block| match block {
                        Block::Disks => disk_on,
                        Block::LargeFiles => true,
                        Block::Devices | Block::Events => network_on,
                    };
                    let mut layout = self.layout;
                    // Deux colonnes seulement si la colonne de droite (réseau) a du contenu.
                    if network_on && ui.available_width() >= TWO_COLUMNS_MIN_WIDTH {
                        ui.columns(2, |columns| {
                            let (left, right) = columns.split_at_mut(1);
                            stacked_visible_blocks(
                                &mut left[0],
                                &[Block::Disks, Block::LargeFiles],
                                &mut layout.left,
                                visible,
                                |block, ui| engine.show_block(block, ui),
                            );
                            stacked_visible_blocks(
                                &mut right[0],
                                &[Block::Devices, Block::Events],
                                &mut layout.right,
                                visible,
                                |block, ui| engine.show_block(block, ui),
                            );
                        });
                    } else {
                        stacked_visible_blocks(
                            ui,
                            &[
                                Block::Disks,
                                Block::LargeFiles,
                                Block::Devices,
                                Block::Events,
                            ],
                            &mut layout.single,
                            visible,
                            |block, ui| engine.show_block(block, ui),
                        );
                    }
                    self.layout = layout;
                });
            });

        let engine = &mut self.engines[self.active];
        engine.show_deletion_dialog(context);
        engine.show_alias_dialog(context);
        engine.show_directory_browser(context);
        self.show_engine_editor(context);
    }
}

/// Démarre le client graphique et un thread d'interrogation par moteur.
///
/// Entrées : arguments de ligne de commande facultatifs, une adresse de moteur chacun
/// (`NetDisk-ui 192.168.1.50:7878 192.168.1.51`) ; ils remplacent la liste de `config.toml`.
/// Sortie : résultat eframe, avec une erreur si la fenêtre ne peut pas être créée.
fn main() -> Result<(), eframe::Error> {
    let (config, configuration_error) = match load_ui_config() {
        Ok(config) => (config, None),
        Err(error) => (Config::default(), Some(error)),
    };
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let engines = engines_to_open(&config, &arguments);
    let open_addresses = Arc::new(Mutex::new(Vec::new()));

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([config.largeur_fenetre_ihm, config.hauteur_fenetre_ihm])
            .with_min_inner_size([
                config.largeur_min_fenetre_ihm,
                config.hauteur_min_fenetre_ihm,
            ]),
        ..Default::default()
    };

    let app_addresses = Arc::clone(&open_addresses);
    let result = eframe::run_native(
        "NetDiskMonitor",
        options,
        Box::new(move |_creation_context| {
            Ok(Box::new(NetDiskMonitorApp::new(
                engines,
                config,
                configuration_error,
                app_addresses,
            )))
        }),
    );

    let addresses = open_addresses
        .lock()
        .map(|addresses| addresses.clone())
        .unwrap_or_default();
    announce_ui_closing(&addresses);
    result
}

/// Moteurs à ouvrir au démarrage : adresses passées en argument, sinon la liste `moteurs`
/// de `config.toml`, sinon `adresse_moteur`. Les adresses en double sont ignorées.
fn engines_to_open(config: &Config, arguments: &[String]) -> Vec<EngineEntry> {
    let mut engines: Vec<EngineEntry> = arguments
        .iter()
        .filter_map(|argument| normalize_engine_address(argument).ok())
        .map(|address| EngineEntry {
            nom: address.clone(),
            adresse: address,
        })
        .collect();
    if engines.is_empty() {
        engines = config
            .moteurs
            .iter()
            .filter_map(|entry| {
                let address = normalize_engine_address(&entry.adresse).ok()?;
                let name = match entry.nom.trim() {
                    "" => address.clone(),
                    name => name.to_owned(),
                };
                Some(EngineEntry {
                    nom: name,
                    adresse: address,
                })
            })
            .collect();
    }
    if engines.is_empty() {
        let address = normalize_engine_address(&config.adresse_moteur)
            .unwrap_or_else(|_| Config::default().adresse_moteur);
        engines.push(EngineEntry {
            nom: address.clone(),
            adresse: address,
        });
    }
    let mut seen = HashSet::new();
    engines.retain(|entry| seen.insert(entry.adresse.clone()));
    engines
}

/// Vérifie une adresse de moteur saisie et ajoute le port par défaut s'il manque.
///
/// Entrées : `input`, `hôte`, `hôte:port`, `[ipv6]` ou `[ipv6]:port`.
/// Sortie : adresse `hôte:port` utilisable par `TcpStream::connect`, ou message d'erreur.
fn normalize_engine_address(input: &str) -> Result<String, String> {
    let input = input.trim();
    if input.is_empty() {
        return Err("Indiquez l'adresse du moteur.".into());
    }
    if input.contains(char::is_whitespace) {
        return Err("L'adresse ne doit pas contenir d'espace.".into());
    }
    let (host, port) = if let Some(rest) = input.strip_prefix('[') {
        // IPv6 entre crochets.
        let (host, after) = rest
            .split_once(']')
            .ok_or_else(|| "Crochet fermant manquant dans l'adresse IPv6.".to_owned())?;
        match after {
            "" => (format!("[{host}]"), None),
            _ => match after.strip_prefix(':') {
                Some(port) => (format!("[{host}]"), Some(port)),
                None => return Err("Adresse invalide après l'adresse IPv6.".into()),
            },
        }
    } else if input.matches(':').count() > 1 {
        // IPv6 sans crochets : pas de port possible.
        (format!("[{input}]"), None)
    } else {
        match input.split_once(':') {
            Some((host, port)) => (host.to_owned(), Some(port)),
            None => (input.to_owned(), None),
        }
    };
    if host.is_empty() || host == "[]" {
        return Err("Indiquez l'adresse IP ou le nom du moteur.".into());
    }
    let port = match port {
        None => DEFAULT_ENGINE_PORT,
        Some(port) => port
            .parse::<u16>()
            .ok()
            .filter(|port| *port != 0)
            .ok_or_else(|| format!("Port invalide : « {port} » (1 à 65535)."))?,
    };
    Ok(format!("{host}:{port}"))
}

/// Écrit la liste `moteurs` dans le fichier de configuration de l'IHM, en conservant les
/// autres réglages, les commentaires et la mise en forme (écriture puis renommage).
fn save_engine_list(path: &Path, engines: &[EngineEntry]) -> Result<(), String> {
    update_config_file(path, |contents| engine_list_document(contents, engines))
}

/// Écrit un réglage de l'IHM (par exemple `theme_ihm`) dans le fichier de configuration.
/// `comment` précède la clé si elle est ajoutée.
fn save_config_value(
    path: &Path,
    key: &str,
    value: toml_edit::Value,
    comment: &str,
) -> Result<(), String> {
    update_config_file(path, |contents| {
        set_config_value(contents, key, value.clone(), comment)
    })
}

/// Lit le fichier de configuration (vide s'il n'existe pas), le transforme avec `change`
/// puis l'écrit à nouveau (écriture puis renommage).
fn update_config_file(
    path: &Path,
    change: impl FnOnce(&str) -> Result<String, String>,
) -> Result<(), String> {
    let contents = match std::fs::read_to_string(path) {
        Ok(contents) => contents,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error.to_string()),
    };
    let updated = change(&contents)?;
    let temporary = path.with_extension("toml.tmp");
    std::fs::write(&temporary, updated).map_err(|error| error.to_string())?;
    std::fs::rename(&temporary, path).map_err(|error| error.to_string())
}

/// Remplace (ou ajoute) la clé `moteurs` dans le texte TOML `contents`.
fn engine_list_document(contents: &str, engines: &[EngineEntry]) -> Result<String, String> {
    let mut array = toml_edit::Array::new();
    for engine in engines {
        let mut table = toml_edit::InlineTable::new();
        table.insert("nom", engine.nom.as_str().into());
        table.insert("adresse", engine.adresse.as_str().into());
        let mut value = toml_edit::Value::InlineTable(table);
        value.decor_mut().set_prefix("\n    ");
        array.push_formatted(value);
    }
    array.set_trailing("\n");
    array.set_trailing_comma(true);
    set_config_value(
        contents,
        "moteurs",
        toml_edit::Value::Array(array),
        "\n# Moteurs affichés par l'IHM (un onglet chacun), modifiables depuis l'IHM.\n\
         # Si la liste est vide ou absente, adresse_moteur est utilisée.\n",
    )
}

/// Remplace la valeur de `key` dans le texte TOML `contents` en gardant son commentaire de
/// fin de ligne, ou ajoute la clé précédée de `comment`.
fn set_config_value(
    contents: &str,
    key: &str,
    value: toml_edit::Value,
    comment: &str,
) -> Result<String, String> {
    let mut document: toml_edit::DocumentMut = contents
        .parse()
        .map_err(|error| format!("config.toml invalide : {error}"))?;
    match document.get_mut(key).and_then(|item| item.as_value_mut()) {
        Some(current) => {
            let decor = current.decor().clone();
            *current = value;
            *current.decor_mut() = decor;
        }
        None => {
            document.insert(key, toml_edit::value(value));
            if let Some(mut key) = document.key_mut(key) {
                key.leaf_decor_mut().set_prefix(comment);
            }
        }
    }
    Ok(document.to_string())
}

/// Prévient les moteurs que l'IHM se ferme ; c'est chaque moteur qui envoie la
/// notification Telegram (sa connexion est détectée à la première demande d'état). Sans
/// réponse, un moteur détectera l'absence de l'IHM après quelques intervalles
/// d'actualisation. Les moteurs sont prévenus en parallèle.
fn announce_ui_closing(engine_addresses: &[String]) {
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("[IHM] Impossible de prévenir les moteurs de la fermeture : {error}");
            return;
        }
    };
    runtime.block_on(async {
        let mut tasks = tokio::task::JoinSet::new();
        for address in engine_addresses {
            let address = address.clone();
            tasks.spawn(async move {
                let result = request_engine(MessageClientToEngine::UiClosing, &address).await;
                (address, result)
            });
        }
        while let Some(joined) = tasks.join_next().await {
            if let Ok((address, Err(error))) = joined {
                eprintln!(
                    "[IHM] Impossible de prévenir le moteur {address} de la fermeture : {error}"
                );
            }
        }
    });
}

/// Lance un thread qui interroge régulièrement le moteur et transmet les réponses à l'interface.
///
/// Entrées : `updates`, canal d'envoi des réponses ou erreurs vers la fenêtre.
/// Sortie : aucune ; le thread s'arrête lorsque l'interface ferme le canal.
fn start_status_polling(
    updates: mpsc::Sender<Result<MessageEngineToClient, String>>,
    mut requests: tokio_mpsc::UnboundedReceiver<MessageClientToEngine>,
    engine_address: String,
    refresh_interval: Duration,
) {
    std::thread::spawn(move || {
        let runtime = match tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            Ok(runtime) => runtime,
            Err(error) => {
                let _ = updates.send(Err(format!(
                    "Impossible de démarrer le client réseau : {error}"
                )));
                return;
            }
        };

        runtime.block_on(async move {
            let mut ticker = tokio::time::interval(refresh_interval);
            loop {
                let request = tokio::select! {
                    _ = ticker.tick() => MessageClientToEngine::GetStatus,
                    request = requests.recv() => match request {
                        Some(request) => request,
                        None => break,
                    },
                };
                let result = request_engine(request, &engine_address).await;
                if updates.send(result).is_err() {
                    break;
                }
            }
        });
    });
}

/// Établit une connexion au moteur et exécute une requête.
///
/// Entrées : `request`, commande à transmettre au moteur.
/// Sortie : réponse du moteur, ou description textuelle de l'erreur réseau/JSON.
async fn request_engine(
    request: MessageClientToEngine,
    engine_address: &str,
) -> Result<MessageEngineToClient, String> {
    // L'analyse des disques et la suppression peuvent être longues : pas de délai de réponse.
    let response_timeout = match request {
        MessageClientToEngine::ScanLargeFiles { .. }
        | MessageClientToEngine::ScanDirectories { .. }
        | MessageClientToEngine::DeleteFiles { .. }
        | MessageClientToEngine::TestTelegram => None,
        _ => Some(RESPONSE_TIMEOUT),
    };
    let stream = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(engine_address))
        .await
        .map_err(|_| "Délai de connexion au moteur dépassé.".to_owned())?
        .map_err(|error| error.to_string())?;
    let (read_half, mut write_half) = stream.into_split();
    let request = serde_json::to_vec(&request).map_err(|error| error.to_string())?;
    write_half
        .write_all(&request)
        .await
        .map_err(|error| error.to_string())?;
    write_half
        .write_all(b"\n")
        .await
        .map_err(|error| error.to_string())?;

    let mut response_line = String::new();
    let mut reader = BufReader::new(read_half);
    let read = reader.read_line(&mut response_line);
    match response_timeout {
        Some(limit) => tokio::time::timeout(limit, read)
            .await
            .map_err(|_| "Le moteur n'a pas répondu à temps.".to_owned())?,
        None => read.await,
    }
    .map_err(|error| error.to_string())?;
    if response_line.is_empty() {
        return Err("Le moteur a fermé la connexion sans réponse.".into());
    }
    serde_json::from_str(&response_line)
        .map_err(|error| format!("Réponse du moteur invalide : {error}"))
}

fn load_ui_config() -> Result<Config, String> {
    let contents = std::fs::read_to_string(CONFIG_PATH)
        .map_err(|error| format!("Impossible de lire config.toml : {error}"))?;
    parse_ui_config(&contents)
}

fn parse_ui_config(contents: &str) -> Result<Config, String> {
    let config: Config = toml::from_str(contents)
        .map_err(|error| format!("Fichier config.toml invalide : {error}"))?;
    config
        .validate()
        .map_err(|error| format!("Configuration invalide : {error}"))?;
    Ok(config)
}

/// Formate une taille en octets en utilisant l'unité binaire appropriée.
///
/// Entrées : `bytes`, taille à convertir.
/// Sortie : chaîne lisible en octets, Ko, Mo, Go ou To.
fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["octets", "Ko", "Mo", "Go", "To"];
    let mut size = bytes as f64;
    let mut unit = 0;
    while size >= 1024.0 && unit < UNITS.len() - 1 {
        size /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} {}", UNITS[unit])
    } else {
        format!("{size:.1} {}", UNITS[unit])
    }
}

fn file_display_name(path: &str) -> String {
    let normalized = path.replace('\\', "/");
    normalized
        .rsplit('/')
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or(path)
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::{
        engine_list_document, engines_to_open, file_display_name, format_bytes,
        normalize_engine_address, parse_ui_config,
    };
    use common::{Config, EngineEntry};

    fn entry(nom: &str, adresse: &str) -> EngineEntry {
        EngineEntry {
            nom: nom.into(),
            adresse: adresse.into(),
        }
    }

    #[test]
    fn normalizes_engine_addresses_and_adds_the_default_port() {
        assert_eq!(
            normalize_engine_address(" 192.168.1.50 ").unwrap(),
            "192.168.1.50:7878"
        );
        assert_eq!(
            normalize_engine_address("pi.local:9000").unwrap(),
            "pi.local:9000"
        );
        assert_eq!(normalize_engine_address("::1").unwrap(), "[::1]:7878");
        assert_eq!(
            normalize_engine_address("[fe80::1]:7000").unwrap(),
            "[fe80::1]:7000"
        );
        assert!(normalize_engine_address("").is_err());
        assert!(normalize_engine_address("192.168.1.50:").is_err());
        assert!(normalize_engine_address("192.168.1.50:70000").is_err());
        assert!(normalize_engine_address("pi salon").is_err());
    }

    #[test]
    fn opens_arguments_then_engine_list_then_single_address() {
        let mut config = Config {
            adresse_moteur: "10.0.0.1:7878".into(),
            ..Config::default()
        };
        assert_eq!(
            engines_to_open(&config, &[]),
            vec![entry("10.0.0.1:7878", "10.0.0.1:7878")]
        );

        config.moteurs = vec![
            entry("Salon", "192.168.1.128"),
            entry("", "192.168.1.129:7878"),
            entry("Doublon", "192.168.1.128:7878"),
        ];
        assert_eq!(
            engines_to_open(&config, &[]),
            vec![
                entry("Salon", "192.168.1.128:7878"),
                entry("192.168.1.129:7878", "192.168.1.129:7878"),
            ]
        );

        let arguments = vec!["192.168.1.50".to_owned()];
        assert_eq!(
            engines_to_open(&config, &arguments),
            vec![entry("192.168.1.50:7878", "192.168.1.50:7878")]
        );
    }

    #[test]
    fn saves_engine_list_while_keeping_other_settings_and_comments() {
        let original = "# Mon commentaire\nadresse_moteur = \"127.0.0.1:7878\" # fin\n";
        let engines = vec![
            entry("Pi \"salon\"", "192.168.1.128:7878"),
            entry("Bureau", "pi2.local:7878"),
        ];
        let saved = engine_list_document(original, &engines).expect("first save");
        assert!(saved.starts_with(original));
        let config: Config = toml::from_str(&saved).expect("valid toml");
        assert_eq!(config.moteurs, engines);
        assert_eq!(config.adresse_moteur, "127.0.0.1:7878");

        // Second enregistrement : la clé existante est remplacée, pas dupliquée.
        let saved_again = engine_list_document(&saved, &engines[..1]).expect("second save");
        assert_eq!(
            saved_again.matches("moteurs").count(),
            saved.matches("moteurs").count()
        );
        let config: Config = toml::from_str(&saved_again).expect("valid toml");
        assert_eq!(config.moteurs, engines[..1]);
    }

    #[test]
    /// Vérifie le formatage des octets et des unités supérieures.
    ///
    /// Entrées : aucune.
    /// Sortie : aucune ; le test échoue si le texte formaté diffère des valeurs attendues.
    fn formats_disk_sizes_in_human_readable_units() {
        assert_eq!(format_bytes(512), "512 octets");
        assert_eq!(format_bytes(1024), "1.0 Ko");
        assert_eq!(format_bytes(1024 * 1024), "1.0 Mo");
    }

    #[test]
    fn displays_file_name_without_hiding_its_full_path() {
        assert_eq!(
            file_display_name(r"C:\Users\test\large-file.iso"),
            "large-file.iso"
        );
    }

    #[test]
    fn reads_all_ui_settings_from_the_shared_config_file() {
        let config = parse_ui_config(include_str!("../../config.example.toml"))
            .expect("parse shared config");

        assert_eq!(config.adresse_moteur, "127.0.0.1:7878");
        assert_eq!(config.intervalle_actualisation_ihm_secondes, 3);
        assert_eq!(config.taille_min_fichier_volumineux_mio, 100);
        assert_eq!(config.nombre_max_fichiers_volumineux, 100);
    }
}
