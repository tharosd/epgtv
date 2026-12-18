use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};

use chrono::{Datelike, Local, NaiveDate, TimeZone, Timelike};
use egui::text::{LayoutJob, TextWrapping};
use egui::{
    pos2, vec2, Align, Align2, Color32, CursorIcon, FontId, Key, Layout, Pos2,
    Rect, RichText, Sense, Stroke, StrokeKind, TextFormat, Ui,
};

use crate::epg::{self, Channel, Epg, Group, Programme};
use crate::posters::{Poster, Posters};
use crate::thumbs::{Thumb, Thumbs};

const HEADER_H: f32 = 40.0;
const CHAN_W: f32 = 270.0;
const ROW_H: f32 = 64.0;
const MIN_PPM: f32 = 1.2;
const MIN_TEXT: f32 = 0.6;
/// Heures repérées par une ligne verticale en pointillés.
const EVENING_MARKS: [u32; 2] = [21, 23];
const MAX_TEXT: f32 = 1.5;
const MAX_PPM: f32 = 14.0;
/// La timeline d'un jour se prolonge jusqu'à 3 h le lendemain (fin de soirée).
const VIEW_OVERFLOW_SECS: i64 = 3 * 3600;

mod pal {
    use egui::Color32;
    pub const BG: Color32 = Color32::from_rgb(0x12, 0x15, 0x1c);
    pub const PANEL: Color32 = Color32::from_rgb(0x17, 0x1b, 0x23);
    pub const ROW_ALT: Color32 = Color32::from_rgb(0x14, 0x18, 0x1f);
    pub const LINE: Color32 = Color32::from_rgb(0x26, 0x2c, 0x37);
    pub const BLOCK: Color32 = Color32::from_rgb(0x1d, 0x22, 0x2c);
    pub const BLOCK_HOVER: Color32 = Color32::from_rgb(0x25, 0x2b, 0x38);
    pub const BLOCK_STROKE: Color32 = Color32::from_rgb(0x2e, 0x35, 0x43);
    pub const LIVE: Color32 = Color32::from_rgb(0x2a, 0x36, 0x52);
    pub const LIVE_STROKE: Color32 = Color32::from_rgb(0x6f, 0x8d, 0xdc);
    pub const TEXT: Color32 = Color32::from_rgb(0xe6, 0xe9, 0xef);
    pub const MUTED: Color32 = Color32::from_rgb(0x8d, 0x95, 0xa5);
    pub const FAINT: Color32 = Color32::from_rgb(0x5d, 0x64, 0x72);
    pub const NOW: Color32 = Color32::from_rgb(0xf2, 0x7a, 0x7a);
    pub const MATCH: Color32 = Color32::from_rgb(0xf0, 0xc0, 0x4a);
    pub const MARK: Color32 = Color32::from_rgb(0xb4, 0x8c, 0xf5);
    pub const SELECTED: Color32 = Color32::from_rgb(0x9f, 0xb8, 0xff);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Moment {
    Now,
    Evening,
    LateEvening,
}

impl Moment {
    const ALL: [Moment; 3] = [Moment::Now, Moment::Evening, Moment::LateEvening];
    fn label(self) -> &'static str {
        match self {
            Moment::Now => "● Maintenant",
            Moment::Evening => "🌙 Soirée (21h)",
            Moment::LateEvening => "🌃 Fin de soirée (23h)",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum GroupFilter {
    All,
    Tnt,
    Bouquets,
    Regional,
}

impl GroupFilter {
    fn label(self) -> &'static str {
        match self {
            GroupFilter::All => "Toutes les chaînes",
            GroupFilter::Tnt => "TNT",
            GroupFilter::Bouquets => "Bouquets & thématiques",
            GroupFilter::Regional => "France 3 régions",
        }
    }
    fn accepts(self, g: Group) -> bool {
        match self {
            GroupFilter::All => true,
            GroupFilter::Tnt => g == Group::Tnt,
            GroupFilter::Bouquets => g == Group::Bouquet,
            GroupFilter::Regional => g == Group::Regional,
        }
    }
}

pub struct EpgApp {
    epg: Option<Epg>,
    loading: Option<Receiver<Result<Epg, String>>>,
    error: Option<String>,
    /// Plage de dates couverte par le guide.
    date_range: Option<(NaiveDate, NaiveDate)>,

    day: NaiveDate,
    ppm: f32,
    last_ppm: f32,
    /// Réglages (zoom, taille du texte) tels qu'enregistrés sur disque.
    saved_settings: (f32, f32),
    only_hidden: bool,
    posters: Posters,
    thumbs: Thumbs,
    /// Miniatures d'affiches dans la timeline.
    show_thumbs: bool,
    scroll: egui::Vec2,
    /// Moment vers lequel recentrer la timeline à la prochaine image.
    jump: Option<Moment>,
    moment: Moment,

    /// Identifiants des chaînes masquées (enregistrés sur disque).
    hidden: HashSet<String>,
    hidden_window: bool,
    hidden_filter: String,
    /// Chaîne visée par le dernier clic droit.
    context_channel: Option<usize>,

    group: GroupFilter,
    only_epg: bool,
    /// Seulement les chaînes qui diffusent un film en soirée.
    evening_movies: bool,
    chan_filter: String,
    prog_search: String,

    /// (index de chaîne dans `epg.channels`, index de programme)
    selected: Option<(usize, usize)>,
}

impl EpgApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        egui_extras::install_image_loaders(&cc.egui_ctx);
        cc.egui_ctx.set_theme(egui::Theme::Dark);
        cc.egui_ctx.all_styles_mut(|style| {
            style.visuals.panel_fill = pal::PANEL;
            style.visuals.window_fill = pal::PANEL;
            style.visuals.extreme_bg_color = pal::BG;
            style.spacing.item_spacing = vec2(8.0, 6.0);
            style.spacing.button_padding = vec2(10.0, 5.0);
        });
        let settings = Settings::load();
        cc.egui_ctx.set_zoom_factor(settings.text);
        let mut app = Self {
            epg: None,
            loading: None,
            error: None,
            date_range: None,
            day: Local::now().date_naive(),
            ppm: settings.ppm,
            last_ppm: settings.ppm,
            saved_settings: (settings.ppm, settings.text),
            only_hidden: false,
            posters: Posters::new(&cc.egui_ctx),
            thumbs: Thumbs::new(&cc.egui_ctx),
            show_thumbs: true,
            scroll: egui::Vec2::ZERO,
            jump: Some(Moment::Now),
            moment: Moment::Now,
            hidden: load_hidden(),
            hidden_window: false,
            hidden_filter: String::new(),
            context_channel: None,
            group: GroupFilter::All,
            only_epg: true,
            evening_movies: false,
            chan_filter: String::new(),
            prog_search: String::new(),
            selected: None,
        };
        app.start_loading(&cc.egui_ctx, false);
        app
    }

