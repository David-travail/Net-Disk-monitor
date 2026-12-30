//! Moteur NetDiskMonitor : surveille les disques et la table ARP, puis expose
//! l'état et les commandes de configuration au client sur une connexion TCP locale.
//!
//! Fonctions :
//! - `main` : initialise l'état, lance les surveillances et accepte les clients.
//! - `load_config` : charge `config.toml` ou le crée avec les valeurs par défaut.
//! - `validate_config` : vérifie que les intervalles et le seuil sont valides.
//! - `monitor_disks` : actualise périodiquement les informations des disques.
//! - `scan_large_files` / `scan_directories` : recherchent les plus gros fichiers des disques
//!   choisis (avec taille minimale) ou des répertoires choisis (sans taille minimale).
//! - `list_directory` : liste les sous-répertoires d'un répertoire, pour les choisir dans l'IHM.
//! - `monitor_network` : suit les appareils et journalise connexions/déconnexions.
//! - `resolve_hostname` : retrouve le nom d'une machine (mDNS puis DNS inverse).
//! - `mdns_reverse_lookup` : interroge un appareil en mDNS pour obtenir son nom.
//! - `load_aliases` / `save_aliases` : lisent et écrivent `noms_appareils.toml`.
//! - `set_device_alias` : associe un nom personnalisé à une adresse MAC.
//! - `log_network_event` : écrit un événement dans `network_events.log` et le renvoie.
//! - `rotate_event_logs` : tâche qui archive le journal au changement de jour et purge les anciens.
//! - `archive_previous_day_log` : renomme le journal d'un jour passé en `network_events_AAAA-MM-JJ.log`.
//! - `purge_old_logs` : supprime les journaux archivés trop anciens.
//! - `run_macos_arp` : exécute `arp` sous macOS.
//! - `keep_confirmed_macos_entries` : écarte les entrées ARP macOS expirées.
//! - `lan_ipv4_networks` : liste les réseaux locaux (hors VPN et interfaces virtuelles).
//! - `subnet_hosts` : calcule les adresses à balayer d'un sous-réseau.
//! - `read_network_devices` : balaye les réseaux locaux puis lit la table ARP.
//! - `local_machine_devices` : décrit cette machine (IP, MAC, nom d'hôte).
//! - `normalize_mac` : normalise une adresse MAC.
//! - `parse_arp_table` : convertit le texte ARP en appareils.
//! - `queue_telegram` : place un message dans la file d'envoi Telegram.
//! - `telegram_sender` : envoie la file Telegram dans l'ordre, avec nouveaux essais.
//! - `flush_telegram` : attend l'envoi des messages en file (arrêt du moteur).
//! - `device_alert_text` : rédige l'alerte Telegram d'un mouvement d'appareil.
//! - `notify_lifecycle` : signale sur Telegram le démarrage ou l'arrêt du moteur.
//! - `shutdown_signal` : attend Ctrl+C (ou SIGTERM sous Unix).
//! - `set_monitoring` : active ou désactive les surveillances à chaud et les enregistre.
//! - `set_telegram_alerts` : choisit à chaud les événements notifiés sur Telegram.
//! - `save_config_flags` : enregistre des réglages booléens dans `config.toml`.
//! - `register_ui_poll` / `ui_closing` / `watch_ui_clients` : connexion et déconnexion des IHM.
//! - `handle_client` : traite une requête JSON et écrit sa réponse.
//! - `parses_linux_and_windows_arp_entries` : teste l'analyse de lignes ARP.

use common::{
    telegram, Config, DeviceDetails, DiskDetails, EngineUsage, LargeFileDetails,
    MessageClientToEngine, MessageEngineToClient, NetworkEventDetails, NetworkEventKind,
    TelegramAlerts, MAX_ALIAS_CHARS, MAX_DIRECTORY_ENTRIES, MAX_SCAN_DIRECTORIES,
};
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BinaryHeap, HashMap, HashSet},
    error::Error,
    net::{IpAddr, Ipv4Addr, SocketAddrV4},
    path::{Path, PathBuf},
    time::Duration,
};
use sysinfo::{Disks, System};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream, UdpSocket},
    sync::{mpsc as tokio_mpsc, oneshot, watch, RwLock},
    time::sleep,
};

const CONFIG_PATH: &str = "config.toml";
/// Fichier des noms personnalisés d'appareils (adresse MAC -> nom).
const ALIASES_PATH: &str = "noms_appareils.toml";
/// Journal réseau du jour ; les jours précédents sont archivés en `network_events_AAAA-MM-JJ.log`.
const EVENT_LOG_FILE: &str = "network_events.log";
/// Préfixe des journaux réseau archivés.
const EVENT_LOG_ARCHIVE_PREFIX: &str = "network_events_";
/// Délai maximal accordé à un client pour envoyer sa requête.
const CLIENT_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// Taille maximale d'une requête JSON reçue d'un client.
const MAX_REQUEST_BYTES: u64 = 1024 * 1024;

#[derive(Default)]
struct Snapshot {
    disks: Vec<DiskDetails>,
    devices: Vec<DeviceDetails>,
    large_files: Vec<LargeFileDetails>,
    /// Derniers mouvements réseau, limités à `MAX_NETWORK_EVENTS`.
    events: Vec<NetworkEventDetails>,
    /// Dernière mesure de la charge du moteur.
    usage: Option<EngineUsage>,
    /// Problème de détection des appareils, affiché par l'IHM.
    network_warning: Option<String>,
}

/// Avertissement lorsque macOS ne fournit aucune entrée ARP au moteur.
const MACOS_SUDO_WARNING: &str = "Aucun appareil détecté : sous macOS, la table ARP n'est lisible \
     qu'avec les droits administrateur. Relancez le moteur avec sudo (sudo ./engine ou \
     sudo cargo run -p engine).";

/// Période de mesure de la charge CPU et mémoire du moteur.
const USAGE_INTERVAL: Duration = Duration::from_secs(5);

/// Nombre maximal de mouvements réseau conservés pour l'IHM.
const MAX_NETWORK_EVENTS: usize = 100;

struct EngineState {
    snapshot: RwLock<Snapshot>,
    config: watch::Sender<Config>,
    http_client: reqwest::Client,
    /// Noms personnalisés, indexés par adresse MAC normalisée.
    aliases: RwLock<HashMap<String, String>>,
    /// File d'envoi des messages Telegram, traitée par `telegram_sender`.
    telegram: tokio_mpsc::UnboundedSender<TelegramRequest>,
    /// IHM connectées : adresse IP -> instant de la dernière demande d'état.
    ui_clients: std::sync::Mutex<HashMap<IpAddr, tokio::time::Instant>>,
}

/// Période de vérification de la présence des IHM.
const UI_WATCH_INTERVAL: Duration = Duration::from_secs(5);
/// Marge ajoutée à trois intervalles d'actualisation avant de déclarer une IHM déconnectée.
const UI_ABSENCE_MARGIN: Duration = Duration::from_secs(10);

/// Élément de la file d'envoi Telegram.
enum TelegramRequest {
    Message {
        text: String,
        created: chrono::DateTime<chrono::Local>,
    },
    /// Répond lorsque tous les messages placés avant lui ont été traités.
    Flush(oneshot::Sender<()>),
}

/// Durée pendant laquelle un message Telegram en échec est réessayé avant d'être abandonné.
const TELEGRAM_MAX_RETRY: Duration = Duration::from_secs(6 * 3600);
/// Pause entre deux messages Telegram (Telegram limite à environ un message par seconde).
const TELEGRAM_SPACING: Duration = Duration::from_millis(1100);
/// Au-delà de ce retard, le message indique l'heure réelle de l'événement.
const TELEGRAM_LATE_NOTICE: Duration = Duration::from_secs(60);
/// Délai maximal d'envoi des messages en file à l'arrêt du moteur.
const TELEGRAM_SHUTDOWN_FLUSH: Duration = Duration::from_secs(30);

/// Contenu de `noms_appareils.toml`.
#[derive(Default, serde::Serialize, serde::Deserialize)]
struct AliasFile {
    #[serde(default)]
    noms: BTreeMap<String, String>,
}

#[tokio::main]
/// Démarre les tâches de surveillance et le serveur TCP local.
///
/// Entrées : arguments de ligne de commande ignorés.
/// Sortie : `Ok(())` en cas d'arrêt normal, ou une erreur si le serveur ne peut pas démarrer.
async fn main() -> Result<(), Box<dyn Error>> {
    let config = load_config()?;
    let listen_address = config.adresse_ecoute_moteur.clone();
    let (config_tx, _) = watch::channel(config);
    let (telegram_tx, telegram_rx) = tokio_mpsc::unbounded_channel();
    let state = std::sync::Arc::new(EngineState {
        snapshot: RwLock::new(Snapshot::default()),
        config: config_tx,
        http_client: reqwest::Client::builder().build()?,
        aliases: RwLock::new(load_aliases()),
        telegram: telegram_tx,
        ui_clients: Default::default(),
    });

    tokio::spawn(telegram_sender(state.clone(), telegram_rx));

    tokio::spawn(monitor_disks(state.clone()));
    tokio::spawn(monitor_network(state.clone()));
    tokio::spawn(rotate_event_logs(state.clone()));
    tokio::spawn(monitor_engine_usage(state.clone()));
    tokio::spawn(watch_ui_clients(state.clone()));

    let listener = TcpListener::bind(&listen_address).await.map_err(|error| {
        format!(
            "Impossible d'écouter sur {listen_address} (adresse_ecoute_moteur) : {error}. \
             Utilisez 127.0.0.1:7878 (cette machine), 0.0.0.0:7878 (toutes les interfaces) \
             ou une adresse IP de cette machine."
        )
    })?;
    println!("Moteur NetDiskMonitor en écoute sur {listen_address}");
    notify_lifecycle(&state, &format!("démarré (écoute sur {listen_address})"));

    let shutdown = shutdown_signal();
    tokio::pin!(shutdown);
    loop {
        tokio::select! {
            _ = &mut shutdown => break,
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) => {
                    let state = state.clone();
                    tokio::spawn(async move {
                        if let Err(error) = handle_client(stream, state).await {
                            eprintln!("Erreur de communication avec le client : {error}");
                        }
                    });
                }
                Err(error) => eprintln!("Impossible d'accepter une connexion : {error}"),
            },
        }
    }

    println!("Arrêt du moteur NetDiskMonitor…");
    notify_lifecycle(&state, "arrêté");
    flush_telegram(&state, TELEGRAM_SHUTDOWN_FLUSH).await;
    Ok(())
}

/// Attend une demande d'arrêt : Ctrl+C, ou SIGTERM sous Unix.
async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        match signal(SignalKind::terminate()) {
            Ok(mut terminate) => {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = terminate.recv() => {}
                }
            }
            Err(_) => {
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

/// Signale sur Telegram le démarrage ou l'arrêt du moteur, si cette alerte est activée.
///
/// Entrées : `state`, état partagé (configuration et file Telegram) ; `what`, fin du message.
/// Sortie : aucune ; le message est placé dans la file d'envoi.
fn notify_lifecycle(state: &EngineState, what: &str) {
    let config = state.config.borrow().clone();
    if !config.alerte_demarrage_arret_telegram || !telegram::is_configured(&config) {
        return;
    }
    let host = dns_lookup::get_hostname().unwrap_or_else(|_| "machine inconnue".to_owned());
    queue_telegram(state, format!("NetDiskMonitor : moteur {what} sur {host}."));
}

/// Place un message dans la file d'envoi Telegram ; il sera envoyé dans l'ordre d'arrivée.
fn queue_telegram(state: &EngineState, text: String) {
    let request = TelegramRequest::Message {
        text,
        created: chrono::Local::now(),
    };
    if let Err(error) = state.telegram.send(request) {
        if let TelegramRequest::Message { text, .. } = error.0 {
            eprintln!("[Telegram] File d'envoi fermée, message perdu : « {text} »");
        }
    }
}

/// Attend que les messages Telegram déjà en file soient envoyés, au plus `limit`.
async fn flush_telegram(state: &EngineState, limit: Duration) {
    let (done_tx, done_rx) = oneshot::channel();
    if state
        .telegram
        .send(TelegramRequest::Flush(done_tx))
        .is_err()
    {
        return;
    }
    if tokio::time::timeout(limit, done_rx).await.is_err() {
        eprintln!("[Telegram] Arrêt : des messages en attente n'ont pas pu être envoyés.");
    }
}

/// Délai avant le nouvel essai numéro `attempt` (1, 2, …) : 5 s, 10 s, 20 s… jusqu'à 5 min.
fn telegram_retry_delay(attempt: u32) -> Duration {
    Duration::from_secs((5u64 << attempt.saturating_sub(1).min(6)).min(300))
}

/// Envoie les messages de la file Telegram un par un, dans l'ordre, en réessayant ceux
/// qui échouent (réseau, délai dépassé, limite de débit Telegram…) pendant
/// `TELEGRAM_MAX_RETRY`. Un message envoyé en retard indique l'heure de l'événement.
async fn telegram_sender(
    state: std::sync::Arc<EngineState>,
    mut queue: tokio_mpsc::UnboundedReceiver<TelegramRequest>,
) {
    while let Some(request) = queue.recv().await {
        let (text, created) = match request {
            TelegramRequest::Flush(done) => {
                let _ = done.send(());
                continue;
            }
            TelegramRequest::Message { text, created } => (text, created),
        };
        let started = tokio::time::Instant::now();
        let mut attempt = 0;
        loop {
            let config = state.config.borrow().clone();
            if !telegram::is_configured(&config) {
                eprintln!("[Telegram] Non configuré, message abandonné : « {text} »");
                break;
            }
            let late = (chrono::Local::now() - created)
                .to_std()
                .is_ok_and(|age| age >= TELEGRAM_LATE_NOTICE);
            let body = if late {
                format!(
                    "{text} (événement du {}, envoi retardé)",
                    created.format("%d/%m %H:%M:%S")
                )
            } else {
                text.clone()
            };
            match telegram::send_message(&state.http_client, &config, body).await {
                Ok(()) => {
                    println!(
                        "[{}] [Telegram] Envoyé{} : « {text} »",
                        chrono::Local::now().format("%H:%M:%S"),
                        if attempt > 0 {
                            format!(" après {attempt} nouvel(s) essai(s)")
                        } else {
                            String::new()
                        }
                    );
                    break;
                }
                Err(error) => {
                    attempt += 1;
                    if started.elapsed() >= TELEGRAM_MAX_RETRY {
                        eprintln!(
                            "[Telegram] Abandon après {attempt} essai(s) de « {text} » : {error}"
                        );
                        break;
                    }
                    let delay = telegram_retry_delay(attempt);
                    eprintln!(
                        "[Telegram] Échec d'envoi de « {text} » : {error} ; nouvel essai dans {} s",
                        delay.as_secs()
                    );
                    sleep(delay).await;
                }
            }
        }
        sleep(TELEGRAM_SPACING).await;
    }
}

/// Mesure périodiquement la charge CPU et la mémoire du processus moteur.
///
/// La charge CPU est rapportée à l'ensemble des cœurs logiques (100 % = machine saturée).
/// La première mesure CPU n'est disponible qu'après deux relevés.
async fn monitor_engine_usage(state: std::sync::Arc<EngineState>) {
    let pid = match sysinfo::get_current_pid() {
        Ok(pid) => pid,
        Err(error) => {
            eprintln!("[Ressources] Identifiant du processus moteur introuvable : {error}");
            return;
        }
    };
    let cores = std::thread::available_parallelism()
        .map(|count| count.get())
        .unwrap_or(1) as f32;
    let mut system = System::new();
    system.refresh_memory();
    let total_memory = system.total_memory();
    system.refresh_process(pid);
    let mut ticker = tokio::time::interval(USAGE_INTERVAL);
    ticker.tick().await;
    loop {
        ticker.tick().await;
        if !system.refresh_process(pid) {
            continue;
        }
        let Some(process) = system.process(pid) else {
            continue;
        };
        let usage = EngineUsage {
            cpu_pourcentage: (process.cpu_usage() / cores).clamp(0.0, 100.0),
            memoire_octets: process.memory(),
            memoire_totale_octets: total_memory,
        };
        state.snapshot.write().await.usage = Some(usage);
    }
}

/// Charge la configuration depuis `config.toml`, ou crée ce fichier avec les intervalles par défaut.
///
/// Entrées : aucune ; le chemin du fichier est défini par `CONFIG_PATH`.
/// Sortie : configuration validée, ou erreur explicite de lecture, d'écriture ou de syntaxe.
fn load_config() -> Result<Config, Box<dyn Error>> {
    let contents = match std::fs::read_to_string(CONFIG_PATH) {
        Ok(contents) => contents,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let defaults = Config::default();
            let contents = toml::to_string_pretty(&defaults)?;
            std::fs::write(CONFIG_PATH, &contents)?;
            contents
        }
        Err(error) => return Err(error.into()),
    };

    let config: Config = toml::from_str(&contents)?;
    validate_config(&config)?;
    Ok(config)
}

