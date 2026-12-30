//! Apparences de l'IHM : quatre thèmes au choix (Nuit, Clair, Console, Barre latérale).
//!
//! Chaque thème est une [`Palette`] : couleurs, arrondis, police et variantes de mise en
//! page (barre latérale, chiffres clés, rendu des disques). [`apply`] la pose sur le
//! contexte egui (visuels, tailles de texte) et la mémorise : les fonctions de dessin la
//! relisent avec [`palette`].
//!
//! Fonctions :
//! - [`Theme`] : thème choisi, avec son nom affiché et sa clé dans `config.toml`.
//! - [`apply`] : applique un thème au contexte egui.
//! - [`palette`] : palette du thème appliqué.
//! - [`block_frame`] / [`block_title`] : cadre et titre d'un bloc.
//! - [`toggle`] : interrupteur (ou case à cocher selon le thème).
//! - [`disk_row`] : une ligne d'occupation disque dans le style du thème.
//! - [`chip`] : étiquette colorée.

use eframe::egui::{
    self, Color32, CornerRadius, FontFamily, FontId, Margin, RichText, Shadow, Stroke, TextStyle,
};

/// Apparence choisie par l'utilisateur.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Theme {
    #[default]
    Nuit,
    Clair,
    Console,
    Laterale,
}

impl Theme {
    pub const ALL: [Theme; 4] = [Theme::Nuit, Theme::Clair, Theme::Console, Theme::Laterale];

    /// Nom affiché dans le menu « Apparence ».
    pub fn label(self) -> &'static str {
        match self {
            Theme::Nuit => "Nuit",
            Theme::Clair => "Clair",
            Theme::Console => "Console",
            Theme::Laterale => "Barre latérale",
        }
    }

    /// Clé enregistrée dans `config.toml` (`theme_ihm`).
    pub fn key(self) -> &'static str {
        match self {
            Theme::Nuit => "nuit",
            Theme::Clair => "clair",
            Theme::Console => "console",
            Theme::Laterale => "laterale",
        }
    }

    /// Thème correspondant à une clé de `config.toml` (casse et accents tolérés).
    pub fn from_key(key: &str) -> Option<Theme> {
        let normalize = |text: &str| text.trim().to_lowercase().replace(['é', 'è'], "e");
        let key = normalize(key);
        Theme::ALL
            .into_iter()
            .find(|theme| theme.key() == key || normalize(theme.label()) == key)
    }

    /// Palette du thème.
    pub fn palette(self) -> Palette {
        let hex = Color32::from_hex;
        let c = |text: &str| hex(text).unwrap_or(Color32::MAGENTA);
        match self {
            Theme::Nuit => Palette {
                dark: true,
                background: c("#0d1117"),
                panel: c("#161d26"),
                bar: c("#11161d"),
                border: c("#222c38"),
                text: c("#e6edf3"),
                muted: c("#93a1b1"),
                heading: c("#e6edf3"),
                accent: c("#2dd4bf"),
                on_accent: c("#062a26"),
                ok: c("#4ade80"),
                warning: c("#fbbf24"),
                error: c("#f87171"),
                track: c("#222c38"),
                radius: 10,
                shadow: false,
                monospace: false,
                switches: true,
                key_figures: true,
                sidebar: None,
                disks: DiskStyle::Bar,
                events: EventStyle::Chip,
                footer_accent: false,
            },
            Theme::Clair => Palette {
                dark: false,
                background: c("#f3f5f8"),
                panel: c("#ffffff"),
                bar: c("#ffffff"),
                border: c("#e2e7ee"),
                text: c("#0f172a"),
                muted: c("#5b6678"),
                heading: c("#0f172a"),
                accent: c("#2563eb"),
                on_accent: Color32::WHITE,
                ok: c("#15803d"),
                warning: c("#b45309"),
                error: c("#dc2626"),
                track: c("#e8edf3"),
                radius: 14,
                shadow: true,
                monospace: false,
                switches: false,
                key_figures: false,
                sidebar: None,
                disks: DiskStyle::Ring,
                events: EventStyle::Text,
                footer_accent: false,
            },
            Theme::Console => Palette {
                dark: true,
                background: c("#0a0c0b"),
                panel: c("#0a0c0b"),
                bar: c("#0a0c0b"),
                border: c("#1f2a22"),
                text: c("#c9d1c7"),
                muted: c("#86928a"),
                heading: c("#e3b341"),
                accent: c("#7ee787"),
                on_accent: c("#06130a"),
                ok: c("#7ee787"),
                warning: c("#e3b341"),
                error: c("#ff7b72"),
                track: c("#1f2a22"),
                radius: 0,
                shadow: false,
                monospace: true,
                switches: false,
                key_figures: false,
                sidebar: None,
                disks: DiskStyle::Ascii,
                events: EventStyle::Prefix,
                footer_accent: true,
            },
            Theme::Laterale => Palette {
                dark: false,
                background: c("#f7f7f5"),
                panel: c("#ffffff"),
                bar: c("#ffffff"),
                border: c("#e7e5e4"),
                text: c("#1c1917"),
                muted: c("#57534e"),
                heading: c("#1c1917"),
                accent: c("#c2410c"),
                on_accent: Color32::WHITE,
                ok: c("#15803d"),
                warning: c("#b45309"),
                error: c("#b91c1c"),
                track: c("#f0efed"),
                radius: 10,
                shadow: false,
                monospace: false,
                switches: true,
                key_figures: false,
                sidebar: Some(Sidebar {
                    background: c("#1c1917"),
                    card: c("#292524"),
                    border: c("#3a3532"),
                    text: c("#e7e5e4"),
                    muted: c("#a8a29e"),
                    ok: c("#4ade80"),
                    warning: c("#fbbf24"),
                    error: c("#f87171"),
                }),
                disks: DiskStyle::Threshold,
                events: EventStyle::Text,
                footer_accent: false,
            },
        }
    }
}