    fn start_loading(&mut self, ctx: &egui::Context, force: bool) {
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(epg::load(force));
            ctx.request_repaint();
        });
        self.loading = Some(rx);
    }

    fn poll_loading(&mut self) {
        let Some(rx) = &self.loading else { return };
        let Ok(result) = rx.try_recv() else { return };
        self.loading = None;
        match result {
            Ok(epg) => {
                let starts = epg.channels.iter().filter_map(|c| c.programmes.first());
                let stops = epg.channels.iter().filter_map(|c| c.programmes.last());
                let min = starts.map(|p| p.start).min();
                let max = stops.map(|p| p.stop - 1).max();
                self.date_range = min.zip(max).map(|(a, b)| (local_date(a), local_date(b)));
                self.selected = None;
                self.error = None;
                self.epg = Some(epg);
            }
            Err(e) => self.error = Some(e),
        }
    }

    fn day_start(&self) -> i64 {
        day_start(self.day)
    }

    fn view_end(&self) -> i64 {
        day_start(self.day.succ_opt().unwrap_or(self.day)) + VIEW_OVERFLOW_SECS
    }

    fn set_hidden(&mut self, id: &str, hide: bool) {
        let changed = if hide {
            self.hidden.insert(id.to_string())
        } else {
            self.hidden.remove(id)
        };
        if changed {
            save_hidden(&self.hidden);
        }
    }

    /// Chaînes à afficher, après application des filtres.
    fn visible_channels(&self) -> Vec<usize> {
        let Some(epg) = &self.epg else { return Vec::new() };
        let from = self.day_start();
        let to = self.view_end();
        let filter = self.chan_filter.trim().to_lowercase();
        let search = self.prog_search.trim().to_lowercase();
        epg.channels
            .iter()
            .enumerate()
            .filter(|(_, c)| self.group.accepts(c.group))
            .filter(|(_, c)| !c.adult)
            .filter(|(_, c)| !self.hidden.contains(&c.id))
            .filter(|(_, c)| filter.is_empty() || c.name.to_lowercase().contains(&filter))
            .filter(|(_, c)| !self.only_epg || c.programmes_between(from, to).next().is_some())
            .filter(|(_, c)| !self.evening_movies || has_evening_movie(c, self.day))
            .filter(|(_, c)| {
                search.is_empty()
                    || c.programmes_between(from, to).any(|p| matches_search(p, &search))
            })
            .map(|(i, _)| i)
            .collect()
    }

    fn toolbar(&mut self, ui: &mut Ui) {
        let mut wide = true;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            let (min_day, max_day) = self.date_range.unwrap_or((self.day, self.day));
            let today = Local::now().date_naive();

            ui.add_enabled_ui(self.day > min_day, |ui| {
                if ui.button("◀").on_hover_text("Jour précédent").clicked() {
                    self.day = self.day.pred_opt().unwrap_or(self.day);
                }
            });
            let mut label = RichText::new(format_day(self.day)).size(16.0).strong();
            if self.day == today {
                label = RichText::new(format!("{}  ·  aujourd'hui", format_day(self.day)))
                    .size(16.0)
                    .strong();
            }
            ui.label(label);
            ui.add_enabled_ui(self.day < max_day, |ui| {
                if ui.button("▶").on_hover_text("Jour suivant").clicked() {
                    self.day = self.day.succ_opt().unwrap_or(self.day);
                }
            });

            let moment_text = RichText::new(self.moment.label()).color(match self.moment {
                Moment::Now => pal::NOW,
                _ => pal::SELECTED,
            });
            egui::ComboBox::from_id_salt("moment")
                .selected_text(moment_text)
                .width(165.0)
                .show_ui(ui, |ui| {
                    for m in Moment::ALL {
                        // Re-sélectionner le même moment recentre aussi la vue.
                        if ui.selectable_label(self.moment == m, m.label()).clicked() {
                            self.moment = m;
                            if m == Moment::Now {
                                self.day = today;
                            }
                            self.jump = Some(m);
                        }
                    }
                })
                .response
                .on_hover_text("Recentrer la grille");

            egui::ComboBox::from_id_salt("group")
                .selected_text(self.group.label())
                .width(165.0)
                .show_ui(ui, |ui| {
                    for g in [
                        GroupFilter::All,
                        GroupFilter::Tnt,
                        GroupFilter::Bouquets,
                        GroupFilter::Regional,
                    ] {
                        ui.selectable_value(&mut self.group, g, g.label());
                    }
                });

            toggle(ui, &mut self.only_epg, "Avec programme");
            let was = self.evening_movies;
            toggle(ui, &mut self.evening_movies, "Films en soirée")
                .on_hover_text("Chaînes qui diffusent un film ou téléfilm commençant entre 20h00 et minuit");
            toggle(ui, &mut self.show_thumbs, "Affiches")
                .on_hover_text("Miniatures des affiches de films dans la grille");
            if self.evening_movies && !was {
                self.moment = Moment::Evening;
                self.jump = Some(Moment::Evening);
            }

            let n = self.hidden.len();
            let txt = if n == 0 {
                "Chaînes masquées".to_string()
            } else {
                format!("Chaînes masquées ({n})")
            };
            if ui
                .selectable_label(self.hidden_window, txt)
                .on_hover_text("Choisir les chaînes à masquer (ou clic droit sur une chaîne)")
                .clicked()
            {
                self.hidden_window = !self.hidden_window;
            }

            ui.spacing_mut().slider_width = 90.0;
            ui.add(
                egui::Slider::new(&mut self.ppm, MIN_PPM..=MAX_PPM)
                    .show_value(false)
                    .text("Zoom")
                    .logarithmic(true),
            )
            .on_hover_text("Largeur de la timeline (Ctrl + molette)");

            let zoom = ui.ctx().zoom_factor();
            ui.label("Texte");
            if ui
                .add_enabled(zoom > MIN_TEXT + 0.01, egui::Button::new("A−"))
                .on_hover_text("Texte plus petit (Ctrl + −)")
                .clicked()
            {
                ui.ctx().set_zoom_factor((zoom - 0.1).max(MIN_TEXT));
            }
            ui.label(RichText::new(format!("{:.0} %", zoom * 100.0)).monospace().color(pal::MUTED))
                .on_hover_text("Ctrl + 0 pour revenir à 100 %");
            if ui
                .add_enabled(zoom < MAX_TEXT - 0.01, egui::Button::new("A+"))
                .on_hover_text("Texte plus grand (Ctrl + +)")
                .clicked()
            {
                ui.ctx().set_zoom_factor((zoom + 0.1).min(MAX_TEXT));
            }

            // Fenêtre étroite : les champs de recherche passent sur une 2e ligne.
            wide = ui.available_width() >= 400.0;
            if wide {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| self.search_fields(ui));
            }
        });
        if !wide {
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| self.search_fields(ui));
            });
        }
    }

    fn search_fields(&mut self, ui: &mut Ui) {
        if self.loading.is_some() {
            ui.spinner();
        } else if ui
            .button("⟳")
            .on_hover_text("Retélécharger le guide")
            .clicked()
        {
            self.start_loading(ui.ctx(), true);
        }
        ui.add(
            egui::TextEdit::singleline(&mut self.prog_search)
                .hint_text("🔎 Rechercher un programme…")
                .desired_width(200.0),
        );
        ui.add(
            egui::TextEdit::singleline(&mut self.chan_filter)
                .hint_text("Filtrer les chaînes…")
                .desired_width(150.0),
        );
    }

    fn details_panel(&mut self, ui: &mut Ui) {
        let Some((ci, pi)) = self.selected else { return };
        let Some(epg) = &self.epg else { return };
        let Some(chan) = epg.channels.get(ci) else { return };
        let Some(p) = chan.programmes.get(pi) else { return };
        let mut close = false;
        let poster = self.posters.get(p);

        egui::Panel::right("details")
            .default_size(360.0)
            .resizable(true)
            .show(ui, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if let Some(icon) = &chan.icon {
                            ui.add(
                                egui::Image::new(icon.as_str())
                                    .fit_to_exact_size(vec2(28.0, 28.0))
                                    .corner_radius(4),
                            );
                        }
                        ui.label(RichText::new(&chan.name).strong().color(pal::MUTED));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.button("✕").clicked() {
                                close = true;
                            }
                        });
                    });
                    ui.add_space(6.0);
                    match pick_visual(ui.ctx(), &p.icons, &poster) {
                        Visual::Poster(uri) => {
                            ui.vertical_centered(|ui| {
                                ui.add(egui::Image::new(uri).max_width(200.0).corner_radius(6));
                            });
                            ui.add_space(6.0);
                        }
                        Visual::Still(uri) => {
                            ui.add(egui::Image::new(uri).max_width(ui.available_width()).corner_radius(6));
                            ui.add_space(6.0);
                        }
                        Visual::Loading => {
                            ui.spinner();
                        }
                        Visual::None => {}
                    }
                    ui.label(RichText::new(&p.title).size(20.0).strong().color(pal::TEXT));
                    if !p.sub_title.is_empty() {
                        ui.label(RichText::new(&p.sub_title).italics().color(pal::MUTED));
                    }
                    ui.add_space(4.0);
                    let now = Local::now().timestamp();
                    let mut when = format!(
                        "{}  ·  {} – {}  ·  {}",
                        format_day(local_date(p.start)),
                        hm(p.start),
                        hm(p.stop),
                        duration(p.stop - p.start)
                    );
                    if p.start <= now && now < p.stop {
                        when.push_str("  ·  ● EN DIRECT");
                    }
                    ui.label(RichText::new(when).monospace().color(pal::MUTED));
                    let mut tags = Vec::new();
                    if !p.category.is_empty() {
                        tags.push(p.category.clone());
                    }
                    if let Some(ep) = format_episode(&p.episode) {
                        tags.push(ep);
                    }
                    if !p.rating.is_empty() {
                        tags.push(p.rating.clone());
                    }
                    if !tags.is_empty() {
                        ui.label(
                            RichText::new(tags.join("  ·  ")).color(category_color(&p.category)),
                        );
                    }
                    if p.start <= now && now < p.stop {
                        let frac = (now - p.start) as f32 / (p.stop - p.start) as f32;
                        ui.add(egui::ProgressBar::new(frac).desired_height(4.0));
                    }
                    if let Some(meta) = movie_meta(p) {
                        ui.label(RichText::new(meta).color(pal::MUTED));
                    }
                    ui.add_space(8.0);
                    if !p.desc.is_empty() {
                        ui.label(RichText::new(&p.desc).color(pal::TEXT));
                    }
                    credits_full(ui, p);
                    if !p.review.is_empty() {
                        ui.add_space(8.0);
                        ui.label(RichText::new("Critique").strong().color(pal::MUTED));
                        ui.label(RichText::new(&p.review).italics().color(pal::TEXT));
                    }
                });
            });
        if close {
            self.selected = None;
        }
    }

    fn hidden_channels_window(&mut self, ui: &mut Ui) {
        if !self.hidden_window {
            return;
        }
        let Some(epg) = &self.epg else { return };
        let mut open = true;
        let mut changes: Vec<(String, bool)> = Vec::new();
        let mut show_all = false;
        egui::Window::new("Chaînes masquées")
            .open(&mut open)
            .default_size(vec2(340.0, 520.0))
            .collapsible(false)
            .show(ui.ctx(), |ui| {
                ui.label(RichText::new("Décochez les chaînes que vous ne voulez pas voir.").color(pal::MUTED));
                ui.label(
                    RichText::new(format!("{} chaîne(s) masquée(s), enregistrées dans :", self.hidden.len()))
                        .small()
                        .color(pal::MUTED),
                );
                ui.label(RichText::new(hidden_path().display().to_string()).small().monospace().color(pal::FAINT));
                ui.horizontal(|ui| {
                    ui.checkbox(&mut self.only_hidden, "Seulement les masquées");
                    if ui
                        .add_enabled(!self.hidden.is_empty(), egui::Button::new("📋 Copier la liste"))
                        .on_hover_text("Copie les noms des chaînes masquées (une par ligne)")
                        .clicked()
                    {
                        let names: Vec<&str> = epg
                            .channels
                            .iter()
                            .filter(|c| self.hidden.contains(&c.id))
                            .map(|c| c.name.as_str())
                            .collect();
                        ui.ctx().copy_text(names.join("\n"));
                    }
                });
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.hidden_filter)
                            .hint_text("Filtrer…")
                            .desired_width(180.0),
                    );
                    if ui.add_enabled(!self.hidden.is_empty(), egui::Button::new("Tout afficher")).clicked() {
                        show_all = true;
                    }
                });
                ui.separator();
                let filter = self.hidden_filter.trim().to_lowercase();
                egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                    for c in &epg.channels {
                        if c.adult {
                            continue;
                        }
                        if !filter.is_empty() && !c.name.to_lowercase().contains(&filter) {
                            continue;
                        }
                        if self.only_hidden && !self.hidden.contains(&c.id) {
                            continue;
                        }
                        let mut visible = !self.hidden.contains(&c.id);
                        if ui.checkbox(&mut visible, &c.name).changed() {
                            changes.push((c.id.clone(), !visible));
                        }
                    }
                });
            });
        if show_all {
            self.hidden.clear();
            save_hidden(&self.hidden);
        }
        for (id, hide) in changes {
            self.set_hidden(&id, hide);
        }
        self.hidden_window = open;
    }

    fn timeline(&mut self, ui: &mut Ui) {
        let rect = ui.available_rect_before_wrap();
        let resp = ui.allocate_rect(rect, Sense::click_and_drag());
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, pal::BG);

        let Some(epg) = &self.epg else {
            let msg = match (&self.error, self.loading.is_some()) {
                (Some(e), _) => format!("⚠ {e}"),
                (None, true) => "Chargement du guide TV…".to_string(),
                (None, false) => String::new(),
            };
            painter.text(
                rect.center(),
                Align2::CENTER_CENTER,
                msg,
                FontId::proportional(18.0),
                pal::MUTED,
            );
            return;
        };

        let rows = self.visible_channels();
        let grid = Rect::from_min_max(pos2(rect.left() + CHAN_W, rect.top() + HEADER_H), rect.max);
        let ds = self.day_start();
        let day_end = self.view_end();
        let now = Local::now().timestamp();

        // --- Zoom (Ctrl + molette) autour du pointeur, slider autour du centre.
        let pointer = ui.input(|i| i.pointer.hover_pos());
        if resp.hovered() {
            let zoom = ui.input(|i| i.zoom_delta());
            if zoom != 1.0 {
                self.ppm = (self.ppm * zoom).clamp(MIN_PPM, MAX_PPM);
            }
        }
        // La taille du texte (zoom de l'interface) ne change pas la largeur
        // de la timeline à l'écran : on compense en points par minute.
        let ppm = self.ppm / ui.ctx().zoom_factor();
        if ppm != self.last_ppm {
            let anchor = pointer
                .filter(|p| grid.contains(*p))
                .map_or(grid.width() / 2.0, |p| p.x - grid.left());
            let minutes = (self.scroll.x + anchor) / self.last_ppm;
            self.scroll.x = minutes * ppm - anchor;
            self.last_ppm = ppm;
        }

        // --- Défilement : molette, Maj + molette, glisser.
        if resp.hovered() {
            let (mut delta, shift) = ui.input(|i| (i.smooth_scroll_delta(), i.modifiers.shift));
            if shift && delta.x == 0.0 {
                delta = vec2(delta.y, 0.0);
            }
            self.scroll -= delta;
        }
        if resp.dragged() {
            self.scroll -= resp.drag_delta();
            ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
        }
        if ui.memory(|m| m.focused().is_none()) {
            ui.input(|i| {
                let step = 30.0 * ppm;
                if i.key_pressed(Key::ArrowRight) {
                    self.scroll.x += step;
                }
                if i.key_pressed(Key::ArrowLeft) {
                    self.scroll.x -= step;
                }
                if i.key_pressed(Key::ArrowDown) {
                    self.scroll.y += ROW_H;
                }
                if i.key_pressed(Key::ArrowUp) {
                    self.scroll.y -= ROW_H;
                }
                if i.key_pressed(Key::PageDown) {
                    self.scroll.y += grid.height() - ROW_H;
                }
                if i.key_pressed(Key::PageUp) {
                    self.scroll.y -= grid.height() - ROW_H;
                }
            });
        }
        if let Some(m) = self.jump.take() {
            self.scroll.x = match m {
                Moment::Now => {
                    let today_start = day_start(Local::now().date_naive());
                    (now - today_start) as f32 / 60.0 * ppm - grid.width() * 0.25
                }
                // Un quart d'heure de marge avant l'heure visée.
                // Avec « Films en soirée », la vue démarre au début de la fenêtre (20h00).
                Moment::Evening if self.evening_movies => {
                    (EVENING_FROM.0 * 60 + EVENING_FROM.1) as f32 * ppm
                }
                Moment::Evening => (21.0 * 60.0 - 15.0) * ppm,
                Moment::LateEvening => (23.0 * 60.0 - 15.0) * ppm,
            };
        }
        let content_w = (day_end - ds) as f32 / 60.0 * ppm;
        let content_h = rows.len() as f32 * ROW_H;
        self.scroll.x = self.scroll.x.clamp(0.0, (content_w - grid.width()).max(0.0));
        self.scroll.y = self.scroll.y.clamp(0.0, (content_h - grid.height()).max(0.0));

        let x_of = |t: i64| grid.left() + (t - ds) as f32 / 60.0 * ppm - self.scroll.x;
        let t_of = |x: f32| ds + (((x - grid.left() + self.scroll.x) / ppm) * 60.0) as i64;
        let t_from = t_of(grid.left());
        let t_to = t_of(grid.right()) + 60;
        let first_row = (self.scroll.y / ROW_H).floor().max(0.0) as usize;
        let last_row = (((self.scroll.y + grid.height()) / ROW_H).ceil() as usize).min(rows.len());
        let row_top = |r: usize| grid.top() + r as f32 * ROW_H - self.scroll.y;

        let tick = tick_minutes(ppm);
        let search = self.prog_search.trim().to_lowercase();

        // --- Grille des programmes
        let gp = painter.with_clip_rect(grid);
        for r in first_row..last_row {
            if r % 2 == 1 {
                let y = row_top(r);
                gp.rect_filled(
                    Rect::from_min_max(pos2(grid.left(), y), pos2(grid.right(), y + ROW_H)),
                    0.0,
                    pal::ROW_ALT,
                );
            }
        }
        let mut t = t_from - (t_from - ds).rem_euclid(tick * 60);
        while t <= t_to {
            let x = x_of(t);
            gp.vline(x, grid.y_range(), Stroke::new(1.0, pal::LINE.gamma_multiply(0.6)));
            t += tick * 60;
        }

        let mut hovered: Option<(usize, usize, Rect)> = None;
        for r in first_row..last_row {
            let ci = rows[r];
            let chan = &epg.channels[ci];
            let y = row_top(r);
            let first = chan.first_ending_after(t_from.max(ds));
            for (k, p) in chan.programmes[first..].iter().enumerate() {
                if p.start >= t_to.min(day_end) {
                    break;
                }
                let pi = first + k;
                let x0 = x_of(p.start.max(ds));
                let x1 = x_of(p.stop.min(day_end));
                let block = Rect::from_min_max(pos2(x0 + 2.0, y + 5.0), pos2(x1 - 2.0, y + ROW_H - 5.0));
                if block.width() < 1.0 {
                    continue;
                }
                let is_hover = pointer.is_some_and(|ptr| grid.contains(ptr) && block.contains(ptr));
                if is_hover {
                    hovered = Some((ci, pi, block));
                }
                let state = BlockState {
                    live: p.start <= now && now < p.stop,
                    past: p.stop <= now,
                    hover: is_hover,
                    selected: self.selected == Some((ci, pi)),
                    matched: !search.is_empty() && matches_search(p, &search),
                    dimmed: (!search.is_empty() && !matches_search(p, &search))
                        || (self.evening_movies && !p.is_movie()),
                };
                // Miniature d'affiche pour les films assez larges à l'écran.
                let thumb = if self.show_thumbs && p.is_movie() && block.width() >= 110.0 {
                    let candidates = match self.posters.get(p) {
                        Poster::Found(url) => vec![url],
                        Poster::Unavailable => p.icons.clone(),
                    };
                    self.thumbs.get(&candidates)
                } else {
                    None
                };
                draw_block(&gp, block, grid.left(), p, state, thumb.as_ref());
            }
        }

        // --- Repères de soirée (21h, 23h) en pointillés
        let marks: Vec<(i64, f32)> = EVENING_MARKS
            .iter()
            .map(|&h| at_hour(self.day, h))
            .map(|t| (t, x_of(t)))
            .filter(|&(_, x)| x >= grid.left() && x <= grid.right())
            .collect();
        for &(_, x) in &marks {
            gp.extend(egui::Shape::dashed_line(
                &[pos2(x, grid.top()), pos2(x, grid.bottom())],
                Stroke::new(1.5, pal::MARK),
                6.0,
                5.0,
            ));
        }

        // --- Ligne « maintenant »
        if (ds..day_end).contains(&now) {
            let x = x_of(now);
            if x >= grid.left() && x <= grid.right() {
                painter
                    .with_clip_rect(Rect::from_min_max(pos2(grid.left(), rect.top()), rect.max))
                    .vline(x, grid.top()..=grid.bottom(), Stroke::new(1.5, pal::NOW));
            }
        }

        // --- Colonne des chaînes
        // Sous le nom : le programme en cours, ou celui du début de la vue
        // si « maintenant » est hors champ (ex. soirée).
        let now_x = x_of(now);
        let ref_time = if now_x >= grid.left() && now_x <= grid.right() {
            now
        } else {
            t_of(grid.left() + 15.0 * ppm)
        };
        let col = Rect::from_min_max(pos2(rect.left(), grid.top()), pos2(grid.left(), rect.bottom()));
        let cp = painter.with_clip_rect(col);
        cp.rect_filled(col, 0.0, pal::PANEL);
        let mut hide_request: Option<usize> = None;
        for r in first_row..last_row {
            let chan = &epg.channels[rows[r]];
            let y = row_top(r);
            let row = Rect::from_min_max(pos2(col.left(), y), pos2(col.right(), y + ROW_H));
            draw_channel_cell(ui, &cp, row, r + 1, chan, ref_time);
            // Bouton « masquer » au survol de la cellule.
            if pointer.is_some_and(|ptr| col.contains(ptr) && row.contains(ptr)) {
                let btn = Rect::from_center_size(pos2(row.right() - 18.0, row.top() + 16.0), vec2(22.0, 22.0));
                let over = pointer.is_some_and(|ptr| btn.contains(ptr));
                cp.rect_filled(btn, 5.0, if over { pal::BLOCK_HOVER } else { pal::PANEL });
                cp.text(btn.center(), Align2::CENTER_CENTER, "✕", FontId::proportional(13.0),
                    if over { pal::NOW } else { pal::MUTED });
                if over {
                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                    if resp.clicked() {
                        hide_request = Some(rows[r]);
                    }
                }
            }
        }
        painter.vline(col.right(), col.y_range(), Stroke::new(1.0, pal::LINE));

        // --- En-tête horaire
        let header = Rect::from_min_max(rect.min, pos2(rect.right(), grid.top()));
        painter.rect_filled(header, 0.0, pal::PANEL);
        painter.text(
            pos2(rect.left() + 16.0, header.center().y),
            Align2::LEFT_CENTER,
            "CHAÎNE",
            FontId::monospace(11.0),
            pal::MUTED,
        );
        painter.vline(col.right(), header.y_range(), Stroke::new(1.0, pal::LINE));
        let hp = painter.with_clip_rect(Rect::from_min_max(pos2(grid.left(), rect.top()), pos2(rect.right(), grid.top())));
        let mut t = t_from - (t_from - ds).rem_euclid(tick * 60);
        while t <= t_to {
            let x = x_of(t);
            hp.vline(x, header.y_range(), Stroke::new(1.0, pal::LINE));
            let strong = (t - ds) % 3600 == 0;
            let label = if t > ds && local(t).hour() == 0 && local(t).minute() == 0 {
                format_day(local_date(t))
            } else {
                hm(t)
            };
            hp.text(
                pos2(x + 8.0, header.center().y),
                Align2::LEFT_CENTER,
                label,
                FontId::monospace(if strong { 13.0 } else { 12.0 }),
                if strong { pal::TEXT } else { pal::MUTED },
            );
            t += tick * 60;
        }
        for &(t, x) in &marks {
            let pill = Rect::from_center_size(pos2(x, header.center().y), vec2(42.0, 20.0));
            hp.rect_filled(pill, 5.0, pal::PANEL);
            hp.rect_stroke(pill, 5.0, Stroke::new(1.0, pal::MARK), StrokeKind::Inside);
            hp.text(pill.center(), Align2::CENTER_CENTER, format!("{}h", local(t).hour()), FontId::monospace(12.0), pal::MARK);
        }
        if (ds..day_end).contains(&now) {
            let x = x_of(now);
            if x >= grid.left() - 30.0 && x <= grid.right() + 30.0 {
                let pill = Rect::from_center_size(pos2(x, header.center().y), vec2(50.0, 20.0));
                hp.rect_filled(pill, 5.0, pal::NOW);
                hp.text(pill.center(), Align2::CENTER_CENTER, hm(now), FontId::monospace(12.0), pal::BG);
            }
        }
        painter.hline(rect.x_range(), header.bottom(), Stroke::new(1.0, pal::LINE));

        // --- Barres de défilement (indicatives)
        if content_w > grid.width() {
            let w = grid.width() * grid.width() / content_w;
            let x = grid.left() + (grid.width() - w) * self.scroll.x / (content_w - grid.width());
            painter.rect_filled(
                Rect::from_min_size(pos2(x, rect.bottom() - 5.0), vec2(w, 4.0)),
                2.0,
                pal::FAINT,
            );
        }
        if content_h > grid.height() {
            let h = (grid.height() * grid.height() / content_h).max(20.0);
            let y = grid.top() + (grid.height() - h) * self.scroll.y / (content_h - grid.height());
            painter.rect_filled(
                Rect::from_min_size(pos2(rect.right() - 5.0, y), vec2(4.0, h)),
                2.0,
                pal::FAINT,
            );
        }

        if rows.is_empty() {
            painter.text(
                grid.center(),
                Align2::CENTER_CENTER,
                "Aucune chaîne ne correspond aux filtres.",
                FontId::proportional(16.0),
                pal::MUTED,
            );
        }

        // --- Masquage d'une chaîne (bouton ✕ ou clic droit)
        if let Some(ci) = hide_request {
            let id = epg.channels[ci].id.clone();
            self.set_hidden(&id, true);
            return;
        }
        if resp.secondary_clicked() {
            self.context_channel = pointer
                .filter(|p| p.y >= grid.top())
                .map(|p| ((p.y - grid.top() + self.scroll.y) / ROW_H) as usize)
                .and_then(|r| rows.get(r).copied());
        }
        let mut context_hide = None;
        if let Some(ci) = self.context_channel {
            let name = epg.channels[ci].name.clone();
            resp.context_menu(|ui| {
                if ui.button(format!("Masquer « {name} »")).clicked() {
                    context_hide = Some(ci);
                    ui.close();
                }
            });
        }
        if let Some(ci) = context_hide {
            let id = epg.channels[ci].id.clone();
            self.set_hidden(&id, true);
            return;
        }
        let epg = self.epg.as_ref().unwrap();

        // --- Survol / clic
        if let Some((ci, pi, _)) = hovered.filter(|_| !pointer.is_some_and(|p| col.contains(p))) {
            if !resp.dragged() {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            if resp.clicked() {
                self.selected = Some((ci, pi));
            }
            let chan = &epg.channels[ci];
            let p = &chan.programmes[pi];
            let poster = self.posters.get(p);
            resp.on_hover_ui_at_pointer(|ui| programme_tooltip(ui, &chan.name, p, &poster));
        }

        // Rafraîchit la ligne « maintenant » régulièrement.
        ui.ctx().request_repaint_after(std::time::Duration::from_secs(20));
    }
}