/// Charge les noms personnalisés depuis `noms_appareils.toml`.
///
/// Sortie : table MAC -> nom ; vide si le fichier est absent ou illisible (erreur signalée).
fn load_aliases() -> HashMap<String, String> {
    let contents = match std::fs::read_to_string(ALIASES_PATH) {
        Ok(contents) => contents,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return HashMap::new(),
        Err(error) => {
            eprintln!("[Noms] Lecture de {ALIASES_PATH} impossible : {error}");
            return HashMap::new();
        }
    };
    match toml::from_str::<AliasFile>(&contents) {
        Ok(file) => file
            .noms
            .into_iter()
            .filter_map(|(mac, alias)| {
                let alias = alias.trim().to_owned();
                Some((normalize_mac(&mac)?, alias)).filter(|(_, alias)| !alias.is_empty())
            })
            .collect(),
        Err(error) => {
            eprintln!("[Noms] Fichier {ALIASES_PATH} invalide : {error}");
            HashMap::new()
        }
    }
}

/// Enregistre les noms personnalisés dans `noms_appareils.toml` (écriture puis renommage).
fn save_aliases(aliases: &HashMap<String, String>) -> Result<(), Box<dyn Error + Send + Sync>> {
    let file = AliasFile {
        noms: aliases
            .iter()
            .map(|(mac, alias)| (mac.clone(), alias.clone()))
            .collect(),
    };
    let contents = format!(
        "# Noms personnalises des appareils du reseau local (adresse MAC = nom).\n{}",
        toml::to_string_pretty(&file)?
    );
    let temporary = format!("{ALIASES_PATH}.tmp");
    std::fs::write(&temporary, contents)?;
    std::fs::rename(&temporary, ALIASES_PATH)?;
    Ok(())
}

/// Vérifie et nettoie un nom personnalisé saisi dans l'IHM.
///
/// Sortie : le nom sans espaces superflus (vide pour une suppression), ou un message d'erreur.
fn clean_alias(alias: &str) -> Result<String, String> {
    let alias = alias.trim();
    if alias.chars().count() > MAX_ALIAS_CHARS {
        return Err(format!(
            "Le nom ne doit pas dépasser {MAX_ALIAS_CHARS} caractères."
        ));
    }
    if alias.chars().any(char::is_control) {
        return Err("Le nom ne doit pas contenir de caractère de contrôle.".to_owned());
    }
    Ok(alias.to_owned())
}

/// Associe (ou retire, si `alias` est vide) un nom personnalisé à une adresse MAC,
/// puis enregistre la table dans `noms_appareils.toml`.
async fn set_device_alias(
    state: &EngineState,
    mac: &str,
    alias: &str,
    persist: bool,
) -> MessageEngineToClient {
    let failure = |message: String| MessageEngineToClient::ActionResult {
        success: false,
        message,
    };
    let Some(mac) = normalize_mac(mac) else {
        return failure(format!("Adresse MAC invalide : {mac}"));
    };
    let alias = match clean_alias(alias) {
        Ok(alias) => alias,
        Err(message) => return failure(message),
    };

    let mut aliases = state.aliases.write().await;
    let previous = if alias.is_empty() {
        aliases.remove(&mac)
    } else {
        aliases.insert(mac.clone(), alias.clone())
    };
    if persist {
        if let Err(error) = save_aliases(&aliases) {
            // Restaure l'état précédent pour rester cohérent avec le fichier.
            match previous {
                Some(previous) => aliases.insert(mac.clone(), previous),
                None => aliases.remove(&mac),
            };
            return failure(format!(
                "Enregistrement de {ALIASES_PATH} impossible : {error}"
            ));
        }
    }
    drop(aliases);

    let message = if alias.is_empty() {
        format!("Nom personnalisé retiré pour {mac}.")
    } else {
        format!("{mac} s'appelle désormais « {alias} ».")
    };
    println!("[Noms] {message}");
    MessageEngineToClient::ActionResult {
        success: true,
        message,
    }
}

/// Applique les noms personnalisés courants à une liste d'appareils.
fn apply_aliases<'a>(
    devices: impl Iterator<Item = &'a mut DeviceDetails>,
    aliases: &HashMap<String, String>,
) {
    for device in devices {
        device.alias = aliases.get(&device.mac).cloned();
    }
}

/// Vérifie les valeurs de configuration avant leur utilisation par les tâches.
///
/// Entrées : `config`, configuration à examiner.
/// Sortie : `Ok(())` si elle est valide, sinon une erreur indiquant le réglage invalide.
fn validate_config(config: &Config) -> Result<(), Box<dyn Error>> {
    config.validate().map_err(Into::into)
}

/// Actualise l'état des partitions selon la configuration courante.
///
/// Entrées : `state`, état partagé contenant la configuration et l'instantané du moteur.
/// Sortie : aucune ; la tâche s'exécute jusqu'à la fermeture du canal de configuration.
async fn monitor_disks(state: std::sync::Arc<EngineState>) {
    let mut config_rx = state.config.subscribe();
    let mut alerted_disks = HashSet::new();
    let mut unconfigured_alerts = HashSet::new();

    loop {
        let config = config_rx.borrow().clone();
        if config.activer_surveillance_disque {
            let disks: Vec<DiskDetails> = Disks::new_with_refreshed_list()
                .iter()
                .map(|disk| {
                    let total_bytes = disk.total_space();
                    DiskDetails {
                        name: disk.mount_point().to_string_lossy().into_owned(),
                        total_bytes,
                        used_bytes: total_bytes.saturating_sub(disk.available_space()),
                    }
                })
                .collect();
            let current_disk_names: HashSet<_> =
                disks.iter().map(|disk| disk.name.clone()).collect();
            for disk in &disks {
                let percent = if disk.total_bytes == 0 {
                    0.0
                } else {
                    disk.used_bytes as f64 / disk.total_bytes as f64 * 100.0
                };
                if percent >= f64::from(config.seuil_alerte_disque_pourcentage) {
                    if !config.alerte_seuil_disque_telegram {
                        // Alerte décochée : rien n'est marqué, elle partira si elle est recochée.
                    } else if !telegram::is_configured(&config) {
                        if unconfigured_alerts.insert(disk.name.clone()) {
                            eprintln!(
                                "[Telegram] Seuil disque atteint sur {} ({percent:.1} %), mais Telegram n'est pas configuré.",
                                disk.name
                            );
                        }
                    } else if alerted_disks.insert(disk.name.clone()) {
                        // La file d'envoi réessaie en cas d'échec : une alerte par franchissement.
                        unconfigured_alerts.remove(&disk.name);
                        queue_telegram(
                            &state,
                            format!(
                                "Alerte NetDiskMonitor : le disque {} est occupé à {:.1} % (seuil : {:.1} %).",
                                disk.name, percent, config.seuil_alerte_disque_pourcentage
                            ),
                        );
                    }
                } else {
                    alerted_disks.remove(&disk.name);
                    unconfigured_alerts.remove(&disk.name);
                }
            }
            alerted_disks.retain(|name| current_disk_names.contains(name));
            unconfigured_alerts.retain(|name| current_disk_names.contains(name));
            state.snapshot.write().await.disks = disks;
        } else {
            state.snapshot.write().await.disks.clear();
            alerted_disks.clear();
            unconfigured_alerts.clear();
        }

        tokio::select! {
            _ = sleep(Duration::from_secs(config.intervalle_scrutation_disque_secondes.max(1))) => {}
            result = config_rx.changed() => {
                if result.is_err() {
                    return;
                }
            }
        }
    }
}

/// Points de montage des disques de la machine du moteur.
fn mount_points() -> Vec<PathBuf> {
    Disks::new_with_refreshed_list()
        .iter()
        .map(|disk| disk.mount_point().to_path_buf())
        .collect()
}

/// Dossiers de systèmes de fichiers virtuels, jamais parcourus : leurs tailles sont
/// fictives (ex. /proc/kcore sous Linux).
fn virtual_directories() -> Vec<PathBuf> {
    if cfg!(target_os = "linux") {
        ["/proc", "/sys", "/dev", "/run"]
            .map(PathBuf::from)
            .to_vec()
    } else {
        Vec::new()
    }
}

/// Recherche les plus gros fichiers des disques demandés sans suivre les liens symboliques.
///
/// Entrées : `minimum_size_bytes`, taille minimale ; `maximum_files`, nombre de résultats ;
/// `requested`, points de montage à analyser (vide : tous les disques).
///
/// Chaque disque est analysé sans descendre dans les autres disques montés à l'intérieur
/// (ils ne sont analysés que s'ils sont eux-mêmes choisis). Un même fichier peut être
/// accessible par plusieurs chemins (sous macOS, `/` et `/System/Volumes/Data`) : sous Unix,
/// dossiers et fichiers sont identifiés par (périphérique, inode) pour n'être listés qu'une fois.
fn scan_large_files(
    minimum_size_bytes: u64,
    maximum_files: usize,
    requested: &[String],
) -> Result<Vec<LargeFileDetails>, Box<dyn Error + Send + Sync>> {
    let mount_points = mount_points();
    let roots = select_scan_roots(&mount_points, requested)?;
    let mut excluded: HashSet<PathBuf> = mount_points.into_iter().collect();
    excluded.extend(virtual_directories());
    run_scan(
        LargeFileScan::new(minimum_size_bytes, maximum_files, excluded),
        roots,
        "volume",
    )
}

/// Recherche les plus gros fichiers des répertoires demandés, sans taille minimale :
/// seuls les `maximum_files` plus volumineux sont conservés.
///
/// Contrairement à l'analyse par disque, un disque monté à l'intérieur d'un répertoire
/// choisi est parcouru (le répertoire a été choisi explicitement).
fn scan_directories(
    maximum_files: usize,
    requested: &[String],
) -> Result<Vec<LargeFileDetails>, Box<dyn Error + Send + Sync>> {
    let roots = select_scan_directories(requested)?;
    let excluded = virtual_directories().into_iter().collect();
    run_scan(
        LargeFileScan::new(0, maximum_files, excluded),
        roots,
        "répertoire",
    )
}

/// Parcourt les racines indiquées et renvoie les fichiers retenus, du plus gros au plus petit.
///
/// Entrées : `scan`, analyse préparée ; `roots`, dossiers à parcourir ; `kind`, nature des
/// racines (« volume », « répertoire ») pour les messages.
/// Sortie : erreur si aucune racine n'a pu être lue.
fn run_scan(
    mut scan: LargeFileScan,
    roots: Vec<PathBuf>,
    kind: &str,
) -> Result<Vec<LargeFileDetails>, Box<dyn Error + Send + Sync>> {
    let mut readable_roots = 0;
    for root in roots {
        match std::fs::metadata(&root) {
            Ok(metadata) if !scan.first_visit(&metadata) => {
                // Dossier déjà parcouru par un autre chemin.
                readable_roots += 1;
                continue;
            }
            Ok(_) => {}
            Err(error) => {
                eprintln!(
                    "[Analyse] Impossible de lire le {kind} {} : {error}",
                    root.display()
                );
                continue;
            }
        }
        if scan.visit_directory(&root) {
            readable_roots += 1;
        } else {
            eprintln!("[Analyse] Impossible de lire le {kind} {}", root.display());
        }
    }

    if readable_roots == 0 {
        return Err(format!("Aucun {kind} n'a pu être analysé.").into());
    }
    Ok(scan.into_files())
}