/// Rendu des lignes d'occupation disque.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DiskStyle {
    /// Barre fine arrondie sous le nom (Nuit).
    Bar,
    /// Anneau par disque, en cartes côte à côte (Clair).
    Ring,
    /// Barre en caractères `█░` (Console).
    Ascii,
    /// Barre avec trait du seuil d'alerte (Barre latérale).
    Threshold,
}

/// Rendu du type de mouvement réseau.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum EventStyle {
    /// Étiquette colorée.
    Chip,
    /// Texte coloré.
    Text,
    /// Préfixe de journal (`+ CONNEXION`).
    Prefix,
}

/// Couleurs de la barre latérale des moteurs (thème Barre latérale).
#[derive(Clone, Copy)]
pub struct Sidebar {
    pub background: Color32,
    pub card: Color32,
    pub border: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub ok: Color32,
    pub warning: Color32,
    pub error: Color32,
}

/// Couleurs et variantes de mise en page d'un thème.
#[derive(Clone, Copy)]
pub struct Palette {
    pub dark: bool,
    /// Fond de la zone centrale.
    pub background: Color32,
    /// Fond des blocs.
    pub panel: Color32,
    /// Fond de l'en-tête et du pied de fenêtre.
    pub bar: Color32,
    pub border: Color32,
    pub text: Color32,
    pub muted: Color32,
    /// Couleur des titres de bloc.
    pub heading: Color32,
    pub accent: Color32,
    /// Texte posé sur la couleur d'accent.
    pub on_accent: Color32,
    pub ok: Color32,
    pub warning: Color32,
    pub error: Color32,
    /// Fond des barres de progression.
    pub track: Color32,
    pub radius: u8,
    pub shadow: bool,
    pub monospace: bool,
    /// Interrupteurs plutôt que cases à cocher pour les surveillances.
    pub switches: bool,
    /// Rangée de chiffres clés au-dessus des blocs.
    pub key_figures: bool,
    /// Moteurs dans une barre latérale plutôt qu'en onglets.
    pub sidebar: Option<Sidebar>,
    pub disks: DiskStyle,
    pub events: EventStyle,
    /// Pied de fenêtre sur fond d'accent.
    pub footer_accent: bool,
}