impl eframe::App for EpgApp {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.poll_loading();
        self.posters.poll();
        self.thumbs.poll();

        // Enregistre zoom et taille du texte une fois le réglage terminé.
        let current = (self.ppm, ui.ctx().zoom_factor());
        if current != self.saved_settings && !ui.input(|i| i.pointer.any_down()) {
            Settings { ppm: current.0, text: current.1 }.save();
            self.saved_settings = current;
        }

        egui::Panel::top("toolbar")
            .frame(egui::Frame::new().fill(pal::PANEL).inner_margin(egui::Margin::symmetric(14, 10)))
            .show(ui, |ui| self.toolbar(ui));

        egui::Panel::bottom("status")
            .frame(egui::Frame::new().fill(pal::PANEL).inner_margin(egui::Margin::symmetric(14, 4)))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let txt = match &self.epg {
                        Some(epg) => {
                            let age = epg
                                .fetched
                                .elapsed()
                                .map(|d| format!("mis à jour il y a {}", duration(d.as_secs() as i64)))
                                .unwrap_or_default();
                            format!(
                                "{} chaînes affichées sur {}  ·  source : xmltvfr.fr  ·  {}",
                                self.visible_channels().len(),
                                epg.channels.len(),
                                age
                            )
                        }
                        None => "Chargement…".into(),
                    };
                    ui.label(RichText::new(txt).small().color(pal::MUTED));
                    if self.posters.enabled() {
                        ui.label(RichText::new("·  jaquettes : TMDB").small().color(pal::MUTED));
                    } else {
                        ui.label(RichText::new("·  jaquettes : ajoutez une clé TMDB dans ~/.epgtv/tmdb_key.txt").small().color(pal::FAINT));
                    }
                    if let (Some(err), Some(_)) = (&self.error, &self.epg) {
                        ui.label(RichText::new(format!("⚠ {err}")).small().color(pal::NOW));
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(
                            RichText::new("Glisser / molette pour naviguer · Maj + molette : horizontal · Ctrl + molette : zoom")
                                .small()
                                .color(pal::FAINT),
                        );
                    });
                });
            });

        self.details_panel(ui);
        self.hidden_channels_window(ui);

        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(pal::BG))
            .show(ui, |ui| self.timeline(ui));
    }
}

// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct BlockState {
    live: bool,
    past: bool,
    hover: bool,
    selected: bool,
    matched: bool,
    dimmed: bool,
}

fn draw_block(
    p: &egui::Painter,
    block: Rect,
    grid_left: f32,
    prog: &Programme,
    s: BlockState,
    thumb: Option<&Thumb>,
) {
    let fill = if s.live {
        pal::LIVE
    } else if s.hover {
        pal::BLOCK_HOVER
    } else {
        pal::BLOCK
    };
    let stroke = if s.selected {
        Stroke::new(1.5, pal::SELECTED)
    } else if s.matched {
        Stroke::new(1.5, pal::MATCH)
    } else if s.live {
        Stroke::new(1.0, pal::LIVE_STROKE)
    } else {
        Stroke::new(1.0, pal::BLOCK_STROKE)
    };
    let fade: f32 = if s.dimmed { 0.35 } else { 1.0 };
    p.rect_filled(block, 6.0, fill.gamma_multiply(fade.max(0.6)));
    p.rect_stroke(block, 6.0, stroke, StrokeKind::Inside);

    let accent = category_color(&prog.category);
    if accent != pal::MUTED && block.width() > 8.0 {
        let bar = Rect::from_min_size(block.min + vec2(1.0, 6.0), vec2(3.0, block.height() - 12.0));
        p.rect_filled(bar, 1.5, accent.gamma_multiply(0.85 * fade));
    }

    // Le texte reste visible même si le début du bloc est hors champ.
    let mut text_left = block.left().max(grid_left + 2.0) + 10.0;

    if let Some(t) = thumb {
        let h = block.height() - 8.0;
        let w = h * if t.poster { 2.0 / 3.0 } else { 4.0 / 3.0 };
        // Seulement s'il reste de la place pour le texte à côté.
        if block.right() - text_left - w > 60.0 {
            let r = Rect::from_min_size(pos2(text_left - 4.0, block.top() + 4.0), vec2(w, h));
            let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
            let tint = Color32::WHITE.gamma_multiply(if s.dimmed { 0.35 } else { 1.0 });
            p.add(egui::epaint::RectShape::filled(r, 4.0, tint).with_texture(t.texture.id(), uv));
            text_left = r.right() + 8.0;
        }
    }
    let mut avail = block.right() - text_left - 8.0;
    if avail < 14.0 {
        return;
    }
    let text_col = if s.past { pal::MUTED } else { pal::TEXT };
    let time_col = if s.past { pal::FAINT } else { pal::MUTED };

    if s.live && avail > 40.0 {
        let badge = if avail > 190.0 { "● EN DIRECT" } else { "●" };
        let r = p.text(
            pos2(block.right() - 10.0, block.top() + 15.0),
            Align2::RIGHT_CENTER,
            badge,
            FontId::monospace(10.0),
            pal::NOW.gamma_multiply(fade),
        );
        avail -= r.width() + 8.0;
    }
    // Bloc étroit : seule l'heure de début est affichée.
    let time = if avail >= 104.0 {
        format!("{} – {}", hm(prog.start), hm(prog.stop))
    } else {
        hm(prog.start)
    };
    let g = truncated(p, time, FontId::monospace(11.5), time_col.gamma_multiply(fade), avail);
    p.galley(pos2(text_left, block.top() + 8.0), g, time_col);

    let avail = block.right() - text_left - 8.0;
    let title_font = FontId::proportional(14.0);
    let g = truncated(p, prog.title.clone(), title_font, text_col.gamma_multiply(fade), avail);
    p.galley(pos2(text_left, block.top() + 27.0), g, text_col);
}