/// Détermine les points de montage à analyser.
///
/// Sortie : tous les disques si `requested` est vide, sinon les disques demandés ;
/// erreur si un disque demandé n'existe pas (seuls les disques connus peuvent être analysés).
fn select_scan_roots(
    mount_points: &[PathBuf],
    requested: &[String],
) -> Result<Vec<PathBuf>, Box<dyn Error + Send + Sync>> {
    if requested.is_empty() {
        return Ok(mount_points.to_vec());
    }
    let mut roots = Vec::new();
    for name in requested {
        let path = PathBuf::from(name);
        if !mount_points.contains(&path) {
            return Err(format!("Disque inconnu : {name}").into());
        }
        if !roots.contains(&path) {
            roots.push(path);
        }
    }
    Ok(roots)
}

/// Vérifie les répertoires demandés par l'IHM.
///
/// Sortie : répertoires absolus existants, sans doublon ; un répertoire contenu dans un
/// autre répertoire demandé est retiré (il est parcouru avec lui). Erreur si la liste est
/// vide ou trop longue, ou si un chemin n'est pas un répertoire absolu accessible.
fn select_scan_directories(
    requested: &[String],
) -> Result<Vec<PathBuf>, Box<dyn Error + Send + Sync>> {
    if requested.is_empty() {
        return Err("Aucun répertoire à analyser.".into());
    }
    if requested.len() > MAX_SCAN_DIRECTORIES {
        return Err(format!("Au plus {MAX_SCAN_DIRECTORIES} répertoires par analyse.").into());
    }
    let mut roots = Vec::new();
    for name in requested {
        let path = PathBuf::from(name);
        if !path.is_absolute() {
            return Err(format!("Chemin non absolu : {name}").into());
        }
        match std::fs::metadata(&path) {
            Ok(metadata) if metadata.is_dir() => roots.push(path),
            Ok(_) => return Err(format!("Ce n'est pas un répertoire : {name}").into()),
            Err(error) => return Err(format!("Répertoire inaccessible : {name} ({error})").into()),
        }
    }
    // Le tri par composants place chaque répertoire avant ceux qu'il contient.
    roots.sort();
    let mut kept: Vec<PathBuf> = Vec::new();
    for root in roots {
        if !kept.iter().any(|parent| root.starts_with(parent)) {
            kept.push(root);
        }
    }
    Ok(kept)
}

/// Liste les sous-répertoires d'un répertoire de la machine du moteur, pour que l'IHM
/// choisisse les répertoires à analyser. Les liens symboliques ne sont pas listés.
///
/// Entrées : `path`, chemin absolu ; vide pour lister les disques (points de montage).
/// Sortie : `DirectoryListing`, avec `erreur` renseignée en cas d'échec.
fn list_directory(path: &str) -> MessageEngineToClient {
    if path.trim().is_empty() {
        let mut directories: Vec<String> = mount_points()
            .iter()
            .map(|mount| mount.to_string_lossy().into_owned())
            .collect();
        directories.sort();
        directories.dedup();
        return MessageEngineToClient::DirectoryListing {
            path: String::new(),
            parent: None,
            directories,
            tronque: false,
            erreur: None,
        };
    }
    let directory = Path::new(path);
    let parent = directory
        .parent()
        .map(|parent| parent.to_string_lossy().into_owned());
    let failure = |message: String| MessageEngineToClient::DirectoryListing {
        path: path.to_owned(),
        parent: parent.clone(),
        directories: Vec::new(),
        tronque: false,
        erreur: Some(message),
    };
    if !directory.is_absolute() {
        return failure(format!("Chemin non absolu : {path}"));
    }
    let entries = match std::fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) => return failure(format!("Lecture impossible de {path} : {error}")),
    };
    let mut directories: Vec<String> = entries
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .map(|entry| entry.path().to_string_lossy().into_owned())
        .collect();
    directories.sort_by_key(|name| name.to_lowercase());
    let tronque = directories.len() > MAX_DIRECTORY_ENTRIES;
    directories.truncate(MAX_DIRECTORY_ENTRIES);
    MessageEngineToClient::DirectoryListing {
        path: path.to_owned(),
        parent,
        directories,
        tronque,
        erreur: None,
    }
}

/// État d'une analyse des fichiers volumineux.
#[derive(Default)]
struct LargeFileScan {
    minimum_size_bytes: u64,
    maximum_files: usize,
    /// Plus gros fichiers trouvés (taille, chemin), le plus petit en tête ; jamais plus de
    /// `maximum_files` : la mémoire reste bornée même sans taille minimale.
    files: BinaryHeap<Reverse<(u64, String)>>,
    /// Dossiers déjà parcourus, identifiés par (périphérique, inode).
    visited_directories: HashSet<(u64, u64)>,
    /// Fichiers déjà retenus, identifiés par (périphérique, inode).
    seen_files: HashSet<(u64, u64)>,
    /// Dossiers dans lesquels ne pas descendre : autres disques montés, systèmes virtuels.
    excluded_directories: HashSet<PathBuf>,
}

/// Identité physique d'un fichier ou dossier (Unix uniquement).
#[cfg(unix)]
fn file_identity(metadata: &std::fs::Metadata) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    Some((metadata.dev(), metadata.ino()))
}

/// Identité physique d'un fichier ou dossier : indisponible hors Unix.
#[cfg(not(unix))]
fn file_identity(_metadata: &std::fs::Metadata) -> Option<(u64, u64)> {
    None
}

impl LargeFileScan {
    /// Prépare une analyse.
    fn new(
        minimum_size_bytes: u64,
        maximum_files: usize,
        excluded_directories: HashSet<PathBuf>,
    ) -> Self {
        Self {
            minimum_size_bytes,
            maximum_files,
            excluded_directories,
            ..Self::default()
        }
    }

    /// Fichiers retenus, du plus gros au plus petit.
    fn into_files(self) -> Vec<LargeFileDetails> {
        // Trié par `Reverse` croissant, donc par taille décroissante.
        self.files
            .into_sorted_vec()
            .into_iter()
            .map(|Reverse((size_bytes, path))| LargeFileDetails { path, size_bytes })
            .collect()
    }

    /// Indique si le dossier décrit par `metadata` n'a pas encore été parcouru, et le note.
    fn first_visit(&mut self, metadata: &std::fs::Metadata) -> bool {
        file_identity(metadata).map_or(true, |key| self.visited_directories.insert(key))
    }

    /// Retient un fichier s'il atteint la taille minimale et fait partie des plus gros.
    fn consider_file(&mut self, path: &Path, metadata: &std::fs::Metadata) {
        let size = metadata.len();
        if size < self.minimum_size_bytes || self.maximum_files == 0 {
            return;
        }
        if self.files.len() >= self.maximum_files
            && self
                .files
                .peek()
                .is_some_and(|Reverse((smallest, _))| size <= *smallest)
        {
            return;
        }
        // Un même fichier atteint par plusieurs chemins (lien physique) n'est retenu qu'une fois.
        if !file_identity(metadata).is_none_or(|key| self.seen_files.insert(key)) {
            return;
        }
        self.files
            .push(Reverse((size, path.to_string_lossy().into_owned())));
        if self.files.len() > self.maximum_files {
            self.files.pop();
        }
    }

    /// Parcourt récursivement un dossier.
    ///
    /// Sortie : `true` si le dossier a pu être lu.
    fn visit_directory(&mut self, path: &Path) -> bool {
        let entries = match std::fs::read_dir(path) {
            Ok(entries) => entries,
            Err(error) => {
                eprintln!(
                    "[Analyse] Lecture impossible de {} : {error}",
                    path.display()
                );
                return false;
            }
        };

        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    eprintln!(
                        "[Analyse] Entrée illisible dans {} : {error}",
                        path.display()
                    );
                    continue;
                }
            };
            let file_type = match entry.file_type() {
                Ok(file_type) => file_type,
                Err(error) => {
                    eprintln!(
                        "[Analyse] Type inaccessible pour {} : {error}",
                        entry.path().display()
                    );
                    continue;
                }
            };
            if !file_type.is_dir() && !file_type.is_file() {
                continue;
            }
            // `DirEntry::metadata` ne suit pas les liens symboliques.
            let metadata = match entry.metadata() {
                Ok(metadata) => metadata,
                Err(error) => {
                    eprintln!(
                        "[Analyse] Métadonnées inaccessibles pour {} : {error}",
                        entry.path().display()
                    );
                    continue;
                }
            };

            if file_type.is_dir() {
                if self.excluded_directories.contains(&entry.path()) {
                    continue;
                }
                if self.first_visit(&metadata) {
                    self.visit_directory(&entry.path());
                }
            } else {
                self.consider_file(&entry.path(), &metadata);
            }
        }
        true
    }
}

/// Supprime uniquement les fichiers réguliers présents dans le dernier résultat d'analyse.
async fn delete_selected_files(
    state: &std::sync::Arc<EngineState>,
    paths: Vec<String>,
) -> MessageEngineToClient {
    let maximum_files = state.config.borrow().nombre_max_fichiers_volumineux;
    if paths.is_empty() || paths.len() > maximum_files {
        return MessageEngineToClient::FilesDeleted {
            success: false,
            message: format!(
                "Sélection invalide : choisissez entre 1 et {maximum_files} fichiers."
            ),
        };
    }

    let candidates: HashSet<_> = state
        .snapshot
        .read()
        .await
        .large_files
        .iter()
        .map(|file| file.path.clone())
        .collect();
    let mut unique_paths = HashSet::new();
    let mut deleted_paths = Vec::new();
    let mut errors = Vec::new();

    for path in paths {
        if !unique_paths.insert(path.clone()) {
            continue;
        }
        if !candidates.contains(&path) || !Path::new(&path).is_absolute() {
            errors.push(format!(
                "{path} : fichier absent du dernier résultat d'analyse"
            ));
            continue;
        }

        match std::fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.file_type().is_file() => {
                if let Err(error) = std::fs::remove_file(&path) {
                    errors.push(format!("{path} : {error}"));
                } else {
                    deleted_paths.push(path);
                }
            }
            Ok(_) => errors.push(format!("{path} : ce n'est pas un fichier régulier")),
            Err(error) => errors.push(format!("{path} : {error}")),
        }
    }

    if !deleted_paths.is_empty() {
        let deleted: HashSet<_> = deleted_paths.iter().cloned().collect();
        state
            .snapshot
            .write()
            .await
            .large_files
            .retain(|file| !deleted.contains(&file.path));
    }
    for error in &errors {
        eprintln!("[Suppression] {error}");
    }

    let success = errors.is_empty() && !deleted_paths.is_empty();
    let message = if errors.is_empty() {
        format!("{} fichier(s) supprimé(s).", deleted_paths.len())
    } else {
        format!(
            "{} fichier(s) supprimé(s), {} échec(s) : {}",
            deleted_paths.len(),
            errors.len(),
            errors
                .iter()
                .take(3)
                .cloned()
                .collect::<Vec<_>>()
                .join("; ")
        )
    };
    MessageEngineToClient::FilesDeleted { success, message }
}