impl Palette {
    /// Couleur d'occupation : erreur au-delà du seuil, avertissement à 80 % du seuil.
    pub fn usage_color(&self, percent: f32, threshold: f32) -> Color32 {
        if percent >= threshold {
            self.error
        } else if percent >= threshold * 0.82 {
            self.warning
        } else {
            self.accent
        }
    }
}

fn palette_id() -> egui::Id {
    egui::Id::new("netdiskmonitor_palette")
}

/// Palette du thème appliqué (Nuit tant qu'aucun thème n'a été appliqué).
pub fn palette(context: &egui::Context) -> Palette {
    context
        .data(|data| data.get_temp::<PaletteCell>(palette_id()))
        .map(|cell| cell.0)
        .unwrap_or_else(|| Theme::Nuit.palette())
}

/// Enveloppe stockée dans la mémoire egui (qui exige `Clone + Send + Sync`).
#[derive(Clone, Copy)]
struct PaletteCell(Palette);

/// Applique le thème au contexte egui : visuels, tailles et police des textes.
pub fn apply(context: &egui::Context, theme: Theme) {
    let p = theme.palette();
    context.data_mut(|data| data.insert_temp(palette_id(), PaletteCell(p)));

    let mut visuals = if p.dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    let radius = CornerRadius::same(p.radius.min(8));
    visuals.override_text_color = Some(p.text);
    visuals.panel_fill = p.background;
    visuals.window_fill = p.panel;
    visuals.window_stroke = Stroke::new(1.0_f32, p.border);
    visuals.window_corner_radius = CornerRadius::same(p.radius);
    visuals.menu_corner_radius = radius;
    visuals.extreme_bg_color = if p.dark { p.background } else { p.track };
    visuals.faint_bg_color = if p.dark {
        p.panel.gamma_multiply(1.25)
    } else {
        Color32::from_rgb(
            p.background.r().saturating_sub(2),
            p.background.g().saturating_sub(2),
            p.background.b().saturating_sub(2),
        )
    };
    visuals.hyperlink_color = p.accent;
    visuals.warn_fg_color = p.warning;
    visuals.error_fg_color = p.error;
    visuals.selection.bg_fill = p.accent.gamma_multiply(if p.dark { 0.35 } else { 0.18 });
    visuals.selection.stroke = Stroke::new(1.0_f32, p.accent);

    let widgets = &mut visuals.widgets;
    widgets.noninteractive.bg_fill = p.panel;
    widgets.noninteractive.weak_bg_fill = p.panel;
    widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, p.border);
    widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, p.text);
    widgets.noninteractive.corner_radius = radius;
    let control = if p.dark {
        p.panel.gamma_multiply(1.4)
    } else {
        p.panel
    };
    for (state, fill, stroke) in [
        (&mut widgets.inactive, control, p.border),
        (&mut widgets.hovered, control, p.accent.gamma_multiply(0.7)),
        (&mut widgets.active, control, p.accent),
        (&mut widgets.open, control, p.accent),
    ] {
        state.bg_fill = fill;
        state.weak_bg_fill = fill;
        state.bg_stroke = Stroke::new(1.0_f32, stroke);
        state.fg_stroke = Stroke::new(1.5_f32, p.text);
        state.corner_radius = radius;
    }
    widgets.inactive.bg_fill = if p.dark { p.border } else { p.track };
    context.set_visuals(visuals);

    let family = if p.monospace {
        FontFamily::Monospace
    } else {
        FontFamily::Proportional
    };
    context.style_mut(|style| {
        style.text_styles = [
            (TextStyle::Heading, FontId::new(19.0, family.clone())),
            (TextStyle::Body, FontId::new(14.0, family.clone())),
            (TextStyle::Button, FontId::new(14.0, family.clone())),
            (TextStyle::Small, FontId::new(11.5, family.clone())),
            (
                TextStyle::Monospace,
                FontId::new(13.0, FontFamily::Monospace),
            ),
        ]
        .into();
        style.spacing.item_spacing = egui::vec2(8.0, 6.0);
        style.spacing.button_padding = egui::vec2(10.0, 5.0);
        style.spacing.interact_size.y = 24.0;
    });
}