fn draw_channel_cell(ui: &Ui, p: &egui::Painter, row: Rect, number: usize, chan: &Channel, now: i64) {
    p.hline(row.x_range(), row.bottom(), Stroke::new(1.0, pal::LINE.gamma_multiply(0.7)));
    p.text(
        pos2(row.left() + 30.0, row.center().y),
        Align2::RIGHT_CENTER,
        number.to_string(),
        FontId::monospace(12.0),
        pal::MUTED,
    );
    let logo = Rect::from_center_size(pos2(row.left() + 62.0, row.center().y), vec2(42.0, 42.0));
    p.rect_filled(logo, 8.0, Color32::from_rgb(0x22, 0x27, 0x31));
    if let Some(icon) = &chan.icon {
        if ui.is_rect_visible(logo) {
            egui::Image::new(icon.as_str())
                .fit_to_exact_size(logo.size())
                .corner_radius(8)
                .paint_at(ui, logo.shrink(3.0));
        }
    }
    let x = logo.right() + 12.0;
    let avail = row.right() - x - 10.0;
    let name = truncated(p, chan.name.clone(), FontId::proportional(14.5), pal::TEXT, avail);
    p.galley(pos2(x, row.top() + 13.0), name, pal::TEXT);
    let (sub, col) = match chan.current(now) {
        Some(cur) => (cur.title.clone(), pal::MUTED),
        None if chan.programmes.is_empty() => ("Aucune information".to_string(), pal::FAINT),
        None => ("—".to_string(), pal::FAINT),
    };
    let sub = truncated(p, sub, FontId::proportional(12.0), col, avail);
    p.galley(pos2(x, row.top() + 34.0), sub, col);
}