/// Actualise les appareils du réseau local à l'intervalle configuré et journalise
/// les connexions et déconnexions dans `network_events.log`.
///
/// Entrées : `state`, état partagé contenant la configuration et l'instantané du moteur.
/// Sortie : aucune ; les erreurs de lecture sont journalisées et la tâche continue.
async fn monitor_network(state: std::sync::Arc<EngineState>) {
    let mut config_rx = state.config.subscribe();
    // MAC -> (dernier état connu, nombre de scans consécutifs manqués)
    let mut tracked: HashMap<String, (DeviceDetails, u8)> = HashMap::new();
    let mut first_scan = true;
    let mut scan_no: u64 = 0;
    // MAC -> numéro du dernier scan où la résolution du nom a été tentée
    let mut last_attempt: HashMap<String, u64> = HashMap::new();
    // Toutes les MAC vues depuis le démarrage : seules les autres déclenchent une alerte.
    let mut ever_seen: HashSet<String> = HashSet::new();

    loop {
        let config = config_rx.borrow().clone();
        let cycle_start = tokio::time::Instant::now();
        if config.activer_surveillance_reseau {
            match read_network_devices().await {
                Ok((mut found, local_devices)) => {
                    // macOS ne renvoie qu'une table ARP vide aux programmes lancés sans sudo.
                    let warning = (cfg!(target_os = "macos") && found.is_empty())
                        .then(|| MACOS_SUDO_WARNING.to_owned());
                    {
                        let mut snapshot = state.snapshot.write().await;
                        if warning.is_some() && snapshot.network_warning.is_none() {
                            eprintln!("[Réseau] ATTENTION : {MACOS_SUDO_WARNING}");
                        }
                        snapshot.network_warning = warning;
                    }
                    scan_no += 1;

                    // Conserve le nom déjà connu d'un appareil.
                    for device in found.iter_mut() {
                        if device.hostname.is_none() {
                            if let Some((known, _)) = tracked.get(&device.mac) {
                                device.hostname = known.hostname.clone();
                            }
                        }
                    }

                    // Résout en parallèle les noms manquants (nouvel appareil, puis
                    // une nouvelle tentative tous les 10 scans).
                    let mut tasks = tokio::task::JoinSet::new();
                    for (index, device) in found.iter().enumerate() {
                        let retry = last_attempt
                            .get(&device.mac)
                            .map_or(true, |last| scan_no - *last >= 10);
                        if device.hostname.is_none() && retry {
                            last_attempt.insert(device.mac.clone(), scan_no);
                            let ip = device.ip.clone();
                            tasks.spawn(async move { (index, resolve_hostname(&ip).await) });
                        }
                    }
                    while let Some(result) = tasks.join_next().await {
                        if let Ok((index, Some(name))) = result {
                            found[index].hostname = Some(name);
                        }
                    }

                    apply_aliases(found.iter_mut(), &*state.aliases.read().await);

                    println!(
                        "[{}] [Réseau] Scan terminé : {} appareil(s)",
                        chrono::Local::now().format("%H:%M:%S"),
                        found.len()
                    );

                    let mut seen = HashSet::new();
                    let mut events = Vec::new();
                    for device in found {
                        seen.insert(device.mac.clone());
                        match tracked.get_mut(&device.mac) {
                            Some(entry) => {
                                entry.0 = device;
                                entry.1 = 0;
                            }
                            None => {
                                let kind = if first_scan {
                                    NetworkEventKind::Present
                                } else {
                                    NetworkEventKind::Connexion
                                };
                                events.push(log_network_event(kind, &device));
                                let is_new = ever_seen.insert(device.mac.clone());
                                if !first_scan && telegram::is_configured(&config) {
                                    if is_new && config.alerte_nouvel_appareil_telegram {
                                        queue_telegram(
                                            &state,
                                            device_alert_text(
                                                "nouvel appareil sur le réseau local",
                                                &device,
                                            ),
                                        );
                                    } else if config.alerte_connexion_deconnexion_telegram {
                                        queue_telegram(
                                            &state,
                                            device_alert_text("connexion", &device),
                                        );
                                    }
                                }
                                tracked.insert(device.mac.clone(), (device, 0));
                            }
                        }
                    }

                    let mut gone = Vec::new();
                    for (mac, (_, missed)) in tracked.iter_mut() {
                        if !seen.contains(mac) {
                            *missed += 1;
                            if *missed >= config.scans_manques_avant_deconnexion {
                                gone.push(mac.clone());
                            }
                        }
                    }
                    for mac in gone {
                        if let Some((device, _)) = tracked.remove(&mac) {
                            events.push(log_network_event(NetworkEventKind::Deconnexion, &device));
                            if config.alerte_connexion_deconnexion_telegram
                                && telegram::is_configured(&config)
                            {
                                queue_telegram(&state, device_alert_text("déconnexion", &device));
                            }
                        }
                    }

                    first_scan = false;
                    let mut devices: Vec<DeviceDetails> = tracked
                        .values()
                        .map(|(device, missed)| DeviceDetails {
                            scans_manques: *missed,
                            ..device.clone()
                        })
                        .collect();
                    devices.sort_by_key(|device| device.ip.parse::<Ipv4Addr>().ok());
                    // Cette machine en tête de liste, hors suivi des connexions.
                    devices.splice(0..0, local_devices);
                    let mut snapshot = state.snapshot.write().await;
                    snapshot.devices = devices;
                    snapshot.events.extend(events);
                    let excess = snapshot.events.len().saturating_sub(MAX_NETWORK_EVENTS);
                    snapshot.events.drain(..excess);
                }
                Err(error) => eprintln!("[Réseau] Échec de lecture des appareils : {error}"),
            }
        } else {
            tracked.clear();
            last_attempt.clear();
            ever_seen.clear();
            first_scan = true;
            let mut snapshot = state.snapshot.write().await;
            snapshot.devices.clear();
            snapshot.network_warning = None;
        }

        tokio::select! {
            _ = sleep(Duration::from_secs(config.intervalle_scrutation_reseau_secondes.max(1)).saturating_sub(cycle_start.elapsed())) => {}
            result = config_rx.changed() => {
                if result.is_err() {
                    return;
                }
            }
        }
    }
}

/// Rédige l'alerte Telegram d'un mouvement d'appareil.
///
/// Entrées : `what`, nature du mouvement ; `device`, appareil concerné.
/// Sortie : texte du message.
fn device_alert_text(what: &str, device: &DeviceDetails) -> String {
    format!(
        "NetDiskMonitor : {what} : {} ({}) {}",
        device.ip,
        device.mac,
        device.display_name().unwrap_or("nom inconnu")
    )
}

/// Résout le nom d'une machine à partir de son adresse IP : d'abord en interrogeant
/// directement l'appareil en mDNS (Bonjour/Avahi), puis par DNS inverse.
///
/// Entrées : `ip`, adresse IPv4 au format texte.
/// Sortie : le nom, ou `None` si aucune méthode n'aboutit (3 secondes au plus).
async fn resolve_hostname(ip: &str) -> Option<String> {
    let addr: IpAddr = ip.parse().ok()?;
    if let IpAddr::V4(v4) = addr {
        if let Some(name) = mdns_reverse_lookup(v4).await {
            return Some(name);
        }
    }
    let name = tokio::time::timeout(
        Duration::from_secs(2),
        tokio::task::spawn_blocking(move || dns_lookup::lookup_addr(&addr)),
    )
    .await
    .ok()?
    .ok()?
    .ok()?;

    if name.is_empty() || name == addr.to_string() {
        None
    } else {
        Some(name)
    }
}

/// Délai d'attente d'une réponse mDNS.
const MDNS_TIMEOUT: Duration = Duration::from_secs(1);

/// Demande son nom à un appareil par une requête mDNS « unicast » (PTR sur
/// `d.c.b.a.in-addr.arpa`, envoyée au port 5353 de l'appareil).
///
/// Sortie : le nom sans le suffixe `.local`, ou `None` sans réponse exploitable.
async fn mdns_reverse_lookup(ip: Ipv4Addr) -> Option<String> {
    let id = (std::process::id() as u16) ^ u16::from_be_bytes([ip.octets()[2], ip.octets()[3]]);
    let query = build_ptr_query(ip, id);
    let socket = UdpSocket::bind("0.0.0.0:0").await.ok()?;
    socket
        .send_to(&query, SocketAddrV4::new(ip, 5353))
        .await
        .ok()?;

    let mut buffer = [0u8; 1500];
    let deadline = tokio::time::Instant::now() + MDNS_TIMEOUT;
    loop {
        let (length, from) = tokio::time::timeout_at(deadline, socket.recv_from(&mut buffer))
            .await
            .ok()?
            .ok()?;
        if from.ip() != IpAddr::V4(ip) {
            continue;
        }
        if let Some(name) = parse_ptr_response(&buffer[..length], id) {
            let name = name.trim_end_matches('.');
            let name = name.strip_suffix(".local").unwrap_or(name);
            return Some(name.to_owned()).filter(|name| !name.is_empty());
        }
    }
}

/// Construit une requête DNS PTR pour l'adresse inverse de `ip`.
fn build_ptr_query(ip: Ipv4Addr, id: u16) -> Vec<u8> {
    let mut packet = Vec::with_capacity(64);
    packet.extend_from_slice(&id.to_be_bytes());
    // Indicateurs à 0 (requête standard), 1 question, aucune autre section.
    packet.extend_from_slice(&[0, 0, 0, 1, 0, 0, 0, 0, 0, 0]);
    let octets = ip.octets();
    let mut labels: Vec<String> = octets.iter().rev().map(u8::to_string).collect();
    labels.push("in-addr".to_owned());
    labels.push("arpa".to_owned());
    for label in labels {
        packet.push(label.len() as u8);
        packet.extend_from_slice(label.as_bytes());
    }
    packet.push(0);
    packet.extend_from_slice(&[0, 12, 0, 1]); // type PTR, classe IN
    packet
}

/// Extrait le nom de la première réponse PTR d'un paquet DNS dont l'identifiant vaut `id`.
fn parse_ptr_response(packet: &[u8], id: u16) -> Option<String> {
    if packet.len() < 12 || u16::from_be_bytes([packet[0], packet[1]]) != id {
        return None;
    }
    let is_response = packet[2] & 0x80 != 0;
    let questions = u16::from_be_bytes([packet[4], packet[5]]);
    let answers = u16::from_be_bytes([packet[6], packet[7]]);
    if !is_response || answers == 0 {
        return None;
    }

    let mut offset = 12;
    for _ in 0..questions {
        offset = read_dns_name(packet, offset)?.1 + 4;
    }
    for _ in 0..answers {
        let (_, after_name) = read_dns_name(packet, offset)?;
        let header = packet.get(after_name..after_name + 10)?;
        let record_type = u16::from_be_bytes([header[0], header[1]]);
        let data_length = u16::from_be_bytes([header[8], header[9]]) as usize;
        let data_start = after_name + 10;
        if record_type == 12 {
            return read_dns_name(packet, data_start).map(|(name, _)| name);
        }
        offset = data_start + data_length;
    }
    None
}

/// Lit un nom DNS (avec pointeurs de compression) à partir de `offset`.
///
/// Sortie : le nom pointé (`a.b.c.`) et la position qui suit le nom dans le paquet.
fn read_dns_name(packet: &[u8], mut offset: usize) -> Option<(String, usize)> {
    let mut name = String::new();
    let mut end = None;
    for _ in 0..64 {
        let length = *packet.get(offset)? as usize;
        if length == 0 {
            return Some((name, end.unwrap_or(offset + 1)));
        }
        if length & 0xC0 == 0xC0 {
            let pointer = ((length & 0x3F) << 8) | *packet.get(offset + 1)? as usize;
            end.get_or_insert(offset + 2);
            offset = pointer;
            continue;
        }
        let label = packet.get(offset + 1..offset + 1 + length)?;
        name.push_str(&String::from_utf8_lossy(label));
        name.push('.');
        offset += 1 + length;
    }
    None
}

/// Archive le journal réseau au démarrage puis à chaque changement de jour, et supprime
/// les archives plus anciennes que `duree_conservation_journaux_jours`.
///
/// Entrées : `state`, état partagé contenant la configuration.
/// Sortie : aucune ; la tâche vérifie le jour chaque minute (robuste à la mise en veille).
async fn rotate_event_logs(state: std::sync::Arc<EngineState>) {
    let log_dir = Path::new(".");
    let mut last_day = None;
    loop {
        let today = chrono::Local::now().date_naive();
        if last_day != Some(today) {
            archive_previous_day_log(log_dir, today);
            let retention = state.config.borrow().duree_conservation_journaux_jours;
            purge_old_logs(log_dir, today, retention);
            last_day = Some(today);
        }
        sleep(Duration::from_secs(60)).await;
    }
}

/// Renomme `network_events.log` en `network_events_AAAA-MM-JJ.log` s'il a été écrit pour la
/// dernière fois avant `today` ; le contenu est ajouté à l'archive si celle-ci existe déjà.
///
/// Entrées : `dir`, dossier des journaux ; `today`, date locale du jour.
/// Sortie : aucune ; les erreurs sont signalées sur la sortie d'erreur.
fn archive_previous_day_log(dir: &Path, today: chrono::NaiveDate) {
    let current = dir.join(EVENT_LOG_FILE);
    let Ok(modified) = std::fs::metadata(&current).and_then(|metadata| metadata.modified()) else {
        return;
    };
    let day = chrono::DateTime::<chrono::Local>::from(modified).date_naive();
    if day >= today {
        return;
    }
    let archive = dir.join(format!(
        "{EVENT_LOG_ARCHIVE_PREFIX}{}.log",
        day.format("%Y-%m-%d")
    ));
    let result = if archive.exists() {
        std::fs::read(&current).and_then(|contents| {
            use std::io::Write;
            std::fs::OpenOptions::new()
                .append(true)
                .open(&archive)?
                .write_all(&contents)?;
            std::fs::remove_file(&current)
        })
    } else {
        std::fs::rename(&current, &archive)
    };
    match result {
        Ok(()) => println!("[Journal] Journal réseau archivé : {}", archive.display()),
        Err(error) => eprintln!("[Journal] Archivage de {EVENT_LOG_FILE} impossible : {error}"),
    }
}

/// Supprime les journaux archivés datés de plus de `retention_days` jours avant `today`.
///
/// Entrées : `dir`, dossier des journaux ; `today`, date locale ; `retention_days`, durée de conservation.
/// Sortie : aucune ; les erreurs sont signalées sur la sortie d'erreur.
fn purge_old_logs(dir: &Path, today: chrono::NaiveDate, retention_days: u32) {
    let Some(limit) = today.checked_sub_days(chrono::Days::new(u64::from(retention_days))) else {
        return;
    };
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) => {
            eprintln!("[Journal] Lecture du dossier des journaux impossible : {error}");
            return;
        }
    };
    for entry in entries.flatten() {
        let file_name = entry.file_name();
        let Some(date) = file_name
            .to_str()
            .and_then(|name| name.strip_prefix(EVENT_LOG_ARCHIVE_PREFIX))
            .and_then(|name| name.strip_suffix(".log"))
            .and_then(|date| chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d").ok())
        else {
            continue;
        };
        if date < limit {
            match std::fs::remove_file(entry.path()) {
                Ok(()) => println!(
                    "[Journal] Ancien journal supprimé : {}",
                    entry.path().display()
                ),
                Err(error) => eprintln!(
                    "[Journal] Suppression de {} impossible : {error}",
                    entry.path().display()
                ),
            }
        }
    }
}