/// Cadre d'un bloc de la zone centrale.
pub fn block_frame(p: &Palette) -> egui::Frame {
    let mut frame = egui::Frame::new()
        .fill(p.panel)
        .corner_radius(CornerRadius::same(p.radius))
        .inner_margin(Margin::same(if p.monospace { 10 } else { 16 }));
    frame = if p.monospace {
        frame.stroke(Stroke::new(1.0_f32, p.border))
    } else if p.shadow {
        frame.shadow(Shadow {
            offset: [0, 3],
            blur: 14,
            spread: 0,
            color: Color32::from_black_alpha(18),
        })
    } else {
        frame.stroke(Stroke::new(1.0_f32, p.border))
    };
    frame
}

/// Titre d'un bloc, avec un complément facultatif à droite (seuil, nombre d'appareils).
pub fn block_title(ui: &mut egui::Ui, title: &str, detail: Option<String>) {
    let p = palette(ui.ctx());
    ui.horizontal(|ui| {
        if p.monospace {
            ui.label(
                RichText::new(format!("── {} ──", title.to_uppercase()))
                    .strong()
                    .color(p.heading),
            );
        } else {
            ui.label(RichText::new(title).size(16.0).strong().color(p.heading));
        }
        if let Some(detail) = detail {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(RichText::new(detail).color(p.muted).size(12.5));
            });
        }
    });
    ui.add_space(4.0);
}

/// Interrupteur dans les thèmes qui en ont, case à cocher sinon.
///
/// Sortie : réponse egui ; `changed()` est vrai si l'utilisateur a basculé la valeur.
pub fn toggle(ui: &mut egui::Ui, enabled: bool, on: &mut bool, label: &str) -> egui::Response {
    let p = palette(ui.ctx());
    if !p.switches {
        return ui.add_enabled(enabled, egui::Checkbox::new(on, label));
    }
    ui.add_enabled_ui(enabled, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let size = egui::vec2(34.0, 20.0);
            let (rect, mut response) = ui.allocate_exact_size(size, egui::Sense::click());
            if response.clicked() {
                *on = !*on;
                response.mark_changed();
            }
            let progress = ui.ctx().animate_bool_responsive(response.id, *on);
            let track = if *on { p.accent } else { p.border };
            let track = if enabled {
                track
            } else {
                track.gamma_multiply(0.5)
            };
            ui.painter()
                .rect_filled(rect, CornerRadius::same(10), track);
            let x = egui::lerp(rect.left() + 10.0..=rect.right() - 10.0, progress);
            let knob = if p.dark { p.background } else { Color32::WHITE };
            ui.painter()
                .circle_filled(egui::pos2(x, rect.center().y), 8.0, knob);
            let text = label.to_owned();
            let label = ui.add(egui::Label::new(label).sense(egui::Sense::click()));
            if label.clicked() && enabled {
                *on = !*on;
                response.mark_changed();
            }
            response.widget_info(|| {
                egui::WidgetInfo::selected(egui::WidgetType::Checkbox, enabled, *on, &text)
            });
            response
        })
        .inner
    })
    .inner
}

/// Étiquette colorée (fond teinté, texte de la couleur donnée).
pub fn chip(ui: &mut egui::Ui, text: &str, color: Color32) {
    let p = palette(ui.ctx());
    egui::Frame::new()
        .fill(color.gamma_multiply(if p.dark { 0.18 } else { 0.12 }))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::symmetric(8, 2))
        .show(ui, |ui| {
            ui.label(RichText::new(text).color(color).strong().size(12.5));
        });
}