fn truncated(p: &egui::Painter, text: String, font: FontId, color: Color32, width: f32) -> std::sync::Arc<egui::Galley> {
    let mut job = LayoutJob::single_section(text, TextFormat::simple(font, color));
    job.wrap = TextWrapping {
        max_width: width.max(1.0),
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    p.layout_job(job)
}

fn matches_search(p: &Programme, needle: &str) -> bool {
    p.title.to_lowercase().contains(needle) || p.sub_title.to_lowercase().contains(needle)
}

fn category_color(cat: &str) -> Color32 {
    let c = cat.to_lowercase();
    if c.contains("film") {
        Color32::from_rgb(0xf0, 0xa8, 0x48)
    } else if c.contains("dessin") || c.contains("animation") || c.contains("jeunesse") || c.contains("enfant") {
        Color32::from_rgb(0xe8, 0x7d, 0xc4)
    } else if c.contains("série") || c.contains("serie") {
        Color32::from_rgb(0xa5, 0x8c, 0xf0)
    } else if c.contains("sport") || c.contains("football") || c.contains("rugby") || c.contains("tennis") || c.contains("automobilisme") || c.contains("cyclisme") {
        Color32::from_rgb(0x5f, 0xcf, 0x8a)
    } else if c.contains("journal") || c.contains("info") || c.contains("météo") {
        Color32::from_rgb(0x5c, 0xa8, 0xf0)
    } else if c.contains("documentaire") {
        Color32::from_rgb(0x4f, 0xc9, 0xc0)
    } else if c.contains("divertissement") || c.contains("jeu") || c.contains("téléréalité") {
        Color32::from_rgb(0xf0, 0xd0, 0x5a)
    } else {
        pal::MUTED
    }
}

fn tick_minutes(ppm: f32) -> i64 {
    match ppm {
        x if x >= 8.0 => 15,
        x if x >= 2.5 => 30,
        _ => 60,
    }
}

fn day_start(d: NaiveDate) -> i64 {
    let naive = d.and_hms_opt(0, 0, 0).unwrap();
    Local
        .from_local_datetime(&naive)
        .earliest()
        .map_or_else(|| naive.and_utc().timestamp(), |dt| dt.timestamp())
}

fn at_hour(d: NaiveDate, h: u32) -> i64 {
    let naive = d.and_hms_opt(h, 0, 0).unwrap();
    Local
        .from_local_datetime(&naive)
        .earliest()
        .map_or_else(|| naive.and_utc().timestamp(), |dt| dt.timestamp())
}

fn local(t: i64) -> chrono::DateTime<Local> {
    Local.timestamp_opt(t, 0).single().unwrap_or_else(Local::now)
}

fn local_date(t: i64) -> NaiveDate {
    local(t).date_naive()
}

fn hm(t: i64) -> String {
    let d = local(t);
    format!("{:02}:{:02}", d.hour(), d.minute())
}

fn duration(secs: i64) -> String {
    let m = secs / 60;
    match (m / 60, m % 60) {
        (0, m) => format!("{m} min"),
        (h, 0) if h < 48 => format!("{h} h"),
        (h, m) if h < 48 => format!("{h} h {m:02}"),
        (h, _) => format!("{} j", h / 24),
    }
}

fn format_day(d: NaiveDate) -> String {
    const DAYS: [&str; 7] = ["lun.", "mar.", "mer.", "jeu.", "ven.", "sam.", "dim."];
    const MONTHS: [&str; 12] = [
        "janv.", "févr.", "mars", "avr.", "mai", "juin", "juil.", "août", "sept.", "oct.", "nov.", "déc.",
    ];
    format!(
        "{} {} {}",
        DAYS[d.weekday().num_days_from_monday() as usize],
        d.day(),
        MONTHS[d.month0() as usize]
    )
}

/// `xmltv_ns` : « saison.épisode.partie », numérotés à partir de 0.
fn format_episode(ns: &str) -> Option<String> {
    let mut parts = ns.split('.');
    let num = |s: Option<&str>| {
        s.and_then(|s| s.split('/').next())
            .and_then(|s| s.trim().parse::<u32>().ok())
            .map(|n| n + 1)
    };
    let season = num(parts.next());
    let episode = num(parts.next());
    match (season, episode) {
        (Some(s), Some(e)) => Some(format!("Saison {s}, épisode {e}")),
        (None, Some(e)) => Some(format!("Épisode {e}")),
        (Some(s), None) => Some(format!("Saison {s}")),
        _ => None,
    }
}

fn toggle(ui: &mut Ui, on: &mut bool, label: &str) -> egui::Response {
    let size = vec2(32.0, 18.0);
    let (rect, mut resp) = ui.allocate_exact_size(size, Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let t = ui.ctx().animate_bool_responsive(resp.id, *on);
    let bg = if *on { pal::LIVE_STROKE } else { Color32::from_rgb(0x3a, 0x41, 0x4f) };
    ui.painter().rect_filled(rect, 9.0, bg);
    let cx = egui::lerp(rect.left() + 9.0..=rect.right() - 9.0, t);
    ui.painter().circle_filled(Pos2::new(cx, rect.center().y), 6.5, Color32::WHITE);
    let l = ui.add(egui::Label::new(label).sense(Sense::click()));
    if l.clicked() {
        *on = !*on;
    }
    resp | l
}

fn hidden_path() -> PathBuf {
    epg::app_dir().join("chaines_masquees.txt")
}

/// Une chaîne masquée par ligne (identifiant XMLTV, ex. `TF1.fr`).
fn load_hidden() -> HashSet<String> {
    std::fs::read_to_string(hidden_path())
        .map(|s| {
            s.lines()
                .map(str::trim)
                .filter(|l| !l.is_empty() && !l.starts_with('#'))
                .map(String::from)
                .collect()
        })
        .unwrap_or_default()
}

fn save_hidden(hidden: &HashSet<String>) {
    let path = hidden_path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let mut ids: Vec<&String> = hidden.iter().collect();
    ids.sort();
    let mut out = String::from("# Chaînes masquées par epgtv (une par ligne)\n");
    for id in ids {
        out.push_str(id);
        out.push('\n');
    }
    let _ = std::fs::write(path, out);
}

struct Settings {
    ppm: f32,
    text: f32,
}

impl Settings {
    fn path() -> PathBuf {
        hidden_path().with_file_name("reglages.txt")
    }

    fn load() -> Self {
        let mut s = Settings { ppm: 4.4, text: 1.0 };
        if let Ok(content) = std::fs::read_to_string(Self::path()) {
            for line in content.lines() {
                let Some((k, v)) = line.split_once('=') else { continue };
                let Ok(v) = v.trim().parse::<f32>() else { continue };
                match k.trim() {
                    "zoom" => s.ppm = v.clamp(MIN_PPM, MAX_PPM),
                    "texte" => s.text = v.clamp(MIN_TEXT, MAX_TEXT),
                    _ => {}
                }
            }
        }
        s
    }

    fn save(&self) {
        let path = Self::path();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(path, format!("zoom={:.3}\ntexte={:.2}\n", self.ppm, self.text));
    }
}

// --- Fiche programme : images et distribution ------------------------------

enum Visual {
    /// Affiche (jaquette) verticale.
    Poster(String),
    /// Photo horizontale.
    Still(String),
    Loading,
    None,
}

/// Choisit l'image à montrer : l'affiche verticale si le guide en fournit une,
/// sinon la plus grande photo. Les images sont chargées à la demande (et mises en cache).
fn pick_visual(ctx: &egui::Context, icons: &[String], poster: &Poster) -> Visual {
    // Affiche TMDB (si configurée), une fois l'image chargée.
    if let Poster::Found(uri) = poster {
        let poll = ctx.try_load_texture(uri, egui::TextureOptions::LINEAR, egui::SizeHint::default());
        if let Ok(egui::load::TexturePoll::Ready { .. }) = poll {
            return Visual::Poster(uri.clone());
        }
    }
    let mut pending = false;
    let mut best_still: Option<(&String, f32)> = None;
    for uri in icons {
        match ctx.try_load_texture(uri, egui::TextureOptions::LINEAR, egui::SizeHint::default()) {
            Ok(egui::load::TexturePoll::Ready { texture }) => {
                let s = texture.size;
                if s.y > s.x * 1.1 {
                    return Visual::Poster(uri.clone());
                }
                if best_still.is_none_or(|(_, w)| s.x > w) {
                    best_still = Some((uri, s.x));
                }
            }
            Ok(egui::load::TexturePoll::Pending { .. }) => pending = true,
            Err(_) => {}
        }
    }
    match best_still {
        Some((uri, _)) => Visual::Still(uri.clone()),
        None if pending => Visual::Loading,
        None => Visual::None,
    }
}

/// « 1975 · Allemagne · ★ 3/5 »
fn movie_meta(p: &Programme) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    if !p.year.is_empty() {
        parts.push(p.year.clone());
    }
    if !p.country.is_empty() {
        parts.push(p.country.clone());
    }
    if !p.star_rating.is_empty() {
        parts.push(format!("★ {}", p.star_rating));
    }
    (!parts.is_empty()).then(|| parts.join("  ·  "))
}

fn label_line(ui: &mut Ui, label: &str, value: String) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        ui.label(RichText::new(label).color(pal::MUTED));
        ui.label(RichText::new(value).color(pal::TEXT));
    });
}