/// Ajoute un événement horodaté à `network_events.log` et l'affiche dans la console.
///
/// Entrées : `kind`, nature du mouvement ; `device`, appareil concerné.
/// Sortie : l'événement horodaté, à transmettre à l'IHM ; les erreurs d'écriture du journal
/// sont signalées sur la sortie d'erreur.
fn log_network_event(kind: NetworkEventKind, device: &DeviceDetails) -> NetworkEventDetails {
    use std::io::Write;

    let now = std::time::SystemTime::now();
    let secs = now
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    let timestamp = chrono::DateTime::<chrono::Local>::from(now)
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();
    let label = kind.as_str();
    let name = device.display_name().unwrap_or("-");
    println!(
        "[{timestamp}] [Réseau] {label} : {} ({}) {name}",
        device.ip, device.mac
    );

    let log_dir = Path::new(".");
    archive_previous_day_log(log_dir, chrono::Local::now().date_naive());
    let result = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_dir.join(EVENT_LOG_FILE))
        .and_then(|mut file| {
            writeln!(
                file,
                "{secs} [{timestamp}] {label} {} {} {name}",
                device.ip, device.mac
            )
        });
    if let Err(error) = result {
        eprintln!("[Réseau] Écriture du journal impossible : {error}");
    }

    NetworkEventDetails {
        timestamp,
        kind,
        device: device.clone(),
    }
}

/// Détermine l'adresse IPv4 de la route par défaut sans envoyer de paquet.
///
/// Sert de solution de secours : avec un VPN actif, cette adresse est celle du tunnel.
async fn default_route_ipv4() -> Option<Ipv4Addr> {
    let socket = UdpSocket::bind("0.0.0.0:0").await.ok()?;
    socket.connect("8.8.8.8:80").await.ok()?;
    match socket.local_addr().ok()?.ip() {
        IpAddr::V4(ip) => Some(ip),
        _ => None,
    }
}

/// Indique si une interface est virtuelle (VPN, tunnel, conteneur, machine virtuelle).
fn is_virtual_interface(name: &str) -> bool {
    const PREFIXES: [&str; 13] = [
        "utun", "tun", "tap", "wg", "ppp", "ipsec", "docker", "br-", "veth", "virbr", "vmnet",
        "vboxnet", "awdl",
    ];
    let name = name.to_ascii_lowercase();
    PREFIXES.iter().any(|prefix| name.starts_with(prefix))
}

/// Liste les réseaux locaux IPv4 à balayer : interfaces physiques avec adresse de diffusion,
/// hors boucle locale, lien-local, VPN et interfaces virtuelles.
///
/// Sortie : triplets (nom de l'interface, adresse locale, masque).
fn lan_ipv4_networks() -> Vec<(String, Ipv4Addr, Ipv4Addr)> {
    let interfaces = match get_if_addrs::get_if_addrs() {
        Ok(interfaces) => interfaces,
        Err(error) => {
            eprintln!("[Réseau] Liste des interfaces indisponible : {error}");
            return Vec::new();
        }
    };
    let mut networks = Vec::new();
    for interface in interfaces {
        if let get_if_addrs::IfAddr::V4(addr) = &interface.addr {
            if !addr.ip.is_loopback()
                && !addr.ip.is_link_local()
                && addr.broadcast.is_some()
                && !is_virtual_interface(&interface.name)
                && !networks.iter().any(|(_, ip, _)| *ip == addr.ip)
            {
                networks.push((interface.name.clone(), addr.ip, addr.netmask));
            }
        }
    }
    networks
}

/// Adresses d'hôtes du sous-réseau de `ip`, hors `ip` elle-même.
///
/// Les masques plus larges qu'un /24 sont ramenés au /24 contenant `ip`, pour limiter
/// le balayage à 254 adresses.
fn subnet_hosts(ip: Ipv4Addr, netmask: Ipv4Addr) -> Vec<Ipv4Addr> {
    let mask = u32::from(netmask).max(0xFFFF_FF00);
    let network = u32::from(ip) & mask;
    let broadcast = network | !mask;
    ((network + 1)..broadcast)
        .map(Ipv4Addr::from)
        .filter(|host| *host != ip)
        .collect()
}

/// Balayage actif des réseaux locaux pour peupler la table ARP, même avec des appareils
/// qui n'ont jamais parlé à cette machine.
///
/// Sur macOS, utilise `/sbin/ping` (binaire système) ; ailleurs, un paquet UDP par adresse.
async fn sweep_hosts(hosts: Vec<Ipv4Addr>) {
    if cfg!(target_os = "macos") {
        ping_sweep(hosts).await;
    } else {
        udp_sweep(hosts).await;
    }
}

/// Envoie un ping à chaque adresse, 128 à la fois.
async fn ping_sweep(hosts: Vec<Ipv4Addr>) {
    let mut failures = Vec::new();

    for chunk in hosts.chunks(128) {
        let mut tasks = tokio::task::JoinSet::new();
        for &host in chunk {
            let ip = host.to_string();
            tasks.spawn(async move {
                tokio::process::Command::new("/sbin/ping")
                    .args(["-c", "1", "-t", "1", ip.as_str()])
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status()
                    .await
            });
        }
        while let Some(result) = tasks.join_next().await {
            match result {
                Ok(Ok(_)) => {}
                Ok(Err(error)) => failures.push(error.to_string()),
                Err(error) => failures.push(error.to_string()),
            }
        }
    }
    if let Some(first) = failures.first() {
        eprintln!(
            "[Réseau] {} ping(s) n'ont pas pu être lancés (ex. : {first})",
            failures.len()
        );
    }
    sleep(Duration::from_millis(500)).await;
}

/// Envoie un petit paquet UDP à chaque adresse pour forcer l'ARP.
async fn udp_sweep(hosts: Vec<Ipv4Addr>) {
    if let Ok(socket) = UdpSocket::bind("0.0.0.0:0").await {
        for host in hosts {
            let _ = socket.send_to(&[0u8], SocketAddrV4::new(host, 9)).await;
        }
    }
    sleep(Duration::from_millis(1500)).await;
}

/// Balaye le réseau local puis lit les entrées ARP de la plateforme.
///
/// Entrées : aucune.
/// Sortie : (appareils détectés hors cette machine, interfaces de cette machine),
/// ou erreur de lecture.
async fn read_network_devices(
) -> Result<(Vec<DeviceDetails>, Vec<DeviceDetails>), Box<dyn Error + Send + Sync>> {
    let mut networks = lan_ipv4_networks();
    if networks.is_empty() {
        let local = default_route_ipv4()
            .await
            .ok_or("Adresse IP locale introuvable")?;
        networks.push((String::new(), local, Ipv4Addr::new(255, 255, 255, 0)));
    }
    let local_ips: HashSet<String> = networks.iter().map(|(_, ip, _)| ip.to_string()).collect();
    let hosts = networks
        .iter()
        .flat_map(|(_, ip, netmask)| subnet_hosts(*ip, *netmask))
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    sweep_hosts(hosts).await;

    let arp_table: String = if cfg!(target_os = "windows") {
        let output = tokio::process::Command::new("arp")
            .arg("-a")
            .output()
            .await?;

        if !output.status.success() {
            return Err(format!("arp -a a échoué avec le statut {}", output.status).into());
        }

        // La console Windows n'utilise pas forcément UTF-8 ; seules les IP/MAC (ASCII) importent.
        String::from_utf8_lossy(&output.stdout).into_owned()
    } else if cfg!(target_os = "linux") {
        std::fs::read_to_string("/proc/net/arp")?
    } else if cfg!(target_os = "macos") {
        // macOS conserve jusqu'à 20 min les entrées expirées : `-x` indique si l'appareil
        // a réellement répondu, ce qui permet d'écarter ceux qui sont partis.
        match run_macos_arp("-anx").await {
            Ok(table) if table.contains("Expire(I)") => keep_confirmed_macos_entries(&table),
            Ok(_) | Err(_) => run_macos_arp("-an").await?,
        }
    } else {
        return Err("La lecture ARP n'est pas prise en charge sur cet OS.".into());
    };

    if arp_table.trim().is_empty() {
        eprintln!("[Réseau] La table ARP lue est vide.");
    }

    let mut devices = parse_arp_table(&arp_table);
    // La table ARP de macOS contient aussi cette machine (entrée permanente) avec sa vraie MAC.
    let arp_local_macs: HashMap<String, String> = devices
        .iter()
        .filter(|device| local_ips.contains(&device.ip))
        .map(|device| (device.ip.clone(), device.mac.clone()))
        .collect();
    devices.retain(|device| !local_ips.contains(&device.ip));
    Ok((devices, local_machine_devices(&networks, &arp_local_macs)))
}

/// Adresse renvoyée par macOS à la place de la vraie MAC d'une interface.
const HIDDEN_MAC: &str = "02:00:00:00:00:00";

/// Décrit cette machine : une entrée par interface réseau locale balayée.
///
/// Entrées : `networks`, interfaces retenues (nom, adresse, masque) ; `arp_macs`, MAC de
/// cette machine trouvées dans la table ARP (IP -> MAC), prioritaires.
/// Sortie : appareils marqués `cette_machine`, avec MAC de l'interface et nom d'hôte du système.
fn local_machine_devices(
    networks: &[(String, Ipv4Addr, Ipv4Addr)],
    arp_macs: &HashMap<String, String>,
) -> Vec<DeviceDetails> {
    let hostname = dns_lookup::get_hostname().ok().map(|name| {
        let name = name.trim_end_matches('.');
        name.strip_suffix(".local").unwrap_or(name).to_owned()
    });
    networks
        .iter()
        .map(|(interface, ip, _)| {
            let mac = arp_macs
                .get(&ip.to_string())
                .cloned()
                .or_else(|| {
                    mac_address::mac_address_by_name(interface)
                        .ok()
                        .flatten()
                        .or_else(|| mac_address::get_mac_address().ok().flatten())
                        .and_then(|mac| normalize_mac(&mac.to_string()))
                })
                // macOS masque la vraie adresse aux programmes non autorisés.
                .filter(|mac| mac != HIDDEN_MAC)
                .unwrap_or_default();
            DeviceDetails {
                ip: ip.to_string(),
                mac,
                hostname: hostname.clone(),
                cette_machine: true,
                ..DeviceDetails::default()
            }
        })
        .collect()
}