/// Informations d'un disque pour son affichage.
pub struct DiskLine<'a> {
    pub name: &'a str,
    pub used: String,
    pub total: String,
    /// Taux d'occupation entre 0 et 1.
    pub ratio: f32,
    /// Seuil d'alerte en pourcentage.
    pub threshold: f32,
}

/// Dessine les disques dans le style du thème.
pub fn disks(ui: &mut egui::Ui, lines: &[DiskLine]) {
    let p = palette(ui.ctx());
    match p.disks {
        DiskStyle::Ring => {
            // Rangées calculées ici : `horizontal_wrapped` ne fait pas passer à la ligne
            // des cadres, qui élargiraient alors le bloc au-delà de sa colonne.
            // Largeur réelle d'une carte mesurée à l'image précédente (marges et bordure
            // comprises), avec une estimation tant qu'aucune n'a été dessinée.
            let measured_id = egui::Id::new("ring_card_width");
            let card_width = ui
                .ctx()
                .data(|data| data.get_temp::<f32>(measured_id))
                .unwrap_or(RING_CARD_WIDTH + 40.0);
            let gap = ui.spacing().item_spacing.x;
            // Marge pour la barre de défilement verticale.
            let width = ui.available_width() - 16.0;
            let per_row = (((width + gap) / (card_width + gap)).floor() as usize).max(1);
            for row in lines.chunks(per_row) {
                ui.horizontal(|ui| {
                    for line in row {
                        let width = ring_card(ui, &p, line);
                        ui.ctx()
                            .data_mut(|data| data.insert_temp(measured_id, width));
                    }
                });
            }
        }
        _ => {
            for line in lines {
                disk_row(ui, &p, line);
            }
        }
    }
}

/// Une ligne d'occupation disque (styles Barre, Console et Seuil).
fn disk_row(ui: &mut egui::Ui, p: &Palette, line: &DiskLine) {
    let percent = line.ratio * 100.0;
    let color = p.usage_color(percent, line.threshold);
    match p.disks {
        DiskStyle::Ascii => {
            let filled = ((line.ratio.clamp(0.0, 1.0) * 20.0).round()) as usize;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                ui.label(RichText::new(format!("{:<16}", truncate(line.name, 16))).color(p.text));
                ui.label(
                    RichText::new(format!("{}{}", "█".repeat(filled), "░".repeat(20 - filled)))
                        .color(if percent >= line.threshold {
                            p.error
                        } else {
                            p.text
                        }),
                );
                ui.label(
                    RichText::new(format!("{percent:>3.0}%"))
                        .strong()
                        .color(color),
                );
                ui.label(RichText::new(format!("{}/{}", line.used, line.total)).color(p.muted));
            });
        }
        DiskStyle::Threshold => {
            ui.horizontal(|ui| {
                let name_width = 130.0;
                ui.allocate_ui_with_layout(
                    egui::vec2(name_width, 20.0),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.set_width(name_width);
                        ui.add(egui::Label::new(RichText::new(line.name).monospace()).truncate())
                            .on_hover_text(line.name);
                    },
                );
                let bar_width = (ui.available_width() - 70.0).max(60.0);
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(bar_width, 14.0), egui::Sense::hover());
                ui.painter()
                    .rect_filled(rect, CornerRadius::same(3), p.track);
                let mut fill = rect;
                fill.set_width(rect.width() * line.ratio.clamp(0.0, 1.0));
                ui.painter().rect_filled(
                    fill,
                    CornerRadius::same(3),
                    if percent >= line.threshold {
                        p.error
                    } else if percent >= line.threshold * 0.82 {
                        p.warning
                    } else {
                        p.muted.gamma_multiply(0.8)
                    },
                );
                let marker = rect.left() + rect.width() * (line.threshold / 100.0).clamp(0.0, 1.0);
                ui.painter().vline(
                    marker,
                    (rect.top() - 3.0)..=(rect.bottom() + 3.0),
                    Stroke::new(2.0_f32, p.text),
                );
                ui.label(RichText::new(format!("{percent:.0} %")).strong().color(
                    if percent >= line.threshold {
                        p.error
                    } else {
                        p.text
                    },
                ))
                .on_hover_text(format!("{} utilisés sur {}", line.used, line.total));
            });
        }
        _ => {
            ui.horizontal(|ui| {
                ui.label(RichText::new(line.name).strong());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!("{percent:.0} %"))
                            .strong()
                            .color(color),
                    );
                    ui.label(
                        RichText::new(format!("{} / {} ·", line.used, line.total)).color(p.muted),
                    );
                });
            });
            let (rect, _) =
                ui.allocate_exact_size(egui::vec2(ui.available_width(), 8.0), egui::Sense::hover());
            ui.painter()
                .rect_filled(rect, CornerRadius::same(4), p.track);
            let mut fill = rect;
            fill.set_width(rect.width() * line.ratio.clamp(0.0, 1.0));
            ui.painter().rect_filled(fill, CornerRadius::same(4), color);
            ui.add_space(8.0);
        }
    }
}