/// Distribution résumée (infobulle).
fn credits_short(ui: &mut Ui, p: &Programme) {
    if !p.directors.is_empty() {
        label_line(ui, "Réalisation :", p.directors.join(", "));
    }
    if !p.presenters.is_empty() {
        label_line(ui, "Présenté par :", p.presenters.join(", "));
    }
    let actors: Vec<&str> = p.actors().collect();
    if !actors.is_empty() {
        let mut list = actors.iter().take(5).copied().collect::<Vec<_>>().join(", ");
        if actors.len() > 5 {
            list.push_str(", …");
        }
        label_line(ui, "Avec :", list);
    }
}

/// Distribution complète, avec les rôles (panneau de détails).
fn credits_full(ui: &mut Ui, p: &Programme) {
    if p.directors.is_empty() && p.presenters.is_empty() && p.writers.is_empty() && p.cast.is_empty() {
        return;
    }
    ui.add_space(8.0);
    ui.label(RichText::new("Distribution").strong().color(pal::MUTED));
    if !p.directors.is_empty() {
        label_line(ui, "Réalisation :", p.directors.join(", "));
    }
    if !p.writers.is_empty() {
        label_line(ui, "Scénario :", p.writers.join(", "));
    }
    if !p.presenters.is_empty() {
        label_line(ui, "Présenté par :", p.presenters.join(", "));
    }
    if !p.cast.is_empty() {
        egui::Grid::new("cast").num_columns(2).spacing(vec2(12.0, 2.0)).show(ui, |ui| {
            for (name, role) in &p.cast {
                ui.label(RichText::new(name).color(pal::TEXT));
                ui.label(RichText::new(role).color(pal::MUTED));
                ui.end_row();
            }
        });
    }
}