/// Exécute `/usr/sbin/arp` avec les options données (macOS) et renvoie sa sortie texte.
async fn run_macos_arp(options: &'static str) -> Result<String, Box<dyn Error + Send + Sync>> {
    // Lancé via `/bin/sh` et un thread bloquant (comme un terminal le ferait).
    let output = tokio::task::spawn_blocking(move || {
        std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(format!("/usr/sbin/arp {options}"))
            .stdin(std::process::Stdio::null())
            .output()
    })
    .await??;

    if !output.status.success() {
        return Err(format!(
            "arp {options} a échoué avec le statut {} : {}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    if output.stdout.is_empty() {
        eprintln!(
            "[Réseau] arp {options} a renvoyé 0 octet (statut {}, stderr : {})",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(String::from_utf8(output.stdout)?)
}

/// Conserve les lignes de `arp -anx` (macOS) dont l'échéance de réception `Expire(I)`
/// n'est pas `expired` : l'appareil a répondu récemment (ARP ou ping).
///
/// Colonnes : Neighbor, Linklayer Address, Expire(O), Expire(I), Netif, ...
/// Les entrées statiques (`(none)`) sont conservées.
fn keep_confirmed_macos_entries(table: &str) -> String {
    table
        .lines()
        .filter(|line| line.split_whitespace().nth(3) != Some("expired"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Analyse les lignes d'une table ARP et conserve les paires IP/MAC valides.
///
/// Exclut les entrées incomplètes, le broadcast, le multicast, le lien-local (169.254.x.x)
/// et normalise les MAC en minuscules sur deux chiffres par octet.
fn parse_arp_table(contents: &str) -> Vec<DeviceDetails> {
    let mut devices = Vec::new();

    for line in contents.lines() {
        let fields: Vec<_> = line.split_whitespace().collect();

        // macOS entoure les adresses IP de parenthèses :
        // ? (192.168.1.10) at aa:bb:cc:dd:ee:ff on en0
        let ip = fields.iter().find_map(|field| {
            field
                .trim_matches(|c| c == '(' || c == ')')
                .parse::<IpAddr>()
                .ok()
        });

        let mac = fields.iter().find_map(|field| normalize_mac(field));

        if let (Some(ip), Some(mac)) = (ip, mac) {
            let link_local = matches!(ip, IpAddr::V4(v4) if v4.is_link_local());
            let ignored_mac = mac == "ff:ff:ff:ff:ff:ff"
                || mac == "00:00:00:00:00:00"
                || mac.starts_with("01:00:5e")
                || mac.starts_with("33:33");
            if !ip.is_unspecified() && !ip.is_multicast() && !link_local && !ignored_mac {
                devices.push(DeviceDetails {
                    ip: ip.to_string(),
                    mac,
                    ..DeviceDetails::default()
                });
            }
        }
    }

    devices
}

/// Normalise une adresse MAC (`:` ou `-`, octets de 1 ou 2 chiffres) en `aa:bb:cc:dd:ee:ff`.
///
/// Sortie : `None` si le format est invalide.
fn normalize_mac(value: &str) -> Option<String> {
    let separator = if value.contains(':') { ':' } else { '-' };
    let parts: Vec<&str> = value.split(separator).collect();
    if parts.len() != 6 {
        return None;
    }
    let mut out = Vec::with_capacity(6);
    for part in parts {
        if part.is_empty() || part.len() > 2 || !part.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return None;
        }
        out.push(format!("{:0>2}", part.to_ascii_lowercase()));
    }
    Some(out.join(":"))
}

/// Active ou désactive à chaud les surveillances ; les tâches concernées sont réveillées
/// immédiatement par le canal de configuration. Le choix est enregistré dans `path`
/// (`config.toml`) et conservé au redémarrage ; un échec d'enregistrement ne l'annule pas.
fn set_monitoring(
    state: &EngineState,
    disque: bool,
    reseau: bool,
    path: &Path,
) -> MessageEngineToClient {
    state.config.send_if_modified(|config| {
        let changed = config.activer_surveillance_disque != disque
            || config.activer_surveillance_reseau != reseau;
        config.activer_surveillance_disque = disque;
        config.activer_surveillance_reseau = reseau;
        changed
    });
    let label = |enabled: bool| if enabled { "activée" } else { "désactivée" };
    let message = format!(
        "Surveillance disque {}, surveillance réseau {}.",
        label(disque),
        label(reseau)
    );
    println!("[Configuration] {message}");
    if let Err(error) = save_config_flags(
        path,
        &[
            ("activer_surveillance_disque", disque),
            ("activer_surveillance_reseau", reseau),
        ],
    ) {
        let message = format!(
            "{message} Appliqué, mais enregistrement dans {} impossible : {error}",
            path.display()
        );
        eprintln!("[Configuration] {message}");
        return MessageEngineToClient::ActionResult {
            success: false,
            message,
        };
    }
    MessageEngineToClient::ActionResult {
        success: true,
        message: format!("{message} Enregistré."),
    }
}

/// Choisit à chaud les événements notifiés sur Telegram et les enregistre dans `path`
/// (`config.toml`). Les tâches de surveillance ne sont pas réveillées : elles relisent la
/// configuration à leur prochain cycle. Un échec d'enregistrement n'annule pas le choix.
fn set_telegram_alerts(
    state: &EngineState,
    alerts: TelegramAlerts,
    path: &Path,
) -> MessageEngineToClient {
    state.config.send_if_modified(|config| {
        config.set_telegram_alerts(alerts);
        false
    });
    let label = |enabled: bool| if enabled { "oui" } else { "non" };
    let message = format!(
        "Alertes Telegram : seuil disque {}, nouvel appareil {}, connexion/déconnexion {}, démarrage/arrêt {}.",
        label(alerts.seuil_disque),
        label(alerts.nouvel_appareil),
        label(alerts.connexion_deconnexion),
        label(alerts.demarrage_arret)
    );
    println!("[Configuration] {message}");
    if let Err(error) = save_config_flags(
        path,
        &[
            ("alerte_seuil_disque_telegram", alerts.seuil_disque),
            ("alerte_nouvel_appareil_telegram", alerts.nouvel_appareil),
            (
                "alerte_connexion_deconnexion_telegram",
                alerts.connexion_deconnexion,
            ),
            ("alerte_demarrage_arret_telegram", alerts.demarrage_arret),
        ],
    ) {
        let message = format!(
            "{message} Appliqué, mais enregistrement dans {} impossible : {error}",
            path.display()
        );
        eprintln!("[Configuration] {message}");
        return MessageEngineToClient::ActionResult {
            success: false,
            message,
        };
    }
    MessageEngineToClient::ActionResult {
        success: true,
        message: format!("{message} Enregistré."),
    }
}

/// Écrit des réglages booléens (surveillances, alertes Telegram) dans le fichier de
/// configuration, en conservant les autres réglages, les commentaires et la mise en forme
/// (écriture puis renommage).
fn save_config_flags(
    path: &Path,
    flags: &[(&str, bool)],
) -> Result<(), Box<dyn Error + Send + Sync>> {
    let contents = match std::fs::read_to_string(path) {
        Ok(contents) => contents,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error.into()),
    };
    let mut document: toml_edit::DocumentMut = contents.parse()?;
    for &(key, enabled) in flags {
        match document.get_mut(key).and_then(|item| item.as_value_mut()) {
            // Remplace la valeur en gardant le commentaire éventuel en fin de ligne.
            Some(value) => {
                let decor = value.decor().clone();
                *value = toml_edit::Value::from(enabled);
                *value.decor_mut() = decor;
            }
            None => document[key] = toml_edit::value(enabled),
        }
    }
    let mut temporary = path.as_os_str().to_owned();
    temporary.push(".tmp");
    std::fs::write(&temporary, document.to_string())?;
    std::fs::rename(&temporary, path)?;
    Ok(())
}

/// Nom lisible de la machine d'une IHM, pour les messages Telegram.
fn ui_location(ip: IpAddr) -> String {
    if ip.is_loopback() {
        let host = dns_lookup::get_hostname().unwrap_or_else(|_| "machine du moteur".to_owned());
        format!("{host} (même machine que le moteur)")
    } else {
        ip.to_string()
    }
}

/// Signale sur Telegram un événement d'IHM, si l'alerte « Démarrage / arrêt » est cochée.
fn notify_ui_event(state: &EngineState, text: String) {
    let config = state.config.borrow().clone();
    if config.alerte_demarrage_arret_telegram && telegram::is_configured(&config) {
        queue_telegram(state, text.clone());
    }
    println!("[{}] [IHM] {text}", chrono::Local::now().format("%H:%M:%S"));
}

/// Enregistre une demande d'état d'une IHM ; sa première demande signale sa connexion.
fn register_ui_poll(state: &EngineState, ip: IpAddr) {
    let is_new = state
        .ui_clients
        .lock()
        .map(|mut clients| clients.insert(ip, tokio::time::Instant::now()).is_none())
        .unwrap_or(false);
    if is_new {
        notify_ui_event(
            state,
            format!("NetDiskMonitor : IHM connectée depuis {}.", ui_location(ip)),
        );
    }
}

/// Signale la fermeture annoncée d'une IHM.
fn ui_closing(state: &EngineState, ip: IpAddr) {
    let was_known = state
        .ui_clients
        .lock()
        .map(|mut clients| clients.remove(&ip).is_some())
        .unwrap_or(false);
    if was_known {
        notify_ui_event(
            state,
            format!("NetDiskMonitor : IHM fermée sur {}.", ui_location(ip)),
        );
    }
}

/// Détecte les IHM qui ne demandent plus l'état du moteur (fermeture brutale, réseau coupé…)
/// au-delà de trois intervalles d'actualisation plus une marge, et signale leur déconnexion.
async fn watch_ui_clients(state: std::sync::Arc<EngineState>) {
    let mut ticker = tokio::time::interval(UI_WATCH_INTERVAL);
    loop {
        ticker.tick().await;
        let refresh = state.config.borrow().intervalle_actualisation_ihm_secondes;
        let limit = Duration::from_secs(refresh.saturating_mul(3)) + UI_ABSENCE_MARGIN;
        let gone: Vec<IpAddr> = match state.ui_clients.lock() {
            Ok(mut clients) => {
                let gone: Vec<IpAddr> = clients
                    .iter()
                    .filter(|(_, last)| last.elapsed() > limit)
                    .map(|(ip, _)| *ip)
                    .collect();
                for ip in &gone {
                    clients.remove(ip);
                }
                gone
            }
            Err(_) => Vec::new(),
        };
        for ip in gone {
            notify_ui_event(
                &state,
                format!(
                    "NetDiskMonitor : IHM déconnectée (sans nouvelles depuis {} s) : {}.",
                    limit.as_secs(),
                    ui_location(ip)
                ),
            );
        }
    }
}

/// Envoie directement (hors file) un message Telegram de test, pour vérifier les
/// identifiants et l'accès réseau du moteur ; l'erreur éventuelle est renvoyée au client.
async fn send_test_telegram(state: &EngineState) -> MessageEngineToClient {
    let config = state.config.borrow().clone();
    if !telegram::is_configured(&config) {
        return MessageEngineToClient::ActionResult {
            success: false,
            message:
                "Telegram n'est pas configuré sur le moteur (jeton et identifiant du chat vides)."
                    .into(),
        };
    }
    let host = dns_lookup::get_hostname().unwrap_or_else(|_| "machine inconnue".to_owned());
    let text = format!("NetDiskMonitor : message de test envoyé par le moteur sur {host}.");
    match telegram::send_message(&state.http_client, &config, text).await {
        Ok(()) => {
            println!("[Telegram] Message de test envoyé.");
            MessageEngineToClient::ActionResult {
                success: true,
                message: "Message Telegram de test envoyé par le moteur.".into(),
            }
        }
        Err(error) => {
            eprintln!("[Telegram] Échec du message de test : {error}");
            MessageEngineToClient::ActionResult {
                success: false,
                message: format!("Échec du message Telegram de test : {error}"),
            }
        }
    }
}

/// Lit une requête JSON du client, l'exécute et renvoie une réponse JSON sur la connexion.
///
/// Entrées : `stream`, connexion TCP du client ; `state`, état partagé du moteur.
/// Sortie : `Ok(())` après l'envoi de la réponse, ou une erreur d'entrée/sortie ou de sérialisation.
async fn handle_client(
    stream: TcpStream,
    state: std::sync::Arc<EngineState>,
) -> Result<(), Box<dyn Error + Send + Sync>> {
    let peer = stream.peer_addr().ok().map(|address| address.ip());
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half).take(MAX_REQUEST_BYTES);
    let mut line = String::new();
    tokio::time::timeout(CLIENT_REQUEST_TIMEOUT, reader.read_line(&mut line))
        .await
        .map_err(|_| "Délai d'attente de la requête client dépassé")??;

    let response = match serde_json::from_str::<MessageClientToEngine>(&line) {
        Ok(MessageClientToEngine::GetStatus) => {
            if let Some(ip) = peer {
                register_ui_poll(&state, ip);
            }
            let snapshot = state.snapshot.read().await;
            let aliases = state.aliases.read().await;
            let mut devices = snapshot.devices.clone();
            apply_aliases(devices.iter_mut(), &aliases);
            let mut events = snapshot.events.clone();
            apply_aliases(events.iter_mut().map(|event| &mut event.device), &aliases);
            let (threshold, disk_enabled, network_enabled, alerts, telegram_ready) = {
                let config = state.config.borrow();
                (
                    config.seuil_alerte_disque_pourcentage,
                    config.activer_surveillance_disque,
                    config.activer_surveillance_reseau,
                    config.telegram_alerts(),
                    telegram::is_configured(&config),
                )
            };
            MessageEngineToClient::StatusSnapshot {
                disk_info: snapshot.disks.clone(),
                connected_devices: devices,
                network_events: events,
                avertissement_reseau: snapshot.network_warning.clone(),
                ressources_moteur: snapshot.usage,
                seuil_alerte_disque_pourcentage: threshold,
                surveillance_disque_active: disk_enabled,
                surveillance_reseau_active: network_enabled,
                alertes_telegram: alerts,
                telegram_configure: telegram_ready,
            }
        }
        Ok(MessageClientToEngine::ScanLargeFiles { disques }) => {
            let config = state.config.borrow().clone();
            let minimum_size_bytes = config.taille_min_fichier_volumineux_mio * 1024 * 1024;
            let maximum_files = config.nombre_max_fichiers_volumineux;
            match tokio::task::spawn_blocking(move || {
                scan_large_files(minimum_size_bytes, maximum_files, &disques)
            })
            .await
            {
                Ok(Ok(files)) => {
                    state.snapshot.write().await.large_files = files.clone();
                    MessageEngineToClient::LargeFilesSnapshot { files }
                }
                Ok(Err(error)) => MessageEngineToClient::ActionResult {
                    success: false,
                    message: format!("Échec de l'analyse des disques : {error}"),
                },
                Err(error) => MessageEngineToClient::ActionResult {
                    success: false,
                    message: format!("La tâche d'analyse a échoué : {error}"),
                },
            }
        }
        Ok(MessageClientToEngine::ScanDirectories { repertoires }) => {
            let maximum_files = state.config.borrow().nombre_max_fichiers_volumineux;
            match tokio::task::spawn_blocking(move || scan_directories(maximum_files, &repertoires))
                .await
            {
                Ok(Ok(files)) => {
                    state.snapshot.write().await.large_files = files.clone();
                    MessageEngineToClient::LargeFilesSnapshot { files }
                }
                Ok(Err(error)) => MessageEngineToClient::ActionResult {
                    success: false,
                    message: format!("Échec de l'analyse des répertoires : {error}"),
                },
                Err(error) => MessageEngineToClient::ActionResult {
                    success: false,
                    message: format!("La tâche d'analyse a échoué : {error}"),
                },
            }
        }
        Ok(MessageClientToEngine::ListDirectory { path }) => {
            let requested = path.clone();
            tokio::task::spawn_blocking(move || list_directory(&requested))
                .await
                .unwrap_or_else(|error| MessageEngineToClient::DirectoryListing {
                    path,
                    parent: None,
                    directories: Vec::new(),
                    tronque: false,
                    erreur: Some(format!("La lecture du répertoire a échoué : {error}")),
                })
        }
        Ok(MessageClientToEngine::UpdateConfig(config)) => match validate_config(&config) {
            Ok(()) => {
                state.config.send_replace(config);
                MessageEngineToClient::ActionResult {
                    success: true,
                    message: "Configuration mise à jour.".into(),
                }
            }
            Err(error) => MessageEngineToClient::ActionResult {
                success: false,
                message: format!("Configuration invalide : {error}"),
            },
        },
        Ok(MessageClientToEngine::SetMonitoring { disque, reseau }) => {
            set_monitoring(&state, disque, reseau, Path::new(CONFIG_PATH))
        }
        Ok(MessageClientToEngine::SetTelegramAlerts(alerts)) => {
            set_telegram_alerts(&state, alerts, Path::new(CONFIG_PATH))
        }
        Ok(MessageClientToEngine::TestTelegram) => send_test_telegram(&state).await,
        Ok(MessageClientToEngine::UiClosing) => {
            if let Some(ip) = peer {
                ui_closing(&state, ip);
            }
            MessageEngineToClient::ActionResult {
                success: true,
                message: "Fermeture de l'IHM prise en compte.".into(),
            }
        }
        Ok(MessageClientToEngine::SetDeviceAlias { mac, alias }) => {
            set_device_alias(&state, &mac, &alias, true).await
        }
        Ok(MessageClientToEngine::DeleteFiles { paths }) => {
            delete_selected_files(&state, paths).await
        }
        Err(error) => MessageEngineToClient::ActionResult {
            success: false,
            message: format!("Requête JSON invalide : {error}"),
        },
    };

    let mut encoded = serde_json::to_vec(&response)?;
    encoded.push(b'\n');
    write_half.write_all(&encoded).await?;
    Ok(())
}

//////.  DEBUT DES FONCTIONS DE TEST

#[cfg(test)]
mod tests {
    use super::{
        archive_previous_day_log, build_ptr_query, clean_alias, delete_selected_files,
        is_virtual_interface, keep_confirmed_macos_entries, normalize_mac, parse_arp_table,
        parse_ptr_response, purge_old_logs, set_device_alias, set_monitoring, set_telegram_alerts,
        subnet_hosts, validate_config, EngineState, Snapshot, TelegramAlerts,
    };
    use super::{
        flush_telegram, queue_telegram, telegram_retry_delay, telegram_sender, tokio_mpsc,
    };
    use common::{Config, LargeFileDetails, MessageEngineToClient};
    use std::time::Duration;
    use std::{sync::Arc, time::SystemTime};
    use tokio::sync::{watch, RwLock};

    #[test]
    /// Vérifie que le fichier de paramètres ne doit préciser que les intervalles de scrutation.
    ///
    /// Entrées : aucune.
    /// Sortie : aucune ; le test échoue si les intervalles ou valeurs par défaut sont incorrects.
    fn config_file_contains_all_settings_and_validates() {
        let config: Config =
            toml::from_str(include_str!("../../config.example.toml")).expect("parse config file");

        assert_eq!(config.intervalle_scrutation_disque_secondes, 60);
        assert_eq!(config.intervalle_scrutation_reseau_secondes, 30);
        assert_eq!(config.seuil_alerte_disque_pourcentage, 85.0);
        assert_eq!(config.taille_min_fichier_volumineux_mio, 100);
        assert_eq!(config.nombre_max_fichiers_volumineux, 100);
        assert_eq!(config.intervalle_actualisation_ihm_secondes, 3);
        assert!(config.activer_surveillance_disque);
        assert!(config.activer_surveillance_reseau);
        assert!(config.validate().is_ok());
    }

    #[test]
    fn generated_default_config_contains_all_settings() {
        let serialized = toml::to_string_pretty(&Config::default()).expect("serialize defaults");
        let config: Config = toml::from_str(&serialized).expect("parse generated defaults");

        assert!(config.validate().is_ok());
        assert_eq!(config.seuil_alerte_disque_pourcentage, 85.0);
        assert_eq!(config.nombre_max_fichiers_volumineux, 100);
        assert_eq!(config.adresse_ecoute_moteur, "127.0.0.1:7878");
    }

    #[test]
    /// Vérifie qu'une configuration avec un intervalle nul est rejetée.
    ///
    /// Entrées : aucune.
    /// Sortie : aucune ; le test échoue si la configuration invalide est acceptée.
    fn rejects_zero_polling_interval() {
        let config = Config {
            intervalle_scrutation_disque_secondes: 0,
            ..Config::default()
        };
        assert!(validate_config(&config).is_err());
    }

    #[test]
    /// Vérifie qu'un seuil hors de la plage de pourcentage est rejeté.
    fn rejects_invalid_disk_threshold() {
        let config = Config {
            seuil_alerte_disque_pourcentage: 101.0,
            ..Config::default()
        };
        assert!(validate_config(&config).is_err());
    }

    #[test]
    /// Vérifie l'archivage du journal de la veille et la purge des archives trop anciennes.
    fn rotates_and_purges_event_logs() {
        let unique = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .expect("system clock")
            .as_nanos();
        let directory = std::env::temp_dir().join(format!(
            "net-disk-monitor-logs-test-{}-{unique}",
            std::process::id()
        ));
        std::fs::create_dir(&directory).expect("create test directory");
        let today = chrono::Local::now().date_naive();

        // Journal du jour : laissé en place.
        let current = directory.join("network_events.log");
        std::fs::write(&current, "aujourd'hui\n").expect("write current log");
        archive_previous_day_log(&directory, today);
        assert!(current.exists());

        // Journal écrit la veille : archivé sous la date de la veille.
        let yesterday_time = SystemTime::now() - std::time::Duration::from_secs(86_400);
        std::fs::File::options()
            .write(true)
            .open(&current)
            .and_then(|file| file.set_modified(yesterday_time))
            .expect("set modification time");
        archive_previous_day_log(&directory, today);
        let archive = directory.join(format!(
            "network_events_{}.log",
            chrono::DateTime::<chrono::Local>::from(yesterday_time)
                .date_naive()
                .format("%Y-%m-%d")
        ));
        assert!(!current.exists());
        assert_eq!(
            std::fs::read_to_string(&archive).expect("read archive"),
            "aujourd'hui\n"
        );

        // Purge : 10 jours de conservation.
        let dated = |days: u64| {
            directory.join(format!(
                "network_events_{}.log",
                (today - chrono::Days::new(days)).format("%Y-%m-%d")
            ))
        };
        for days in [10, 11, 30] {
            std::fs::write(dated(days), "").expect("write archive");
        }
        let unrelated = directory.join("autre_fichier.log");
        std::fs::write(&unrelated, "").expect("write unrelated");
        purge_old_logs(&directory, today, 10);
        assert!(dated(10).exists());
        assert!(!dated(11).exists());
        assert!(!dated(30).exists());
        assert!(unrelated.exists());

        std::fs::remove_dir_all(&directory).expect("remove test directory");
    }

    #[tokio::test]
    /// Vérifie que le moteur supprime les candidats sélectionnés, mais refuse les autres chemins.
    async fn deletes_only_files_from_the_latest_scan() {
        let unique = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .expect("system clock")
            .as_nanos();
        let directory = std::env::temp_dir().join(format!(
            "net-disk-monitor-delete-test-{}-{unique}",
            std::process::id()
        ));
        std::fs::create_dir(&directory).expect("create test directory");
        let candidate_path = directory.join("candidate.bin");
        let other_path = directory.join("other.bin");
        std::fs::write(&candidate_path, b"candidate").expect("create candidate");
        std::fs::write(&other_path, b"other").expect("create other file");

        let (config, _) = watch::channel(Config::default());
        let state = Arc::new(EngineState {
            snapshot: RwLock::new(Snapshot {
                large_files: vec![LargeFileDetails {
                    path: candidate_path.to_string_lossy().into_owned(),
                    size_bytes: 100,
                }],
                ..Snapshot::default()
            }),
            config,
            http_client: reqwest::Client::new(),
            aliases: RwLock::new(Default::default()),
            telegram: tokio_mpsc::unbounded_channel().0,
            ui_clients: Default::default(),
        });
        let response = delete_selected_files(
            &state,
            vec![
                candidate_path.to_string_lossy().into_owned(),
                other_path.to_string_lossy().into_owned(),
            ],
        )
        .await;

        assert!(matches!(
            response,
            MessageEngineToClient::FilesDeleted { success: false, .. }
        ));
        assert!(!candidate_path.exists());
        assert!(other_path.exists());
        std::fs::remove_dir_all(&directory).expect("remove test directory");
    }

    /// Chemin unique d'un fichier de configuration de test, dans le dossier temporaire.
    /// Un compteur s'ajoute à l'heure : deux tests lancés en parallèle peuvent lire la même
    /// heure (résolution d'une microseconde sous macOS).
    fn temporary_config_path() -> std::path::PathBuf {
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let count = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let unique = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .expect("system clock")
            .as_nanos();
        std::env::temp_dir().join(format!(
            "net-disk-monitor-config-test-{}-{unique}-{count}.toml",
            std::process::id()
        ))
    }

    #[test]
    /// Vérifie que l'activation à chaud modifie la configuration, notifie les tâches et
    /// enregistre le choix dans le fichier de configuration sans perdre ses commentaires.
    fn toggles_and_saves_monitoring_at_runtime() {
        let (config, mut receiver) = watch::channel(Config::default());
        let state = EngineState {
            snapshot: RwLock::new(Snapshot::default()),
            config,
            http_client: reqwest::Client::new(),
            aliases: RwLock::new(Default::default()),
            telegram: tokio_mpsc::unbounded_channel().0,
            ui_clients: Default::default(),
        };
        receiver.mark_unchanged();
        let path = temporary_config_path();
        std::fs::write(
            &path,
            "# Commentaire conserve\nactiver_surveillance_disque = true # fin de ligne\n\
             jeton_bot_telegram = \"secret\"\n",
        )
        .expect("write test config");

        let response = set_monitoring(&state, false, true, &path);

        assert!(matches!(
            response,
            MessageEngineToClient::ActionResult { success: true, .. }
        ));
        assert!(receiver.has_changed().expect("channel open"));
        let current = receiver.borrow_and_update().clone();
        assert!(!current.activer_surveillance_disque);
        assert!(current.activer_surveillance_reseau);

        set_monitoring(&state, false, true, &path);
        assert!(!receiver.has_changed().expect("channel open"));

        let saved = std::fs::read_to_string(&path).expect("read saved config");
        std::fs::remove_file(&path).expect("remove test config");
        assert!(saved.contains("# Commentaire conserve"));
        assert!(saved.contains("activer_surveillance_disque = false # fin de ligne"));
        assert!(saved.contains("jeton_bot_telegram = \"secret\""));
        let reloaded: Config = toml::from_str(&saved).expect("parse saved config");
        assert!(!reloaded.activer_surveillance_disque);
        assert!(reloaded.activer_surveillance_reseau);
    }

    #[test]
    /// Vérifie que le choix des alertes Telegram est appliqué sans réveiller les surveillances
    /// et enregistré dans le fichier de configuration sans perdre ses commentaires.
    fn sets_and_saves_telegram_alerts() {
        let (config, mut receiver) = watch::channel(Config::default());
        let state = EngineState {
            snapshot: RwLock::new(Snapshot::default()),
            config,
            http_client: reqwest::Client::new(),
            aliases: RwLock::new(Default::default()),
            telegram: tokio_mpsc::unbounded_channel().0,
            ui_clients: Default::default(),
        };
        receiver.mark_unchanged();
        let alerts = TelegramAlerts {
            seuil_disque: false,
            nouvel_appareil: true,
            connexion_deconnexion: false,
            demarrage_arret: true,
        };

        let path = temporary_config_path();
        std::fs::write(
            &path,
            "# Commentaire conserve\njeton_bot_telegram = \"secret\"\n\
             # Nouvel appareil\nalerte_nouvel_appareil_telegram = false # fin de ligne\n\
             alerte_connexion_deconnexion_telegram = true\n",
        )
        .expect("write test config");

        let response = set_telegram_alerts(&state, alerts, &path);

        assert!(matches!(
            response,
            MessageEngineToClient::ActionResult { success: true, .. }
        ));
        assert!(!receiver.has_changed().expect("channel open"));
        assert_eq!(receiver.borrow().telegram_alerts(), alerts);
        assert!(!receiver.borrow().alerte_seuil_disque_telegram);

        let saved = std::fs::read_to_string(&path).expect("read saved config");
        std::fs::remove_file(&path).expect("remove test config");
        assert!(saved.contains("# Commentaire conserve"));
        assert!(saved.contains("jeton_bot_telegram = \"secret\""));
        assert!(saved.contains("alerte_nouvel_appareil_telegram = true # fin de ligne"));
        let reloaded: Config = toml::from_str(&saved).expect("parse saved config");
        assert_eq!(reloaded.telegram_alerts(), alerts);
    }

    #[test]
    /// Vérifie la progression des délais entre deux essais d'envoi Telegram.
    fn telegram_retry_delays_grow_then_cap() {
        let delays: Vec<u64> = (1..=9)
            .map(|attempt| telegram_retry_delay(attempt).as_secs())
            .collect();
        assert_eq!(delays, [5, 10, 20, 40, 80, 160, 300, 300, 300]);
    }

    #[tokio::test]
    /// Vérifie que la file Telegram traite les messages puis répond à la demande de vidage
    /// (sans identifiants, les messages sont abandonnés sans tentative réseau).
    async fn telegram_queue_processes_messages_then_flushes() {
        let (config, _receiver) = watch::channel(Config::default());
        let (telegram, queue) = tokio::sync::mpsc::unbounded_channel();
        let state = Arc::new(EngineState {
            snapshot: RwLock::new(Snapshot::default()),
            config,
            http_client: reqwest::Client::new(),
            aliases: RwLock::new(Default::default()),
            telegram,
            ui_clients: Default::default(),
        });
        let sender = tokio::spawn(telegram_sender(state.clone(), queue));

        queue_telegram(&state, "premier".into());
        queue_telegram(&state, "second".into());
        let started = std::time::Instant::now();
        flush_telegram(&state, Duration::from_secs(10)).await;

        assert!(started.elapsed() < Duration::from_secs(10));
        assert!(!sender.is_finished());
        sender.abort();
    }

    #[test]
    /// Vérifie que les formats ARP courants sous Linux et Windows sont reconnus.
    ///
    /// Entrées : aucune.
    /// Sortie : aucune ; le test échoue si les appareils analysés ne correspondent pas aux attentes.
    fn parses_linux_and_windows_arp_entries() {
        let contents = "\
IP address       HW type     Flags       HW address            Mask     Device
192.168.1.10     0x1         0x2         AA:BB:CC:DD:EE:FF     *        wlan0
  192.168.1.11          aa-bb-cc-dd-ee-00     dynamic
";

        let devices = parse_arp_table(contents);
        assert_eq!(devices.len(), 2);
        assert_eq!(devices[0].ip, "192.168.1.10");
        assert_eq!(devices[0].mac, "aa:bb:cc:dd:ee:ff");
        assert_eq!(devices[1].ip, "192.168.1.11");
    }

    #[test]
    fn parses_macos_arp_entries() {
        let arp = "
    ? (192.168.1.10) at aa:bb:cc:dd:ee:ff on en0 ifscope [ethernet]
    ? (192.168.1.20) at 11:22:33:44:55:66 on en0 ifscope [ethernet]
    ";

        let devices = parse_arp_table(arp);

        assert_eq!(devices.len(), 2);

        assert!(devices
            .iter()
            .any(|device| { device.ip == "192.168.1.10" && device.mac == "aa:bb:cc:dd:ee:ff" }));

        assert!(devices
            .iter()
            .any(|device| { device.ip == "192.168.1.20" && device.mac == "11:22:33:44:55:66" }));
    }

    #[test]
    /// Vérifie que les entrées macOS expirées (appareil parti) sont écartées.
    fn ignores_expired_macos_arp_entries() {
        let arp = "\
Neighbor                Linklayer Address Expire(O) Expire(I)          Netif Refs Prbs RSSI
192.168.1.1             2c:cf:67:71:85:77 2m56s     2m56s          en0    1 none unknown
192.168.1.63            (incomplete)      58s       expired        en0    1    4 unknown
192.168.1.161           28:6b:35:b2:d2:70 1m52s     expired        en0    2    1 unknown
192.168.1.187           6:79:79:bb:d8:34  expired   expired        en0    1 none unknown
192.168.1.200           aa:bb:cc:dd:ee:ff (none)    (none)         en0
";
        let devices = parse_arp_table(&keep_confirmed_macos_entries(arp));
        let ips: Vec<_> = devices.iter().map(|device| device.ip.as_str()).collect();
        assert_eq!(ips, ["192.168.1.1", "192.168.1.200"]);
    }

    #[test]
    /// Vérifie le calcul des hôtes à balayer et l'exclusion des interfaces VPN/virtuelles.
    fn computes_sweep_targets() {
        use std::net::Ipv4Addr;
        let local = Ipv4Addr::new(192, 168, 1, 171);
        let hosts = subnet_hosts(local, Ipv4Addr::new(255, 255, 255, 0));
        assert_eq!(hosts.len(), 253);
        assert_eq!(hosts.first(), Some(&Ipv4Addr::new(192, 168, 1, 1)));
        assert_eq!(hosts.last(), Some(&Ipv4Addr::new(192, 168, 1, 254)));
        assert!(!hosts.contains(&local));

        // Un /16 est ramené au /24 de l'adresse locale.
        assert_eq!(
            subnet_hosts(Ipv4Addr::new(10, 0, 5, 9), Ipv4Addr::new(255, 255, 0, 0)).len(),
            253
        );
        // Un /25 n'est pas élargi.
        assert_eq!(
            subnet_hosts(
                Ipv4Addr::new(10, 0, 5, 9),
                Ipv4Addr::new(255, 255, 255, 128)
            )
            .len(),
            125
        );

        assert!(is_virtual_interface("utun4"));
        assert!(is_virtual_interface("docker0"));
        assert!(!is_virtual_interface("en0"));
        assert!(!is_virtual_interface("wlan0"));
    }

    #[test]
    /// Vérifie la construction d'une requête PTR et la lecture d'une réponse compressée.
    fn builds_and_parses_mdns_ptr_messages() {
        use std::net::Ipv4Addr;
        let query = build_ptr_query(Ipv4Addr::new(192, 168, 1, 1), 0x1234);
        let question = &query[12..];
        assert_eq!(&query[..2], &[0x12, 0x34]);
        assert_eq!(question[0] as usize, 1);
        assert!(query.ends_with(&[4, b'a', b'r', b'p', b'a', 0, 0, 12, 0, 1]));

        // Réponse : en-tête, question recopiée, réponse dont le nom pointe sur la question.
        let mut response = vec![0x12, 0x34, 0x84, 0x00, 0, 1, 0, 1, 0, 0, 0, 0];
        response.extend_from_slice(question);
        let target = b"\x08Myrtille\x05local\x00";
        response.extend_from_slice(&[0xC0, 12, 0, 12, 0, 1, 0, 0, 0, 10, 0]);
        response.push(target.len() as u8);
        response.extend_from_slice(target);

        assert_eq!(
            parse_ptr_response(&response, 0x1234).as_deref(),
            Some("Myrtille.local.")
        );
        assert_eq!(parse_ptr_response(&response, 0x9999), None);
        assert_eq!(parse_ptr_response(&response[..20], 0x1234), None);
    }

    #[tokio::test]
    /// Vérifie l'ajout, la validation et la suppression d'un nom personnalisé.
    async fn sets_and_removes_device_aliases() {
        let (config, _) = watch::channel(Config::default());
        let state = EngineState {
            snapshot: RwLock::new(Snapshot::default()),
            config,
            http_client: reqwest::Client::new(),
            aliases: RwLock::new(Default::default()),
            telegram: tokio_mpsc::unbounded_channel().0,
            ui_clients: Default::default(),
        };

        let response =
            set_device_alias(&state, "EC-71-DB-9D-67-DA", "  Caméra entrée ", false).await;
        assert!(matches!(
            response,
            MessageEngineToClient::ActionResult { success: true, .. }
        ));
        assert_eq!(
            state
                .aliases
                .read()
                .await
                .get("ec:71:db:9d:67:da")
                .map(String::as_str),
            Some("Caméra entrée")
        );

        let response = set_device_alias(&state, "pas-une-mac", "x", false).await;
        assert!(matches!(
            response,
            MessageEngineToClient::ActionResult { success: false, .. }
        ));
        assert!(clean_alias(&"x".repeat(65)).is_err());
        assert!(clean_alias("a\nb").is_err());

        set_device_alias(&state, "ec:71:db:9d:67:da", "", false).await;
        assert!(state.aliases.read().await.is_empty());
    }

    #[cfg(unix)]
    #[test]
    /// Vérifie qu'un fichier atteint par deux chemins (lien dur) n'est listé qu'une fois.
    fn lists_each_large_file_once() {
        let unique = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .expect("system clock")
            .as_nanos();
        let directory = std::env::temp_dir().join(format!(
            "net-disk-monitor-scan-test-{}-{unique}",
            std::process::id()
        ));
        std::fs::create_dir_all(directory.join("sub")).expect("create test directories");
        std::fs::write(directory.join("big.bin"), vec![0u8; 2048]).expect("create big file");
        std::fs::hard_link(directory.join("big.bin"), directory.join("sub/same.bin"))
            .expect("create hard link");
        std::fs::write(directory.join("small.bin"), b"x").expect("create small file");

        let mut scan = super::LargeFileScan::new(1024, 100, Default::default());
        assert!(scan.visit_directory(&directory));
        assert!(!scan.visit_directory(&directory.join("absent")));
        assert_eq!(scan.files.len(), 1);
        std::fs::remove_dir_all(&directory).expect("remove test directory");
    }

    #[test]
    /// Vérifie qu'un disque monté dans le disque analysé n'est pas parcouru.
    fn does_not_descend_into_other_mounted_disks() {
        let unique = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .expect("system clock")
            .as_nanos();
        let directory = std::env::temp_dir().join(format!(
            "net-disk-monitor-mount-test-{}-{unique}",
            std::process::id()
        ));
        std::fs::create_dir_all(directory.join("autre_disque")).expect("create directories");
        std::fs::write(directory.join("a.bin"), vec![0u8; 2048]).expect("create file");
        std::fs::write(directory.join("autre_disque/b.bin"), vec![0u8; 2048]).expect("create file");

        let mut scan = super::LargeFileScan::new(
            1024,
            100,
            [directory.join("autre_disque")].into_iter().collect(),
        );
        assert!(scan.visit_directory(&directory));
        let files = scan.into_files();
        assert_eq!(files.len(), 1);
        assert!(files[0].path.ends_with("a.bin"));
        std::fs::remove_dir_all(&directory).expect("remove test directory");
    }

    #[test]
    /// Vérifie que l'analyse par répertoire n'a pas de taille minimale, garde les plus gros
    /// fichiers dans la limite demandée et ignore un répertoire contenu dans un autre.
    fn scans_directories_without_minimum_size() {
        let unique = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .expect("system clock")
            .as_nanos();
        let directory = std::env::temp_dir().join(format!(
            "net-disk-monitor-dir-test-{}-{unique}",
            std::process::id()
        ));
        std::fs::create_dir_all(directory.join("sub")).expect("create test directories");
        std::fs::write(directory.join("tiny.bin"), b"x").expect("create file");
        std::fs::write(directory.join("medium.bin"), vec![0u8; 20]).expect("create file");
        std::fs::write(directory.join("sub/large.bin"), vec![0u8; 300]).expect("create file");
        let root = directory.to_string_lossy().into_owned();
        let sub = directory.join("sub").to_string_lossy().into_owned();

        let files = super::scan_directories(10, &[sub.clone(), root.clone()]).expect("scan");
        let sizes: Vec<u64> = files.iter().map(|file| file.size_bytes).collect();
        assert_eq!(sizes, [300, 20, 1]);

        let files = super::scan_directories(2, std::slice::from_ref(&root)).expect("scan");
        assert_eq!(files.len(), 2);
        assert!(files[0].path.ends_with("large.bin"));
        assert!(files[1].path.ends_with("medium.bin"));

        assert!(super::scan_directories(10, &[]).is_err());
        assert!(super::scan_directories(10, &["relatif".to_owned()]).is_err());
        let file = directory.join("tiny.bin").to_string_lossy().into_owned();
        assert!(super::scan_directories(10, &[file]).is_err());
        std::fs::remove_dir_all(&directory).expect("remove test directory");
    }

    #[test]
    /// Vérifie la liste des sous-répertoires : fichiers écartés, parent renseigné.
    fn lists_subdirectories() {
        let unique = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .expect("system clock")
            .as_nanos();
        let directory = std::env::temp_dir().join(format!(
            "net-disk-monitor-list-test-{}-{unique}",
            std::process::id()
        ));
        std::fs::create_dir_all(directory.join("b")).expect("create directory");
        std::fs::create_dir_all(directory.join("A")).expect("create directory");
        std::fs::write(directory.join("file.txt"), b"x").expect("create file");
        let path = directory.to_string_lossy().into_owned();

        match super::list_directory(&path) {
            MessageEngineToClient::DirectoryListing {
                path: listed,
                parent,
                directories,
                tronque,
                erreur,
            } => {
                assert_eq!(erreur, None);
                assert_eq!(listed, path);
                assert!(parent.is_some());
                assert!(!tronque);
                assert_eq!(directories.len(), 2);
                assert!(directories[0].ends_with("A"));
                assert!(directories[1].ends_with("b"));
            }
            _ => panic!("liste attendue"),
        }
        assert!(matches!(
            super::list_directory("relatif"),
            MessageEngineToClient::DirectoryListing {
                erreur: Some(_),
                ..
            }
        ));
        assert!(matches!(
            super::list_directory(&directory.join("absent").to_string_lossy()),
            MessageEngineToClient::DirectoryListing {
                erreur: Some(_),
                ..
            }
        ));
        assert!(matches!(
            super::list_directory(""),
            MessageEngineToClient::DirectoryListing { parent: None, .. }
        ));
        std::fs::remove_dir_all(&directory).expect("remove test directory");
    }

    #[test]
    /// Vérifie la sélection des disques : tous par défaut, refus d'un disque inconnu.
    fn selects_requested_disks_only() {
        use std::path::PathBuf;
        let mounts = vec![PathBuf::from("/"), PathBuf::from("/Volumes/USB")];

        assert_eq!(super::select_scan_roots(&mounts, &[]).unwrap(), mounts);
        assert_eq!(
            super::select_scan_roots(
                &mounts,
                &["/Volumes/USB".to_owned(), "/Volumes/USB".to_owned()]
            )
            .unwrap(),
            vec![PathBuf::from("/Volumes/USB")]
        );
        assert!(super::select_scan_roots(&mounts, &["/etc".to_owned()]).is_err());
    }

    #[test]
    /// Vérifie que cette machine est décrite avec la MAC de la table ARP, et que l'adresse
    /// factice renvoyée par macOS est écartée.
    fn describes_this_machine() {
        use std::{collections::HashMap, net::Ipv4Addr};
        let networks = vec![
            (
                "en0".to_owned(),
                Ipv4Addr::new(192, 168, 1, 171),
                Ipv4Addr::new(255, 255, 255, 0),
            ),
            (
                "en1".to_owned(),
                Ipv4Addr::new(10, 0, 0, 2),
                Ipv4Addr::new(255, 255, 255, 0),
            ),
        ];
        let arp_macs = HashMap::from([
            ("192.168.1.171".to_owned(), "14:98:77:39:61:7d".to_owned()),
            ("10.0.0.2".to_owned(), super::HIDDEN_MAC.to_owned()),
        ]);

        let devices = super::local_machine_devices(&networks, &arp_macs);
        assert_eq!(devices.len(), 2);
        assert!(devices.iter().all(|device| device.cette_machine));
        assert_eq!(devices[0].ip, "192.168.1.171");
        assert_eq!(devices[0].mac, "14:98:77:39:61:7d");
        assert_eq!(devices[1].mac, "");
    }

    #[test]
    fn normalizes_mac_addresses() {
        assert_eq!(
            normalize_mac("6:79:79:bb:d8:34").as_deref(),
            Some("06:79:79:bb:d8:34")
        );
        assert_eq!(
            normalize_mac("AA-BB-CC-DD-EE-0F").as_deref(),
            Some("aa:bb:cc:dd:ee:0f")
        );
        assert_eq!(normalize_mac("(incomplete)"), None);
        assert_eq!(normalize_mac("1:2:3"), None);
    }

    #[test]
    fn ignores_incomplete_broadcast_multicast_and_link_local() {
        let arp = "
? (169.254.106.34) at 28:6b:35:b2:d2:70 on en0 [ethernet]
? (192.168.1.10) at (incomplete) on en0 ifscope [ethernet]
? (192.168.1.187) at 6:79:79:bb:d8:34 on en0 ifscope [ethernet]
? (192.168.1.255) at ff:ff:ff:ff:ff:ff on en0 ifscope [ethernet]
? (224.0.0.251) at 1:0:5e:0:0:fb on en0 ifscope permanent [ethernet]
";
        let devices = parse_arp_table(arp);
        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0].ip, "192.168.1.187");
        assert_eq!(devices[0].mac, "06:79:79:bb:d8:34");
    }
}