/// Largeur intérieure d'une carte de disque à anneau.
const RING_CARD_WIDTH: f32 = 140.0;

/// Carte d'un disque avec anneau d'occupation (style Clair).
///
/// Sortie : largeur occupée par la carte, marges comprises.
fn ring_card(ui: &mut egui::Ui, p: &Palette, line: &DiskLine) -> f32 {
    let percent = line.ratio * 100.0;
    let color = p.usage_color(percent, line.threshold);
    egui::Frame::new()
        .stroke(Stroke::new(1.0_f32, p.border))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::same(12))
        .show(ui, |ui| {
            ui.set_width(RING_CARD_WIDTH);
            ui.vertical_centered(|ui| {
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(88.0, 88.0), egui::Sense::hover());
                let center = rect.center();
                let radius = 38.0;
                let width = 10.0_f32;
                ui.painter()
                    .circle_stroke(center, radius, Stroke::new(width, p.track));
                let fraction = line.ratio.clamp(0.0, 1.0);
                if fraction > 0.0 {
                    let steps = (fraction * 64.0).ceil().max(2.0) as usize;
                    let start = -std::f32::consts::FRAC_PI_2;
                    let points: Vec<egui::Pos2> = (0..=steps)
                        .map(|step| {
                            let angle = start
                                + std::f32::consts::TAU * fraction * step as f32 / steps as f32;
                            center + radius * egui::vec2(angle.cos(), angle.sin())
                        })
                        .collect();
                    ui.painter()
                        .add(egui::Shape::line(points, Stroke::new(width, color)));
                }
                ui.painter().text(
                    center,
                    egui::Align2::CENTER_CENTER,
                    format!("{percent:.0} %"),
                    FontId::proportional(19.0),
                    if percent >= line.threshold {
                        p.error
                    } else {
                        p.text
                    },
                );
                ui.add(egui::Label::new(RichText::new(line.name).strong()).truncate());
                ui.label(
                    RichText::new(format!("{} sur {}", line.used, line.total))
                        .color(p.muted)
                        .size(12.0),
                );
            });
        })
        .response
        .rect
        .width()
}

/// Coupe un texte à `max` caractères (avec « … »).
fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_owned()
    } else {
        let mut cut: String = text.chars().take(max.saturating_sub(1)).collect();
        cut.push('…');
        cut
    }
}

#[cfg(test)]
mod tests {
    use super::Theme;

    #[test]
    fn theme_keys_round_trip_and_tolerate_labels() {
        for theme in Theme::ALL {
            assert_eq!(Theme::from_key(theme.key()), Some(theme));
        }
        assert_eq!(Theme::from_key("Barre latérale"), Some(Theme::Laterale));
        assert_eq!(Theme::from_key(" CONSOLE "), Some(Theme::Console));
        assert_eq!(Theme::from_key("inconnu"), None);
    }
}