fn programme_tooltip(ui: &mut Ui, channel: &str, p: &Programme, poster: &Poster) {
    const TEXT_W: f32 = 320.0;
    let text = |ui: &mut Ui| {
        ui.set_max_width(TEXT_W);
        ui.label(RichText::new(&p.title).strong().size(15.0));
        if !p.sub_title.is_empty() {
            ui.label(RichText::new(&p.sub_title).italics());
        }
        ui.label(
            RichText::new(format!(
                "{}  ·  {} – {}  ·  {}",
                channel,
                hm(p.start),
                hm(p.stop),
                duration(p.stop - p.start)
            ))
            .monospace()
            .color(pal::MUTED),
        );
        if !p.category.is_empty() {
            ui.label(RichText::new(&p.category).color(category_color(&p.category)));
        }
        if let Some(meta) = movie_meta(p) {
            ui.label(RichText::new(meta).color(pal::MUTED));
        }
        credits_short(ui, p);
        if !p.desc.is_empty() {
            let mut d: String = p.desc.chars().take(280).collect();
            if d.len() < p.desc.len() {
                d.push('…');
            }
            ui.add_space(2.0);
            ui.label(d);
        }
    };

    // Jaquette uniquement pour les films et téléfilms.
    let visual = if p.is_movie() { pick_visual(ui.ctx(), &p.icons, poster) } else { Visual::None };
    match visual {
        Visual::Poster(uri) => {
            ui.horizontal_top(|ui| {
                ui.add(egui::Image::new(uri).fit_to_exact_size(vec2(120.0, 180.0)).corner_radius(6));
                ui.vertical(text);
            });
        }
        Visual::Still(uri) => {
            ui.set_max_width(TEXT_W);
            ui.add(egui::Image::new(uri).max_width(TEXT_W).max_height(180.0).corner_radius(6));
            text(ui);
        }
        Visual::Loading => {
            ui.set_max_width(TEXT_W);
            ui.spinner();
            text(ui);
        }
        Visual::None => text(ui),
    }
}

/// Début de soirée et fin de la fenêtre « films en soirée ».
const EVENING_FROM: (u32, u32) = (20, 0);

/// La chaîne diffuse-t-elle un film qui commence entre 20h00 et minuit ce jour-là ?
fn has_evening_movie(c: &Channel, day: NaiveDate) -> bool {
    let from = at_hour(day, EVENING_FROM.0) + EVENING_FROM.1 as i64 * 60;
    let to = day_start(day.succ_opt().unwrap_or(day));
    c.programmes_between(from, to)
        .any(|p| p.is_movie() && p.start >= from && p.start < to)
}
