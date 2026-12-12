//! egui application shell: top bar (connection + port picker), battery row,
//! tabs Наушники / Тумблеры / События / Инфо. Dark theme, rounded corners,
//! teal accent; battery colors green > 50, yellow > 20, red <= 20.
//!
//! egui/eframe 0.38 API: `App::logic` (no UI) + `App::ui` (root ui),
//! `egui::Panel::top(...).show(ui, ...)`, `CornerRadius::same(u8)`.

use std::{
    collections::HashMap,
    sync::{
        mpsc,
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

use eframe::egui;

use crate::{
    codec,
    ports::{self, PortEntry},
    session::{self, Core, DeviceState, FrameLog, LogLevel, Session, TaskKind, UiEvent},
    tables,
};

const ACCENT: egui::Color32 = egui::Color32::from_rgb(45, 212, 191);
/// Panel background; doubles as the "on-accent" text color (10.1:1 on ACCENT).
const PANEL: egui::Color32 = egui::Color32::from_rgb(16, 18, 24);
/// Faint background (faint_bg_color); hover fill for pills.
const FAINT: egui::Color32 = egui::Color32::from_rgb(32, 36, 45);
/// Hover text on FAINT (13.6:1).
const NEAR_WHITE: egui::Color32 = egui::Color32::from_rgb(238, 240, 244);
const GREEN: egui::Color32 = egui::Color32::from_rgb(76, 175, 80);
const YELLOW: egui::Color32 = egui::Color32::from_rgb(255, 193, 7);
const RED: egui::Color32 = egui::Color32::from_rgb(244, 67, 54);
/// Muted text: 6.7:1 on PANEL, 5.6:1 on FAINT (WCAG AA body text).
const DIM: egui::Color32 = egui::Color32::from_rgb(150, 155, 165);
const BLUE: egui::Color32 = egui::Color32::from_rgb(100, 181, 246);
const RX_GREEN: egui::Color32 = egui::Color32::from_rgb(160, 220, 140);
/// Info lines of the event log (10.6:1 on PANEL).
const INFO_TEXT: egui::Color32 = egui::Color32::from_rgb(190, 195, 203);
/// Button text color: 5.0:1 on gray(60) button background (WCAG AA body text).
const BUTTON_TEXT: egui::Color32 = egui::Color32::from_rgb(170, 175, 185);
/// Disabled pill text (muted; the add_enabled painter fade dims it further).
const DISABLED_TEXT: egui::Color32 = egui::Color32::from_rgb(112, 116, 124);

/// Pill-shaped selectable widget (tab / combo popup item / toggle) with explicit
/// per-state colors. Replaces `Ui::selectable_label`, whose selected state
/// paints `visuals.selection.bg_fill` (accent) behind light widget text
/// (egui 0.38 theme/default_style.rs: CLASS_SELECTED overrides bg_fill but
/// keeps the fg_stroke-derived text color) → ~1:1 contrast. Every state
/// here meets WCAG AA (≥ 4.5:1); the dark "on-accent" foreground follows
/// egui_native_look's convention:
///   selected → ACCENT fill + PANEL text    (10.1:1)
///   hovered  → FAINT fill + NEAR_WHITE text (13.6:1)
///   idle     → no fill + DIM text           (6.7:1 on PANEL)
///   disabled → no fill + DISABLED_TEXT (call site wraps in `Ui::add_enabled`;
///             the painter fade + gray text make the busy state visible, #5)
/// If `tooltip` is Some, attaches a hover hint (#9). Draws an ACCENT focus ring
/// when Tab-focused: `Sense::click()` is focusable in egui 0.38, so custom
/// pills take part in the built-in Tab traversal (context.rs create_widget →
/// `interested_in_focus`) (#11).
fn pill(
    ui: &mut egui::Ui,
    selected: bool,
    text: &str,
    tooltip: Option<&str>,
) -> egui::Response {
    let font_id = ui.style().text_styles[&egui::TextStyle::Body].clone();
    // lay out once with placeholder cells; final color applied at paint time
    let galley =
        ui.painter()
            .layout_no_wrap(text.to_owned(), font_id, egui::Color32::PLACEHOLDER);
    let pad = egui::vec2(12.0, 6.0);
    let (rect, response) = ui.allocate_at_least(galley.size() + pad * 2.0, egui::Sense::click());
    let enabled = ui.is_enabled();
    let (bg, fg) = if !enabled {
        (egui::Color32::TRANSPARENT, DISABLED_TEXT)
    } else if selected {
        (ACCENT, PANEL)
    } else if response.hovered() {
        (FAINT, NEAR_WHITE)
    } else {
        (egui::Color32::TRANSPARENT, DIM)
    };
    if bg != egui::Color32::TRANSPARENT {
        ui.painter().rect(
            rect,
            ui.visuals().widgets.noninteractive.corner_radius,
            bg,
            egui::Stroke::NONE,
            egui::StrokeKind::Middle,
        );
    }
    if enabled && response.has_focus() {
        // visible keyboard focus indicator (#11)
        ui.painter().rect_stroke(
            rect.expand(2.0),
            ui.visuals().widgets.noninteractive.corner_radius,
            egui::Stroke::new(2.0, ACCENT),
            egui::StrokeKind::Outside,
        );
    }
    ui.painter()
        .galley_with_override_text_color(rect.min + pad, galley, fg);
    let mut response = response;
    if let Some(t) = tooltip {
        response = response.on_hover_text(t);
    }
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, enabled, selected, text)
    });
    response
}

#[derive(PartialEq, Clone, Copy, Debug)]
enum Tab {
    Buds,
    Events,
    Info,
}

pub struct BudApp {
    state: Arc<Mutex<DeviceState>>,
    session: Option<Session>,
    inbox_tx: mpsc::Sender<UiEvent>,
    inbox_rx: mpsc::Receiver<UiEvent>,

    port_text: String,
    port_options: Vec<PortEntry>,

    log: Vec<(String, LogLevel, String)>,

    // mirrored controls (pending = write in flight, not yet read back;
    // with pending == None the mirror always follows the device state, so a
    // rejected or lost write rolls back by itself on the next frame — #1)
    anc_choice: u8,
    anc_pending: Option<u32>,
    eq_choice: u8,
    eq_pending: Option<u8>,
    spatial_pending: Option<bool>,
    switch_pending: HashMap<u8, bool>,
    // Watchdog (hole c): timestamps paired with each pending flag; a write
    // whose TaskDone never arrives is cleared after STALE_PENDING so the
    // mirrors resume following the device instead of freezing.
    anc_pending_at: Option<Instant>,
    eq_pending_at: Option<Instant>,
    spatial_pending_at: Option<Instant>,
    switch_pending_at: HashMap<u8, Instant>,
    // batch 2: find-buds toggle, auto-off timer, bass sliders, high volume,
    // spatial-mode radios — same pending/watchdog/mirror pattern as above.
    spatial_mode_sel: u8,
    spatial_mode_pending: Option<u8>,
    spatial_mode_pending_at: Option<Instant>,
    find_buds_on: bool,
    find_buds_pending: Option<bool>,
    find_buds_pending_at: Option<Instant>,
    auto_off_sel: u8,
    auto_off_pending: Option<u8>,
    auto_off_pending_at: Option<Instant>,
    high_vol_pending: Option<bool>,
    high_vol_pending_at: Option<Instant>,
    bass_levels: [i8; 3],
    bass_pending: Option<(u8, i8)>,
    bass_pending_at: Option<Instant>,
    // batch 3: gesture editor (local edits until «Сохранить жесты»), custom
    // EQ editor — same pending/watchdog/mirror pattern as above.
    gestures_edit: Vec<(u8, u8, u8, u8)>,
    gestures_dirty: bool,
    gestures_pending: Option<bool>,
    gestures_pending_at: Option<Instant>,
    custom_eq_sel: Option<usize>, // index into st.custom_eqs loaded into the editor
    custom_eq_name: String,
    custom_eq_bands: [i8; 6], // gains for 62/250/1k/4k/8k/16k Hz
    custom_eq_pending: Option<bool>,
    custom_eq_pending_at: Option<Instant>,

    show_danger_dialog: bool,
    show_danger: bool,

    tab: Tab,
    connect_error: Option<String>,
    auto_connect: bool,
    events_autoscroll: bool,
    frame_log_autoscroll: bool,
}

/// Vertical fader — egui 0.38 has no vertical slider, so this compact
/// graphic-EQ column is drawn manually: allocate_rect + interact; press/drag
/// maps pointer y → value (top = +6 dB, bottom = -6 dB, integer steps).
/// Returns `true` on drag release so the caller can commit the write; a plain
/// click only sets the value locally. `enabled=false` draws but ignores input.
fn vertical_fader(ui: &mut egui::Ui, value: &mut i8, label: &str, enabled: bool) -> bool {
    const W: f32 = 26.0;
    const H: f32 = 96.0;
    const PAD: f32 = 7.0;
    let rect = egui::Rect::from_min_size(ui.cursor().min, egui::vec2(W, H));
    let response = ui.allocate_rect(rect, egui::Sense::drag());
    if enabled && (response.dragged() || response.clicked()) {
        if let Some(pointer) = response.interact_pointer_pos() {
            let travel = rect.height() - 2.0 * PAD;
            let t = ((rect.bottom() - PAD - pointer.y) / travel).clamp(0.0, 1.0);
            *value = (t * 12.0 - 6.0).round() as i8;
        }
    }
    let painter = ui.painter_at(rect);
    let cx = rect.center().x;
    let top = rect.top() + PAD;
    let bottom = rect.bottom() - PAD;
    let mid_y = (top + bottom) / 2.0; // 0 dB line
    painter.rect_filled(
        egui::Rect::from_center_size(egui::pos2(cx, mid_y), egui::vec2(3.0, bottom - top)),
        egui::CornerRadius::same(2),
        egui::Color32::from_gray(72),
    );
    painter.line_segment(
        [egui::pos2(cx - 5.0, mid_y), egui::pos2(cx + 5.0, mid_y)],
        egui::Stroke::new(1.0, egui::Color32::from_gray(120)),
    );
    let t = (*value as f32 + 6.0) / 12.0;
    let yv = bottom - t * (bottom - top);
    painter.rect_filled(
        egui::Rect::from_min_max(
            egui::pos2(cx - 1.5, yv.min(mid_y)),
            egui::pos2(cx + 1.5, yv.max(mid_y)),
        ),
        egui::CornerRadius::same(1),
        ACCENT,
    );
    painter.circle_filled(egui::pos2(cx, yv), 5.5, egui::Color32::WHITE);
    let released = response.drag_stopped();
    response.on_hover_text(format!("{label}: {value:+} дБ"));
    released
}

/// Watchdog budget (hole c): worst-case write task ≈ 8.3 s (three 2 s request
/// timeouts + 0.3 s sleep + readback); beyond this TaskDone was lost.
const STALE_PENDING: Duration = Duration::from_secs(10);

/// Pure predicate, unit-testable: has `since` grown older than `timeout`?
fn pending_stale(since: Option<Instant>, now: Instant, timeout: Duration) -> bool {
    since
        .map(|s| now.saturating_duration_since(s) > timeout)
        .unwrap_or(false)
}

impl BudApp {
    pub fn new(cc: &eframe::CreationContext<'_>, initial_port: Option<String>) -> Self {
        // dark theme, rounded corners, teal accent
        cc.egui_ctx.set_theme(egui::Theme::Dark);
        let mut visuals = egui::Visuals::dark();
        visuals.panel_fill = PANEL;
        visuals.window_fill = egui::Color32::from_rgb(24, 27, 34);
        visuals.faint_bg_color = FAINT;
        visuals.extreme_bg_color = egui::Color32::from_rgb(10, 11, 14);
        visuals.selection.bg_fill = ACCENT;
        visuals.selection.stroke.color = ACCENT;
        visuals.hyperlink_color = ACCENT;
        visuals.warn_fg_color = YELLOW;
        visuals.window_corner_radius = egui::CornerRadius::same(10);
        let cr = egui::CornerRadius::same(8);
        visuals.widgets.noninteractive.corner_radius = cr;
        visuals.widgets.inactive.corner_radius = cr;
        visuals.widgets.hovered.corner_radius = cr;
        visuals.widgets.active.corner_radius = cr;
        visuals.widgets.open.corner_radius = cr;
        // #2: port TextEdit visible at idle (fill lighter than panel + border)
        visuals.text_edit_bg_color = Some(FAINT);
        // #3: standard buttons into the design language — lifted fill,
        // visible 1px border, palette-toned text (5.0:1 on gray(60))
        visuals.widgets.inactive.weak_bg_fill = egui::Color32::from_gray(60);
        visuals.widgets.inactive.bg_stroke =
            egui::Stroke::new(1.0, egui::Color32::from_gray(76));
        visuals.widgets.inactive.fg_stroke = egui::Stroke::new(1.0, BUTTON_TEXT);
        cc.egui_ctx.set_visuals_of(egui::Theme::Dark, visuals);
        cc.egui_ctx.style_mut_of(egui::Theme::Dark, |style| {
            style.spacing.item_spacing = egui::vec2(8.0, 6.0);
            style.spacing.button_padding = egui::vec2(10.0, 5.0);
        });

        let (inbox_tx, inbox_rx) = mpsc::channel();
        let port_options = ports::list_ports();
        // auto-suggest: BT SPP ports sort first; --port overrides
        let auto_connect = initial_port.is_some();
        let port_text = initial_port.unwrap_or_else(|| {
            port_options
                .first()
                .map(|p| p.port.clone())
                .unwrap_or_else(|| "COM4".to_string())
        });
        BudApp {
            state: Arc::new(Mutex::new(DeviceState::default())),
            session: None,
            inbox_tx,
            inbox_rx,
            port_text,
            port_options,
            log: Vec::new(),
            anc_choice: 0x01,
            anc_pending: None,
            eq_choice: 0,
            eq_pending: None,
            spatial_pending: None,
            switch_pending: HashMap::new(),
            anc_pending_at: None,
            eq_pending_at: None,
            spatial_pending_at: None,
            switch_pending_at: HashMap::new(),
            spatial_mode_sel: 0,
            spatial_mode_pending: None,
            spatial_mode_pending_at: None,
            find_buds_on: false,
            find_buds_pending: None,
            find_buds_pending_at: None,
            auto_off_sel: 15,
            auto_off_pending: None,
            auto_off_pending_at: None,
            high_vol_pending: None,
            high_vol_pending_at: None,
            bass_levels: [0; 3],
            bass_pending: None,
            bass_pending_at: None,
            gestures_edit: Vec::new(),
            gestures_dirty: false,
            gestures_pending: None,
            gestures_pending_at: None,
            custom_eq_sel: None,
            custom_eq_name: String::new(),
            custom_eq_bands: [0; 6],
            custom_eq_pending: None,
            custom_eq_pending_at: None,
            show_danger_dialog: false,
            show_danger: false,
            tab: Tab::Buds,
            connect_error: None,
            auto_connect,
            events_autoscroll: true,
            frame_log_autoscroll: true,
        }
    }

    // ---- event plumbing -------------------------------------------------

    fn handle_event(&mut self, ev: UiEvent) {
        match ev {
            UiEvent::Log { level, text } => self.push_log(level, &text),
            UiEvent::Connected => {
                self.connect_error = None;
                if let Some(s) = &self.session {
                    let core = Arc::clone(&s.core);
                    let tx = self.inbox_tx.clone();
                    std::thread::spawn(move || session::task_init(core, tx));
                }
            }
            UiEvent::Disconnected { reason } => {
                eprintln!("[budgui] disconnected: {reason}");
                self.connect_error = Some(format!("{reason}\n{}", session::TRANSPORT_HINT));
                self.teardown_session();
            }
            UiEvent::InitFailed { message } => {
                eprintln!("[budgui] init failed: {message}");
                self.connect_error = Some(format!("{message}\n{}", session::TRANSPORT_HINT));
                self.teardown_session();
            }
            UiEvent::TaskDone(kind) => match kind {
                TaskKind::Anc => {
                    eprintln!("[budgui] TaskDone Anc — pending снят");
                    self.anc_pending = None;
                    self.anc_pending_at = None;
                }
                TaskKind::Eq => {
                    eprintln!("[budgui] TaskDone Eq — pending снят");
                    self.eq_pending = None;
                    self.eq_pending_at = None;
                }
                TaskKind::Switch(id) => {
                    eprintln!("[budgui] TaskDone Switch 0x{id:02X} — pending снят");
                    self.switch_pending.remove(&id);
                    self.switch_pending_at.remove(&id);
                }
                TaskKind::Spatial => {
                    eprintln!("[budgui] TaskDone Spatial — pending снят");
                    self.spatial_pending = None;
                    self.spatial_pending_at = None;
                }
                TaskKind::FindBuds => {
                    eprintln!("[budgui] TaskDone FindBuds — pending снят");
                    if let Some(target) = self.find_buds_pending.take() {
                        self.find_buds_on = target;
                    }
                    self.find_buds_pending_at = None;
                }
                TaskKind::AutoOff => {
                    eprintln!("[budgui] TaskDone AutoOff — pending снят");
                    self.auto_off_pending = None;
                    self.auto_off_pending_at = None;
                }
                TaskKind::Bass => {
                    eprintln!("[budgui] TaskDone Bass — pending снят");
                    self.bass_pending = None;
                    self.bass_pending_at = None;
                }
                TaskKind::HighVol => {
                    eprintln!("[budgui] TaskDone HighVol — pending снят");
                    self.high_vol_pending = None;
                    self.high_vol_pending_at = None;
                }
                TaskKind::SpatialMode => {
                    eprintln!("[budgui] TaskDone SpatialMode — pending снят");
                    self.spatial_mode_pending = None;
                    self.spatial_mode_pending_at = None;
                }
                TaskKind::Gestures => {
                    eprintln!("[budgui] TaskDone Gestures — pending снят");
                    self.gestures_pending = None;
                    self.gestures_pending_at = None;
                    // the task verified the write against 0x0108 — the mirror
                    // may now follow the (verified) device table again
                    self.gestures_dirty = false;
                }
                TaskKind::CustomEq => {
                    eprintln!("[budgui] TaskDone CustomEq — pending снят");
                    self.custom_eq_pending = None;
                    self.custom_eq_pending_at = None;
                    // the task re-read 0x0122 — an index selection is stale
                    self.custom_eq_sel = None;
                }
                TaskKind::Init | TaskKind::Refresh => {}
            },
        }
    }

    fn push_log(&mut self, level: LogLevel, text: &str) {
        let t = chrono::Local::now().format("%H:%M:%S").to_string();
        self.log.push((t, level, text.to_string()));
        if self.log.len() > 500 {
            let drop = self.log.len() - 500;
            self.log.drain(..drop);
        }
    }

    fn teardown_session(&mut self) {
        if let Some(mut s) = self.session.take() {
            s.shutdown();
        }
        self.clear_device_state();
    }

    fn clear_device_state(&mut self) {
        {
            let mut st = self.state.lock().unwrap();
            st.battery.clear();
            st.wear.clear();
            st.anc_mask = None;
            st.eq_id = None;
            st.spatial_type = None;
            st.auto_off = None;
            st.high_vol = None;
            st.bass_bands = None;
            st.use_time.clear();
            st.switches.clear();
            st.product_id = None;
            st.bitmap.clear();
            st.offered_codes.clear();
            st.firmware.clear();
            st.firmware_raw = String::new();
            st.gestures.clear();
            st.custom_eqs.clear();
            st.notes.clear();
            st.error = None;
            st.anc_error = None;
            st.eq_error = None;
            st.init_step = String::new();
            st.busy = false;
        }
        self.anc_pending = None;
        self.anc_pending_at = None;
        self.eq_pending = None;
        self.eq_pending_at = None;
        self.spatial_pending = None;
        self.spatial_pending_at = None;
        self.switch_pending.clear();
        self.switch_pending_at.clear();
        self.spatial_mode_sel = 0;
        self.spatial_mode_pending = None;
        self.spatial_mode_pending_at = None;
        self.find_buds_on = false;
        self.find_buds_pending = None;
        self.find_buds_pending_at = None;
        self.auto_off_sel = 15;
        self.auto_off_pending = None;
        self.auto_off_pending_at = None;
        self.high_vol_pending = None;
        self.high_vol_pending_at = None;
        self.bass_levels = [0; 3];
        self.bass_pending = None;
        self.bass_pending_at = None;
        self.gestures_edit.clear();
        self.gestures_dirty = false;
        self.gestures_pending = None;
        self.gestures_pending_at = None;
        self.custom_eq_sel = None;
        self.custom_eq_name = String::new();
        self.custom_eq_bands = [0; 6];
        self.custom_eq_pending = None;
        self.custom_eq_pending_at = None;
    }

    /// Spawns a session task; returns false when the session is gone — the
    /// caller must then NOT set a pending flag (hole a: otherwise the flag
    /// sticks forever and the mirror freezes while the status text keeps
    /// following the device).
    fn spawn_task<F>(&self, f: F) -> bool
    where
        F: FnOnce(Arc<Core>, mpsc::Sender<UiEvent>) + Send + 'static,
    {
        if let Some(s) = &self.session {
            let core = Arc::clone(&s.core);
            let tx = self.inbox_tx.clone();
            std::thread::spawn(move || f(core, tx));
            true
        } else {
            eprintln!("[budgui] spawn_task пропущен: сессия закрыта");
            false
        }
    }

    /// Mirrors always follow the device when no write is pending: if a write
    /// was rejected (e.g. 0x0E «сначала наденьте наушник») or timed out, the
    /// control snaps back to the device value on the next frame. `radio_value`
    /// mutates before the click guard, so this self-correction is what makes
    /// rejected writes visible (design review #1).
    fn sync_mirrors(&mut self, st: &DeviceState) {
        let anc = st.anc_mask.map(|m| m as u8); // realme ANC masks fit in u8
        // frozen = a write is actually in flight (is_some); is_none() here once
        // inverted the rule and froze the mirror at its initial value.
        follow_device(&mut self.anc_choice, self.anc_pending.is_some(), anc);
        follow_device(&mut self.eq_choice, self.eq_pending.is_some(), st.eq_id);
        follow_device(
            &mut self.spatial_mode_sel,
            self.spatial_mode_pending.is_some(),
            st.spatial_type,
        );
        follow_device(
            &mut self.auto_off_sel,
            self.auto_off_pending.is_some(),
            st.auto_off,
        );
        // bass sliders: follow the device per band while no write is pending
        for i in 0..3 {
            let band = (i + 1) as u8;
            let frozen = self.bass_pending.map_or(false, |(pb, _)| pb == band);
            if !frozen {
                if let Some(dev) = st
                    .bass_bands
                    .as_ref()
                    .and_then(|b| b.iter().find(|(bd, _)| *bd == band))
                    .map(|(_, l)| *l)
                {
                    self.bass_levels[i] = dev;
                }
            }
        }
        // gestures: follow the device table while no write is pending and the
        // user has no local edits («Сохранить жесты» / «Отмена» manage this).
        if self.gestures_pending.is_none() && !self.gestures_dirty {
            self.gestures_edit = st.gestures.clone();
        }
    }

    /// Watchdog (hole c): if a write's TaskDone never arrives (lost event,
    /// dead thread, spawn skipped in a race), the pending flag would freeze
    /// the mirror forever. Clear it after STALE_PENDING and say so in the log.
    fn watchdog(&mut self) {
        let now = Instant::now();
        if pending_stale(self.anc_pending_at, now, STALE_PENDING) {
            eprintln!(
                "[budgui] watchdog: ANC pending завис >{} с — сброшен",
                STALE_PENDING.as_secs()
            );
            self.push_log(
                LogLevel::Warn,
                "ANC: зависшая запись сброшена (нет подтверждения от сессии)",
            );
            self.anc_pending = None;
            self.anc_pending_at = None;
        }
        if pending_stale(self.eq_pending_at, now, STALE_PENDING) {
            eprintln!(
                "[budgui] watchdog: EQ pending завис >{} с — сброшен",
                STALE_PENDING.as_secs()
            );
            self.push_log(
                LogLevel::Warn,
                "Эквалайзер: зависшая запись сброшена (нет подтверждения от сессии)",
            );
            self.eq_pending = None;
            self.eq_pending_at = None;
        }
        if pending_stale(self.spatial_pending_at, now, STALE_PENDING) {
            eprintln!(
                "[budgui] watchdog: Spatial pending завис >{} с — сброшен",
                STALE_PENDING.as_secs()
            );
            self.push_log(
                LogLevel::Warn,
                "3D-звук: зависшая запись сброшена (нет подтверждения от сессии)",
            );
            self.spatial_pending = None;
            self.spatial_pending_at = None;
        }
        if pending_stale(self.find_buds_pending_at, now, STALE_PENDING) {
            eprintln!(
                "[budgui] watchdog: FindBuds pending завис >{} с — сброшен",
                STALE_PENDING.as_secs()
            );
            self.push_log(
                LogLevel::Warn,
                "Поиск наушников: зависшая запись сброшена (нет подтверждения от сессии)",
            );
            self.find_buds_pending = None;
            self.find_buds_pending_at = None;
        }
        if pending_stale(self.auto_off_pending_at, now, STALE_PENDING) {
            eprintln!(
                "[budgui] watchdog: AutoOff pending завис >{} с — сброшен",
                STALE_PENDING.as_secs()
            );
            self.push_log(
                LogLevel::Warn,
                "Автоотключение: зависшая запись сброшена (нет подтверждения от сессии)",
            );
            self.auto_off_pending = None;
            self.auto_off_pending_at = None;
        }
        if pending_stale(self.bass_pending_at, now, STALE_PENDING) {
            eprintln!(
                "[budgui] watchdog: Bass pending завис >{} с — сброшен",
                STALE_PENDING.as_secs()
            );
            self.push_log(
                LogLevel::Warn,
                "Бас: зависшая запись сброшена (нет подтверждения от сессии)",
            );
            self.bass_pending = None;
            self.bass_pending_at = None;
        }
        if pending_stale(self.high_vol_pending_at, now, STALE_PENDING) {
            eprintln!(
                "[budgui] watchdog: HighVol pending завис >{} с — сброшен",
                STALE_PENDING.as_secs()
            );
            self.push_log(
                LogLevel::Warn,
                "Высокая громкость: зависшая запись сброшена (нет подтверждения от сессии)",
            );
            self.high_vol_pending = None;
            self.high_vol_pending_at = None;
        }
        if pending_stale(self.spatial_mode_pending_at, now, STALE_PENDING) {
            eprintln!(
                "[budgui] watchdog: SpatialMode pending завис >{} с — сброшен",
                STALE_PENDING.as_secs()
            );
            self.push_log(
                LogLevel::Warn,
                "3D-звук (режимы): зависшая запись сброшена (нет подтверждения от сессии)",
            );
            self.spatial_mode_pending = None;
            self.spatial_mode_pending_at = None;
        }
        if pending_stale(self.gestures_pending_at, now, STALE_PENDING) {
            eprintln!(
                "[budgui] watchdog: Gestures pending завис >{} с — сброшен",
                STALE_PENDING.as_secs()
            );
            self.push_log(
                LogLevel::Warn,
                "Жесты: зависшая запись сброшена (нет подтверждения от сессии)",
            );
            self.gestures_pending = None;
            self.gestures_pending_at = None;
        }
        if pending_stale(self.custom_eq_pending_at, now, STALE_PENDING) {
            eprintln!(
                "[budgui] watchdog: CustomEq pending завис >{} с — сброшен",
                STALE_PENDING.as_secs()
            );
            self.push_log(
                LogLevel::Warn,
                "Свой EQ: зависшая запись сброшена (нет подтверждения от сессии)",
            );
            self.custom_eq_pending = None;
            self.custom_eq_pending_at = None;
        }
        let stale: Vec<u8> = self
            .switch_pending_at
            .iter()
            .filter(|(_, at)| pending_stale(Some(**at), now, STALE_PENDING))
            .map(|(&id, _)| id)
            .collect();
        for id in stale {
            eprintln!(
                "[budgui] watchdog: switch 0x{id:02X} pending завис >{} с — сброшен",
                STALE_PENDING.as_secs()
            );
            self.push_log(
                LogLevel::Warn,
                &format!("тумблер 0x{id:02X}: зависшая запись сброшена (нет подтверждения от сессии)"),
            );
            self.switch_pending.remove(&id);
            self.switch_pending_at.remove(&id);
        }
    }

    // ---- connection ------------------------------------------------------

    fn do_connect(&mut self) {
        let port = self.port_text.trim().to_string();
        if port.is_empty() {
            self.connect_error = Some("Укажите порт (например COM4 или /dev/rfcomm0)".into());
            return;
        }
        match Session::connect(&port, Arc::clone(&self.state), self.inbox_tx.clone()) {
            Ok(s) => {
                eprintln!("[budgui] порт {port} открыт");
                self.session = Some(s);
                self.connect_error = None;
                // Hole b: stale pending flags from a previous session era
                // would block mirror follow forever in the new session.
                self.anc_pending = None;
                self.anc_pending_at = None;
                self.eq_pending = None;
                self.eq_pending_at = None;
                self.spatial_pending = None;
                self.spatial_pending_at = None;
                self.switch_pending.clear();
                self.switch_pending_at.clear();
                self.spatial_mode_pending = None;
                self.spatial_mode_pending_at = None;
                self.find_buds_pending = None;
                self.find_buds_pending_at = None;
                self.find_buds_on = false;
                self.auto_off_pending = None;
                self.auto_off_pending_at = None;
                self.high_vol_pending = None;
                self.high_vol_pending_at = None;
                self.bass_pending = None;
                self.bass_pending_at = None;
                self.gestures_pending = None;
                self.gestures_pending_at = None;
                self.gestures_dirty = false;
                self.custom_eq_pending = None;
                self.custom_eq_pending_at = None;
            }
            Err(e) => {
                eprintln!("[budgui] не удалось открыть {port}: {e}");
                self.connect_error = Some(format!("{e}\n{}", session::TRANSPORT_HINT));
            }
        }
    }

    fn do_disconnect(&mut self) {
        self.teardown_session();
        self.push_log(LogLevel::Info, "отключено пользователем");
    }

    // ---- top bar ---------------------------------------------------------

    fn top_bar(&mut self, ui: &mut egui::Ui, st: &DeviceState) {
        let (dot, status) = if !st.connected {
            (DIM, "Отключено".to_string())
        } else if st.busy {
            let step = if st.init_step.is_empty() {
                String::new()
            } else {
                format!(": {}", st.init_step)
            };
            (YELLOW, format!("Занят{step}…"))
        } else {
            let model = st.product_id.and_then(tables::model_name).unwrap_or("наушники");
            (GREEN, format!("Подключено: {model}"))
        };
        let (rect, _) = ui.allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::hover());
        ui.painter().circle_filled(rect.center(), 5.0, dot);
        ui.label(status.as_str());
        ui.add_space(10.0);

        ui.label("Порт:");
        let display = self
            .port_options
            .iter()
            .find(|p| p.port == self.port_text)
            .map(|p| p.display.clone())
            .unwrap_or_else(|| self.port_text.clone());
        let shown: &str = if display.is_empty() {
            "(выберите)"
        } else {
            display.as_str()
        };
        egui::ComboBox::from_id_salt("port_combo")
            .selected_text(shown)
            .show_ui(ui, |ui| {
                for p in &self.port_options {
                    let mut label = p.display.clone();
                    if p.bluetooth {
                        label.push_str(" · BT");
                    }
                    // the popup closes on any click (ComboBox default CloseOnClick)
                    if pill(ui, self.port_text == p.port, &label, None).clicked() {
                        self.port_text = p.port.clone();
                    }
                }
            });
        if ui
            .button("⟳")
            .on_hover_text("Обновить список портов")
            .clicked()
        {
            self.port_options = ports::list_ports();
        }
        ui.add(
            egui::TextEdit::singleline(&mut self.port_text)
                .desired_width(130.0)
                .hint_text("COM4 / /dev/rfcomm0"),
        );

        ui.add_space(10.0);
        if st.connected {
            if ui.button("Отключить").clicked() {
                self.do_disconnect();
            }
        } else if ui
            .add(
                egui::Button::new("Подключить")
                    .stroke(egui::Stroke::new(1.5, ACCENT)),
            )
            .clicked()
        {
            self.do_connect();
        }

        if let Some(err) = &self.connect_error {
            ui.add_space(4.0);
            ui.colored_label(RED, err.as_str());
        }
    }

    // ---- battery row -----------------------------------------------------

    fn battery_bar(&mut self, ui: &mut egui::Ui, st: &DeviceState) {
        ui.horizontal_wrapped(|ui| {
            ui.label(egui::RichText::new("Заряд:").color(DIM));
            self.battery_widget(ui, "L", st.battery_part(1));
            ui.add_space(12.0);
            self.battery_widget(ui, "R", st.battery_part(2));
            ui.add_space(12.0);
            self.battery_widget(ui, "Кейс", st.battery_part(3));
        });
    }

    fn battery_widget(&mut self, ui: &mut egui::Ui, label: &str, level: Option<(u8, bool)>) {
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(label).strong());
            let (rect, _) = ui.allocate_exact_size(egui::vec2(36.0, 16.0), egui::Sense::hover());
            let (color, lvl) = match level {
                Some((l, _)) if l > 50 => (GREEN, Some(l)),
                Some((l, _)) if l > 20 => (YELLOW, Some(l)),
                Some((l, _)) => (RED, Some(l)),
                None => (DIM, None),
            };
            let p = ui.painter();
            // body outline
            let body = egui::Rect::from_min_size(rect.min, egui::vec2(26.0, 13.0));
            p.rect_stroke(
                body,
                egui::CornerRadius::same(3),
                egui::Stroke::new(1.5, color),
                egui::StrokeKind::Outside,
            );
            // terminal nub
            let nub = egui::Rect::from_min_size(
                egui::pos2(body.max.x + 1.5, body.center().y - 3.0),
                egui::vec2(3.0, 6.0),
            );
            p.rect_filled(nub, egui::CornerRadius::same(1), color);
            // level fill
            if let Some(l) = lvl {
                let frac = (l as f32 / 100.0).clamp(0.06, 1.0);
                let fill = egui::Rect::from_min_size(
                    body.min + egui::vec2(2.0, 2.0),
                    egui::vec2((body.width() - 4.0) * frac, body.height() - 4.0),
                );
                p.rect_filled(fill, egui::CornerRadius::same(2), color);
                if level.map(|(_, c)| c).unwrap_or(false) {
                    // charging bolt
                    let c = body.center();
                    let bolt = vec![
                        c + egui::vec2(1.5, -4.0),
                        c + egui::vec2(-2.5, 0.5),
                        c + egui::vec2(0.0, 0.5),
                        c + egui::vec2(-1.5, 4.0),
                        c + egui::vec2(2.5, -0.5),
                        c + egui::vec2(0.0, -0.5),
                    ];
                    p.add(egui::Shape::convex_polygon(
                        bolt,
                        egui::Color32::from_rgb(16, 18, 24),
                        egui::Stroke::NONE,
                    ));
                }
            }
            match lvl {
                Some(l) => ui.label(egui::RichText::new(format!("{l}%")).color(color).strong()),
                None => ui.label(egui::RichText::new("—").color(DIM)),
            }
        });
    }

    // ---- tabs -------------------------------------------------------------

    fn tab_buds(&mut self, ui: &mut egui::Ui, st: &DeviceState) {
        if !st.connected {
            ui.colored_label(DIM, "Подключитесь к наушникам, чтобы управлять ими.");
            return;
        }
        if st.busy && !st.init_step.is_empty() {
            ui.colored_label(YELLOW, format!("… {}", st.init_step));
            ui.add_space(4.0);
        }

        // ANC
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.heading("Шумоподавление (ANC)");
                let cur = match st.anc_mask {
                    Some(m) => format!("· текущий режим: {}", tables::anc_name(m)),
                    None => "· режим неизвестен".to_string(),
                };
                ui.label(egui::RichText::new(cur).color(DIM).small());
                if !st.wear.is_empty() && !session::buds_in_ears(st) {
                    ui.label(
                        egui::RichText::new(
                            "· Наушники не в ушах — смена ANC будет отклонена прошивкой",
                        )
                        .color(YELLOW)
                        .small(),
                    );
                }
                if self.anc_pending.is_some() {
                    ui.label(egui::RichText::new("· запись…").color(DIM).small());
                }
            });
            ui.add_space(2.0);
            ui.add_enabled(!st.busy && self.anc_pending.is_none(), |ui: &mut egui::Ui| {
                ui.horizontal_wrapped(|ui| {
                    for &(mask, name) in &tables::ANC_MODES {
                        let resp = ui.radio_value(&mut self.anc_choice, mask, name);
                        if resp.clicked()
                            && self.anc_pending.is_none()
                            && !st.busy
                            && st.anc_mask != Some(mask as u32)
                            && self
                                .spawn_task(move |core, tx| session::task_set_anc(core, tx, mask))
                        {
                            // pending is set only if the task actually spawned
                            // (hole a): a click landing while the session is
                            // gone must not stick.
                            self.anc_pending = Some(mask as u32);
                            self.anc_pending_at = Some(Instant::now());
                            eprintln!("[budgui] ANC pending: mask 0x{mask:02X}");
                        }
                    }
                })
                .response
            })
            .on_disabled_hover_text("Операция выполняется… дождитесь завершения");
            if let Some(err) = &st.anc_error {
                ui.colored_label(RED, err.as_str());
            }
        });
        ui.add_space(8.0);

        // EQ
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.heading("Эквалайзер");
                let cur = match st.eq_id {
                Some(id) => {
                    // custom-EQ ids resolve to their name, built-ins via eq_name
                    let name = st
                        .custom_eqs
                        .iter()
                        .find(|e| e.eq_id == id)
                        .map(|e| e.name.clone())
                        .unwrap_or_else(|| tables::eq_name(id));
                    format!("· текущий: {name}")
                }
                    None => "· неизвестен".to_string(),
                };
                ui.label(egui::RichText::new(cur).color(DIM).small());
                if self.eq_pending.is_some() {
                    ui.label(egui::RichText::new("· запись…").color(DIM).small());
                }
            });
            ui.add_space(2.0);
            ui.add_enabled(!st.busy && self.eq_pending.is_none(), |ui: &mut egui::Ui| {
                ui.horizontal_wrapped(|ui| {
                    for &(id, name) in &tables::EQ_PRESETS {
                        let resp = ui.radio_value(&mut self.eq_choice, id, name);
                        if resp.clicked()
                            && self.eq_pending.is_none()
                            && !st.busy
                            && st.eq_id != Some(id)
                            && self.spawn_task(move |core, tx| session::task_set_eq(core, tx, id))
                        {
                            self.eq_pending = Some(id);
                            self.eq_pending_at = Some(Instant::now());
                            eprintln!("[budgui] EQ pending: id {id}");
                        }
                    }
                })
                .response
            })
            .on_disabled_hover_text("Операция выполняется… дождитесь завершения");
            if let Some(err) = &st.eq_error {
                ui.colored_label(RED, err.as_str());
            }
            ui.add_space(6.0);
            ui.separator();
            ui.add_space(4.0);
            // Custom EQ: list (0x0122), editor (6 bands 62/250/1k/4k/8k/16k Hz,
            // ±6 dB), write 0x0418 (01=add / 02=save / 03=delete), apply via the
            // existing 0x0406 machinery (task_set_eq). The 0x0418 min/max bytes are
            // undocumented — the ±6 dB band range is sent (task logs it); the APK
            // doc questions `05=delete?` — unverified, QuickBuds form used.
            ui.horizontal(|ui| {
                ui.heading("Свой EQ");
                if self.custom_eq_pending.is_some() {
                    ui.label(egui::RichText::new("· запись…").color(DIM).small());
                }
            });
            if st.custom_eqs.is_empty() {
                ui.label(
                    egui::RichText::new("пользовательских пресетов нет — создайте ниже")
                        .color(DIM)
                        .small(),
                );
            } else {
                for (i, eq) in st.custom_eqs.iter().enumerate() {
                    let (eq_id, eq_name) = (eq.eq_id, eq.name.clone());
                    ui.horizontal(|ui| {
                        if ui
                            .selectable_label(self.custom_eq_sel == Some(i), &eq_name)
                            .clicked()
                        {
                            // load into the local editor — no device write yet
                            self.custom_eq_sel = Some(i);
                            self.custom_eq_name = eq_name.clone();
                            for k in 0..6 {
                                self.custom_eq_bands[k] =
                                    eq.bands.get(k).map(|(_, g)| *g).unwrap_or(0);
                            }
                        }
                        ui.label(egui::RichText::new(format!("id {eq_id}")).color(DIM).small());
                        let resp = ui
                            .add_enabled(
                                self.custom_eq_pending.is_none()
                                    && !st.busy
                                    && st.eq_id != Some(eq_id),
                                |ui: &mut egui::Ui| {
                                    ui.small_button("Применить")
                                        .on_hover_text("0x0406: сделать этот пресет текущим")
                                },
                            )
                            .on_disabled_hover_text("Операция выполняется…");
                        if resp.clicked()
                            && self
                                .spawn_task(move |core, tx| session::task_set_eq(core, tx, eq_id))
                        {
                            self.eq_pending = Some(eq_id);
                            self.eq_pending_at = Some(Instant::now());
                            eprintln!("[budgui] EQ apply (custom) pending: id {eq_id}");
                        }
                        let resp = ui
                            .add_enabled(
                                self.custom_eq_pending.is_none() && !st.busy,
                                |ui: &mut egui::Ui| {
                                    ui.small_button("Удалить")
                                        .on_hover_text("0x0418 [03 …]: удалить пресет с устройства")
                                },
                            )
                            .on_disabled_hover_text("Операция выполняется…");
                        if resp.clicked() {
                            let name = eq_name.clone();
                            if self.spawn_task(move |core, tx| {
                                session::task_custom_eq(core, tx, 0x03, eq_id, name, Vec::new())
                            }) {
                                self.custom_eq_pending = Some(true);
                                self.custom_eq_pending_at = Some(Instant::now());
                                eprintln!("[budgui] custom EQ delete pending: id {eq_id}");
                            }
                        }
                    });
                }
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label("Имя пресета");
                ui.text_edit_singleline(&mut self.custom_eq_name);
                if self.custom_eq_sel.is_some() && ui.small_button("Новый").clicked() {
                    // start a fresh preset: drop the selection and the editor
                    self.custom_eq_sel = None;
                    self.custom_eq_name = String::new();
                    self.custom_eq_bands = [0; 6];
                }
            });
            // Vertical faders (user request: the frequency bars must be
            // vertical): one compact row of 6 columns — classic graphic-EQ
            // look. Drag maps y → gain; on drag release the selected preset is
            // written (0x0418 act 02 save). A new (unselected) preset is
            // written by «Сохранить» (act 01 add) — otherwise every release
            // would add another preset.
            let write_target = self
                .custom_eq_sel
                .and_then(|i| st.custom_eqs.get(i))
                .map(|e| (e.eq_id, e.name.clone()));
            let faders_enabled = self.custom_eq_pending.is_none() && !st.busy;
            ui.horizontal(|ui| {
                for i in 0..6usize {
                    ui.vertical(|ui| {
                        let freq = codec::CUSTOM_EQ_FREQS[i];
                        let label = if freq >= 1000 {
                            format!("{}k", freq / 1000)
                        } else {
                            format!("{freq}")
                        };
                        let released =
                            vertical_fader(ui, &mut self.custom_eq_bands[i], &label, faders_enabled);
                        ui.label(egui::RichText::new(label).color(DIM).small());
                        if released && faders_enabled {
                            if let Some((eq_id, name)) = write_target.as_ref() {
                                let eq_id = *eq_id;
                                let name = name.clone();
                                let bands: Vec<(u16, i8)> = codec::CUSTOM_EQ_FREQS
                                    .iter()
                                    .zip(self.custom_eq_bands.iter())
                                    .map(|(&f, &g)| (f, g))
                                    .collect();
                                if self.spawn_task(move |core, tx| {
                                    session::task_custom_eq(core, tx, 0x02, eq_id, name, bands)
                                }) {
                                    self.custom_eq_pending = Some(true);
                                    self.custom_eq_pending_at = Some(Instant::now());
                                    eprintln!("[budgui] custom EQ fader write pending: eqId {eq_id} band {i}");
                                }
                            }
                        }
                    });
                }
            });
            ui.add_space(2.0);
            ui.horizontal(|ui| {
                let name_ok = !self.custom_eq_name.trim().is_empty();
                let resp = ui
                    .add_enabled(
                        self.custom_eq_pending.is_none() && !st.busy && name_ok,
                        |ui: &mut egui::Ui| {
                            ui.button("Сохранить").on_hover_text(
                                "0x0418: добавить (01) новый пресет или сохранить (02) выбранный",
                            )
                        },
                    )
                    .on_disabled_hover_text(if name_ok {
                        "Операция выполняется…"
                    } else {
                        "Укажите имя пресета"
                    });
                if resp.clicked() {
                    // selected preset → save (02, its id); otherwise → add (01,
                    // id = max(existing)+1, or 4 — undocumented, sane default).
                    let sel = self.custom_eq_sel.and_then(|i| st.custom_eqs.get(i));
                    let (act, eq_id) = match sel {
                        Some(e) => (0x02u8, e.eq_id),
                        None => (
                            0x01u8,
                            st.custom_eqs
                                .iter()
                                .map(|e| e.eq_id)
                                .max()
                                .map(|m| m.saturating_add(1))
                                .unwrap_or(4),
                        ),
                    };
                    let bands: Vec<(u16, i8)> = codec::CUSTOM_EQ_FREQS
                        .iter()
                        .zip(self.custom_eq_bands.iter())
                        .map(|(&f, &g)| (f, g))
                        .collect();
                    let name = self.custom_eq_name.trim().to_string();
                    if self.spawn_task(move |core, tx| {
                        session::task_custom_eq(core, tx, act, eq_id, name, bands)
                    }) {
                        self.custom_eq_pending = Some(true);
                        self.custom_eq_pending_at = Some(Instant::now());
                        eprintln!("[budgui] custom EQ save pending: act {act:02X} eqId {eq_id}");
                    }
                }
            });
        });
        ui.add_space(8.0);

        // Find-my-earbuds (0x0400 [01/00]): toggle — the buds play a sound so
        // they can be located. Not a danger switch: worst case, noise.
        ui.horizontal(|ui| {
            let label = if self.find_buds_on {
                "Остановить звук"
            } else {
                "Найти наушники"
            };
            let resp = ui.add_enabled(self.find_buds_pending.is_none() && !st.busy, |ui: &mut egui::Ui| {
                ui.button(label)
                    .on_hover_text("Команда 0x0400: наушники издают звук, чтобы их найти")
            })
            .on_disabled_hover_text("Операция выполняется…");
            if resp.clicked() {
                let target = !self.find_buds_on;
                if self.spawn_task(move |core, tx| session::task_find_buds(core, tx, target)) {
                    self.find_buds_pending = Some(target);
                    self.find_buds_pending_at = Some(Instant::now());
                    eprintln!("[budgui] findbuds pending: {target}");
                }
            }
            if self.find_buds_pending.is_some() {
                ui.label(egui::RichText::new("· отправка…").color(DIM).small());
            }
        });
        ui.add_space(8.0);

        // Settings (formerly the Тумблеры tab) — mobile-style feature-switch list.
        // The generic loop skips 0x1B (spatial): that row is emitted manually
        // after the loop with its own pending flag and 0x0422/0x012A task path.
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.heading("Настройки");
            ui.add_space(2.0);
            let intro = ui.label(
                "Настройки наушников: нажмите переключатель справа, чтобы включить или выключить.",
            );
            intro.on_hover_text(
                "Состояния опрашиваются командой 0x010D (Air8 Pro statusQuery); после каждой записи \
                 выполняется обратное чтение",
            );
            ui.add_space(4.0);
            // Spatial (0x1B) — a regular row here (deduped from the former
            // dedicated section): three modes via 0x0422 when 0x012A answers
            // (spatial_type known), else the on/off pill on feature 1B with
            // task_set_spatial's fallback. Own pending flags (spatial_pending
            // for the pill, spatial_mode_pending for the radios); first in the
            // list (user request).
            {
                match st.spatial_type {
                    Some(t) => {
                        let shown = self.spatial_mode_pending.unwrap_or(t);
                        let tip = "Запись: команда 0x0422 (0=выкл, 1=фиксированный, 2=отслеживание головы); чтение 0x012A".to_string();
                        ui.horizontal_wrapped(|ui| {
                            ui.vertical(|ui| {
                                ui.label(tables::switch_name(0x1B));
                                ui.label(egui::RichText::new(tables::switch_desc(0x1B)).color(DIM).small());
                            });
                            ui.add_enabled(
                                self.spatial_mode_pending.is_none() && !st.busy,
                                |ui: &mut egui::Ui| {
                                    ui.horizontal(|ui| {
                                        for &(val, name) in &[
                                            (0u8, "Выкл"),
                                            (1, "Фиксированный"),
                                            (2, "С отслеживанием головы"),
                                        ] {
                                            let resp = ui
                                                .radio_value(&mut self.spatial_mode_sel, val, name)
                                                .on_hover_text(tip.as_str());
                                            if resp.clicked()
                                                && self.spatial_mode_pending.is_none()
                                                && !st.busy
                                                && shown != val
                                                && self.spawn_task(move |core, tx| {
                                                    session::task_set_spatial_mode(core, tx, val)
                                                })
                                            {
                                                self.spatial_mode_pending = Some(val);
                                                self.spatial_mode_pending_at = Some(Instant::now());
                                                eprintln!("[budgui] spatial mode pending: {val}");
                                            }
                                        }
                                    })
                                    .response
                                },
                            )
                            .on_disabled_hover_text("Операция выполняется…");
                        });
                    }
                    None => {
                        let cur = st.switches.get(&0x1B).map(|v| *v != 0).unwrap_or(false);
                        let shown = self.spatial_pending.unwrap_or(cur);
                        let state = if shown { "вкл" } else { "выкл" };
                        let tip = tables::switch_tooltip(0x1B);
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.label(tables::switch_name(0x1B));
                                ui.label(egui::RichText::new(tables::switch_desc(0x1B)).color(DIM).small());
                            });
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                let resp = ui
                                    .add_enabled(
                                        self.spatial_pending.is_none() && !st.busy,
                                        |ui: &mut egui::Ui| pill(ui, shown, state, Some(tip.as_str())),
                                    )
                                    .on_disabled_hover_text("Операция выполняется…");
                                if resp.clicked() {
                                    let new = !shown;
                                    if new != cur
                                        && self.spawn_task(move |core, tx| session::task_set_spatial(core, tx, new))
                                    {
                                        self.spatial_pending = Some(new);
                                        self.spatial_pending_at = Some(Instant::now());
                                        eprintln!("[budgui] spatial pending: {new}");
                                    }
                                }
                            });
                        });
                    }
                }
            }
            // safe switches: STATUS_QUERY_IDS minus dangerous ids minus 0x1B
            let ids: Vec<u8> = tables::STATUS_QUERY_IDS
                .iter()
                .copied()
                .filter(|i| !tables::DANGEROUS_SWITCHES.contains(i) && *i != 0x1B)
                .collect();
            for &id in &ids {
                let val = st.switches.get(&id).copied();
                let cur = val.map(|v| v != 0).unwrap_or(false);
                let shown = self.switch_pending.get(&id).copied().unwrap_or(cur);
                let on = shown;
                let state = if on { "вкл" } else { "выкл" };
                let tip = tables::switch_tooltip(id);
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(tables::switch_name(id));
                        ui.label(egui::RichText::new(tables::switch_desc(id)).color(DIM).small());
                    });
                    if val.is_none() {
                        ui.label(egui::RichText::new("(нет ответа)").color(DIM).small());
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let resp = ui
                            .add_enabled(
                                !self.switch_pending.contains_key(&id) && !st.busy,
                                |ui: &mut egui::Ui| pill(ui, on, state, Some(tip.as_str())),
                            )
                            .on_disabled_hover_text("Операция выполняется…");
                        if resp.clicked() {
                            let new = !on;
                            if new != cur
                                && self.spawn_task(move |core, tx| {
                                    session::task_set_switch(core, tx, id, new, false)
                                })
                            {
                                self.switch_pending.insert(id, new);
                                self.switch_pending_at.insert(id, Instant::now());
                                eprintln!("[budgui] switch 0x{id:02X} pending: {new}");
                            }
                        }
                    });
                });
                if id == 0x1D && on {
                    // Bass band sliders (QuickBuds 0x041B `FB 05 <level> <band>`):
                    // under the switch row while bass is ON. Range ±6 (limits
                    // undocumented — verify on device; TX logged to stderr).
                    // Written on drag release / focus loss only (debounce).
                    ui.add_space(2.0);
                    for i in 0..3usize {
                        let band = (i + 1) as u8;
                        let mut v = self.bass_levels[i];
                        let resp = ui.add_enabled(
                            self.bass_pending.is_none() && !st.busy,
                            |ui: &mut egui::Ui| {
                                ui.add(
                                    egui::Slider::new(&mut v, -6..=6)
                                        .text(match band {
                                            1 => "Бас L",
                                            2 => "Бас M",
                                            _ => "Бас H",
                                        }),
                                )
                                .on_hover_text(
                                    "Диапазон -6..+6; точные лимиты не задокументированы (проверка на устройстве); запись: команда 0x041B",
                                )
                            },
                        );
                        if (resp.drag_stopped() || resp.lost_focus())
                            && v != self.bass_levels[i]
                            && self.bass_pending.is_none()
                            && !st.busy
                            && self.spawn_task(move |core, tx| session::task_set_bass(core, tx, band, v))
                        {
                            self.bass_levels[i] = v;
                            self.bass_pending = Some((band, v));
                            self.bass_pending_at = Some(Instant::now());
                            eprintln!("[budgui] bass pending: band {band} level {v}");
                        }
                    }
                }
            }
            // Auto power-off timer (0x040A write / 0x0111 read): dedicated
            // opcode, not a feature switch. Presets 10/15/20/30 min — the valid
            // range is undocumented; an unusual read value is inserted into the list.
            {
                let presets = [10u8, 15, 20, 30];
                let sel = self
                    .auto_off_pending
                    .unwrap_or(st.auto_off.unwrap_or(self.auto_off_sel));
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label("Автоотключение");
                        ui.label(
                            egui::RichText::new("Автоматически выключает наушники по таймеру")
                                .color(DIM)
                                .small(),
                        );
                        if st.auto_off.is_none() {
                            ui.label(egui::RichText::new("(нет ответа)").color(DIM).small());
                        }
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add_enabled(
                            self.auto_off_pending.is_none() && !st.busy,
                            |ui: &mut egui::Ui| {
                                egui::ComboBox::from_id_salt("auto_off_combo")
                                    .selected_text(format!("{sel} мин"))
                                    .width(110.0)
                                    .show_ui(ui, |ui| {
                                        let mut list: Vec<u8> = presets.to_vec();
                                        if !list.contains(&sel) {
                                            list.push(sel);
                                            list.sort();
                                        }
                                        for m in list {
                                            if ui
                                                .selectable_value(
                                                    &mut self.auto_off_sel,
                                                    m,
                                                    format!("{m} мин"),
                                                )
                                                .changed()
                                            {
                                                if self.spawn_task(move |core, tx| {
                                                    session::task_set_auto_off(core, tx, m)
                                                }) {
                                                    self.auto_off_pending = Some(m);
                                                    self.auto_off_pending_at = Some(Instant::now());
                                                    eprintln!("[budgui] auto-off pending: {m} мин");
                                                }
                                            }
                                        }
                                    }).response
                            },
                        )
                        .on_disabled_hover_text("Операция выполняется…");
                    });
                });
            }
            // High volume (0x0407 write / 0x0110 read): dedicated opcode, not a
            // feature switch. Optimistic pill while the read is unanswered.
            {
                let val = st.high_vol;
                let cur = val.unwrap_or(false);
                let shown = self.high_vol_pending.unwrap_or(cur);
                let state = if shown { "вкл" } else { "выкл" };
                let tip = "Запись: команда 0x0407 [01/00]; чтение 0x0110".to_string();
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label("Высокая громкость");
                        ui.label(
                            egui::RichText::new("Разрешает повышенную громкость наушников")
                                .color(DIM)
                                .small(),
                        );
                        if val.is_none() {
                            ui.label(egui::RichText::new("(нет ответа)").color(DIM).small());
                        }
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let resp = ui
                            .add_enabled(
                                self.high_vol_pending.is_none() && !st.busy,
                                |ui: &mut egui::Ui| pill(ui, shown, state, Some(tip.as_str())),
                            )
                            .on_disabled_hover_text("Операция выполняется…");
                        if resp.clicked() {
                            let new = !shown;
                            if new != cur
                                && self
                                    .spawn_task(move |core, tx| session::task_set_high_vol(core, tx, new))
                            {
                                self.high_vol_pending = Some(new);
                                self.high_vol_pending_at = Some(Instant::now());
                                eprintln!("[budgui] high-vol pending: {new}");
                            }
                        }
                    });
                });
            }
            ui.add_space(8.0);
            ui.separator();
            ui.add_space(6.0);
            // Gesture editor (0x0108 read / 0x0401 whole-table write): rows are
            // dev/btn/act labels + an fn dropdown; edits are local until
            // «Сохранить жесты» (write + mandatory 0x0108 read-back verify);
            // «Отмена» reverts to the device table. No auto-write on connect.
            ui.horizontal(|ui| {
                ui.heading("Управление касанием");
                if self.gestures_pending.is_some() {
                    ui.label(egui::RichText::new("· запись…").color(DIM).small());
                } else if self.gestures_dirty {
                    ui.label(
                        egui::RichText::new("· есть несохранённые изменения")
                            .color(YELLOW)
                            .small(),
                    );
                }
            });
            ui.add_space(2.0);
            // snapshot the edit table + per-row fn choices into locals: the row
            // closures below then touch no `self` fields (nested-capture proof).
            let edit_snapshot: Vec<(u8, u8, u8, u8)> = self.gestures_edit.clone();
            let mut new_fns: Vec<u8> = edit_snapshot.iter().map(|r| r.3).collect();
            let known_fns: [u8; 17] = [
                0x00, 0x01, 0x03, 0x05, 0x06, 0x07, 0x08, 0x0A, 0x0B, 0x0C, 0x0D, 0x11, 0x12,
                0x16, 0x19, 0x1C, 0x1D,
            ];
            let fname = |c: u8| {
                let n = tables::fn_name(c);
                if n == "?" {
                    format!("{c:02X}")
                } else {
                    n.to_string()
                }
            };
            ui.add_enabled(
                self.gestures_pending.is_none() && !st.busy && !edit_snapshot.is_empty(),
                |ui: &mut egui::Ui| {
                    ui.vertical(|ui| {
                        for i in 0..edit_snapshot.len() {
                            let (dev, btn, act, f) = edit_snapshot[i];
                            let mut cands = known_fns.to_vec();
                            if !cands.contains(&f) {
                                cands.push(f);
                            }
                            ui.horizontal(|ui| {
                                ui.label(format!(
                                    "{}, {}, {}",
                                    tables::side_name(dev),
                                    tables::btn_name(btn),
                                    tables::act_name(act)
                                ));
                                ui.label("→");
                                egui::ComboBox::from_id_salt(("gesture_fn", i))
                                    .selected_text(fname(f))
                                    .show_ui(ui, |ui| {
                                        for &c in &cands {
                                            let text = fname(c);
                                            ui.selectable_value(&mut new_fns[i], c, text);
                                        }
                                    });
                            });
                        }
                    }).response
                },
            )
            .on_disabled_hover_text("Операция выполняется… дождитесь завершения");
            if edit_snapshot.is_empty() {
                ui.label(
                    egui::RichText::new("таблица жестов не получена (0x0108)")
                        .color(DIM)
                        .small(),
                );
            }
            for (i, &nf) in new_fns.iter().enumerate() {
                if nf != edit_snapshot[i].3 {
                    self.gestures_edit[i].3 = nf;
                    self.gestures_dirty = true;
                }
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let save_ok =
                    self.gestures_pending.is_none() && !st.busy && !self.gestures_edit.is_empty();
                let resp = ui
                    .add_enabled(save_ok, |ui: &mut egui::Ui| {
                        ui.button("Сохранить жесты").on_hover_text(
                            "0x0401: запись всей таблицы + проверка обратным чтением 0x0108",
                        )
                    })
                    .on_disabled_hover_text(if save_ok {
                        "Операция выполняется…"
                    } else if self.gestures_edit.is_empty() {
                        "Таблица жестов не получена"
                    } else {
                        "Операция выполняется…"
                    });
                if resp.clicked() {
                    let table = self.gestures_edit.clone();
                    let slots = table.len();
                    if self.spawn_task(move |core, tx| {
                        session::task_set_gestures(core, tx, table)
                    }) {
                        self.gestures_pending = Some(true);
                        self.gestures_pending_at = Some(Instant::now());
                        eprintln!("[budgui] gestures save pending: {slots} slots");
                    }
                }
                let resp = ui
                    .add_enabled(
                        self.gestures_pending.is_none() && !st.busy,
                        |ui: &mut egui::Ui| {
                            ui.button("Отмена")
                                .on_hover_text("Вернуть значения, прочитанные с устройства")
                        },
                    )
                    .on_disabled_hover_text("Операция выполняется…");
                if resp.clicked() {
                    self.gestures_edit = st.gestures.clone();
                    self.gestures_dirty = false;
                    eprintln!("[budgui] gestures edit reverted to the device table");
                }
            });
            ui.add_space(8.0);
            ui.separator();
            ui.add_space(8.0);
            if ui
                .button("⚠ Режим энергосбережения…")
                .on_hover_text(
                    "Идентификаторы 0x05 / 0x17; перезагружает наушники (~12 с потери связи)",
                )
                .clicked()
            {
                self.show_danger_dialog = true;
            }
            if self.show_danger {
                ui.horizontal_wrapped(|ui| {
                    ui.colored_label(
                        YELLOW,
                        "Показаны опасные переключатели (вы подтвердили предупреждение). \
                         Они перезагружают наушники (~12 с потери связи).",
                    );
                    if ui.small_button("скрыть").clicked() {
                        self.show_danger = false;
                    }
                });
                for id in tables::DANGEROUS_SWITCHES {
                    let val = st.switches.get(&id).copied();
                    let cur = val.map(|v| v != 0).unwrap_or(false);
                    let shown = self.switch_pending.get(&id).copied().unwrap_or(cur);
                    let on = shown;
                    let state = if on { "вкл" } else { "выкл" };
                    let tip = tables::switch_tooltip(id);
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.label(tables::switch_name(id));
                            ui.label(egui::RichText::new(tables::switch_desc(id)).color(DIM).small());
                        });
                        if val.is_none() {
                            ui.label(egui::RichText::new("(нет ответа)").color(DIM).small());
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let resp = ui
                                .add_enabled(
                                    !self.switch_pending.contains_key(&id) && !st.busy,
                                    |ui: &mut egui::Ui| pill(ui, on, state, Some(tip.as_str())),
                                )
                                .on_disabled_hover_text("Операция выполняется…");
                            if resp.clicked() {
                                let new = !on;
                                if new != cur
                                    && self.spawn_task(move |core, tx| {
                                        session::task_set_switch(core, tx, id, new, true)
                                    })
                                {
                                    self.switch_pending.insert(id, new);
                                    self.switch_pending_at.insert(id, Instant::now());
                                    eprintln!("[budgui] switch 0x{id:02X} pending (dangerous): {new}");
                                }
                            }
                        });
                    });
                }
            }
        });

        let resp = ui
            .add_enabled(!st.busy, |ui: &mut egui::Ui| ui.button("Обновить состояния"))
            .on_disabled_hover_text("Операция выполняется… дождитесь завершения");
        if resp.clicked() {
            self.spawn_task(|core, tx| session::task_refresh_all(core, tx));
        }
    }

    fn tab_events(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            if ui.button("Очистить").clicked() {
                self.log.clear();
            }
            if pill(ui, self.events_autoscroll, "автопрокрутка", None).clicked() {
                self.events_autoscroll = !self.events_autoscroll;
            }
            ui.label(
                egui::RichText::new(format!("{} записей", self.log.len()))
                    .color(DIM)
                    .small(),
            );
            ui.label(
                egui::RichText::new("push-события наушников (батарея / надевание / ANC / жесты…)")
                    .color(DIM)
                    .small(),
            );
        });
        ui.add_space(4.0);
        egui::ScrollArea::both()
            .stick_to_bottom(self.events_autoscroll)
            .show(ui, |ui| {
                for (t, level, text) in &self.log {
                    let color = match level {
                        LogLevel::Info => INFO_TEXT,
                        LogLevel::Ok => GREEN,
                        LogLevel::Warn => YELLOW,
                        LogLevel::Error => RED,
                        LogLevel::Push => ACCENT,
                    };
                    ui.label(
                        egui::RichText::new(format!("{t}  {text}"))
                            .color(color)
                            .monospace()
                            .size(13.0),
                    );
                }
            });
    }

    fn tab_info(&mut self, ui: &mut egui::Ui, st: &DeviceState) {
        use egui::RichText;

        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Продукт:").strong());
            match st.product_id {
                Some(pid) => ui.label(format!(
                    "0x{pid:06X} · {}",
                    tables::model_name(pid).unwrap_or("модель неизвестна")
                )),
                None => ui.label(RichText::new("(нет ответа)").color(DIM)),
            }
        });
        egui::Grid::new("fw_grid").num_columns(2).show(ui, |ui| {
            ui.label(RichText::new("Прошивка:").strong());
            if st.firmware.is_empty() {
                ui.label(RichText::new("(нет ответа)").color(DIM));
            } else {
                ui.label(tables::fmt_firmware(&st.firmware).as_str());
            }
            ui.end_row();
            if !st.firmware_raw.is_empty() {
                ui.label("");
                ui.label(
                    RichText::new(format!("raw: {}", st.firmware_raw))
                        .color(DIM)
                        .monospace()
                        .small(),
                );
                ui.end_row();
            }
        });
        if !st.wear.is_empty() {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Надевание:").strong());
                let parts: Vec<String> = st
                    .wear
                    .iter()
                    .map(|(p, s)| {
                        format!(
                            "{}: {}",
                            tables::part_name(*p),
                            tables::wear_state_name(*s).unwrap_or("?")
                        )
                    })
                    .collect();
                ui.label(parts.join(" · ").as_str());
            });
        }
        if !st.use_time.is_empty() {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Время использования:").strong());
                let parts: Vec<String> = [1u8, 2, 3]
                    .iter()
                    .filter_map(|d| st.use_time.get(d).map(|t| (*d, *t)))
                    .map(|(d, t)| format!("{} {}", tables::part_name(d), tables::fmt_use_time(t)))
                    .collect();
                ui.label(parts.join(" · ").as_str());
            });
        }
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Битмап:").strong());
            ui.label(codec::hex_up(&st.bitmap).as_str());
            ui.label(
                RichText::new(format!("[{} бит, LSB-first]", st.bitmap.len() * 8))
                    .color(DIM)
                    .small(),
            );
        });
        ui.label(
            RichText::new(format!("Всегда активны: {}", tables::ALWAYS_ON))
                .color(DIM)
                .small(),
        );
        let set_bits: Vec<usize> = (0..st.bitmap.len() * 8).filter(|&i| st.bit(i)).collect();
        if !set_bits.is_empty() {
            egui::CollapsingHeader::new(format!(
                "Установленные биты ({})",
                set_bits.len()
            ))
            .default_open(false)
            .show(ui, |ui| {
                for &b in &set_bits {
                    ui.label(
                        RichText::new(format!(
                            "бит {b:2}: {}",
                            tables::bitmap_label(b).unwrap_or("—")
                        ))
                        .small(),
                    );
                }
            });
        }
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Предложенные события:").strong());
            if st.offered_codes.is_empty() {
                ui.label(RichText::new("(нет)").color(DIM));
            } else {
                ui.label(codec::hex_up(&st.offered_codes).as_str());
            }
        });
        if !st.notes.is_empty() {
            egui::CollapsingHeader::new(format!(
                "Заметки инициализации ({})",
                st.notes.len()
            ))
            .default_open(false)
            .show(ui, |ui| {
                for n in &st.notes {
                    ui.label(RichText::new(n.as_str()).color(DIM).small());
                }
            });
        }

        ui.add_space(8.0);
        ui.separator();
        ui.add_space(2.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Сырой лог кадров (последние 50; TX → / RX ←):").strong());
            if pill(ui, self.frame_log_autoscroll, "автопрокрутка", None).clicked() {
                self.frame_log_autoscroll = !self.frame_log_autoscroll;
            }
        });
        let log: Vec<FrameLog> = self
            .session
            .as_ref()
            .map(|s| s.core.frame_log_snapshot())
            .unwrap_or_default();
        egui::ScrollArea::both()
            .stick_to_bottom(self.frame_log_autoscroll)
            .show(ui, |ui| {
                for f in &log {
                    let color = if f.tx { BLUE } else { RX_GREEN };
                    ui.label(
                        RichText::new(format!("{} {}", f.time, f.text))
                            .color(color)
                            .monospace()
                            .size(13.0),
                    );
                }
            });
    }

    // ---- danger dialog ----------------------------------------------------

    fn danger_dialog(&mut self, ctx: &egui::Context) {
        let mut confirmed = false;
        let mut cancelled = false;
        // Modal blocks input to the rest of the UI via its backdrop (#4),
        // unlike Window which left the background clickable.
        egui::Modal::new(egui::Id::unique("danger_confirm"))
            .backdrop_color(egui::Color32::from_black_alpha(150))
            .show(ctx, |ui| {
                ui.heading("Подтверждение: энергосбережение");
                ui.colored_label(YELLOW, "ВНИМАНИЕ");
                ui.label(
                    "Переключатели энергосбережения (0x05 / 0x17) ПЕРЕЗАГРУЖАЮТ \
                     наушники: ~12 секунд потери связи, прерывается воспроизведение.",
                );
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button("Отмена").clicked() {
                        cancelled = true;
                    }
                    // destructive action → emphasized confirm: ACCENT fill +
                    // dark PANEL text (10.1:1); «Отмена» stays neutral
                    if ui
                        .add(
                            egui::Button::new(
                                egui::RichText::new("Показать опасные тумблеры").color(PANEL),
                            )
                            .fill(ACCENT),
                        )
                        .clicked()
                    {
                        confirmed = true;
                    }
                });
            });
        if cancelled {
            self.show_danger_dialog = false;
        }
        if confirmed {
            self.show_danger = true;
            self.show_danger_dialog = false;
        }
    }
}

impl eframe::App for BudApp {
    /// Drain the session inbox; no UI here (eframe 0.38 contract).
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // --port was given at startup: connect once, before the first drain
        if std::mem::take(&mut self.auto_connect) {
            self.do_connect();
        }
        while let Ok(ev) = self.inbox_rx.try_recv() {
            self.handle_event(ev);
        }
        // keep the UI fresh without input (pushes, progress, log)
        ctx.request_repaint_after(Duration::from_millis(200));
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let st = self.state.lock().unwrap().clone();
        self.watchdog();
        self.sync_mirrors(&st);

        egui::Panel::top("top_bar").show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                self.top_bar(ui, &st);
            });
        });
        egui::Panel::top("battery_bar").show(ui, |ui| {
            self.battery_bar(ui, &st);
        });

        if self.show_danger_dialog {
            self.danger_dialog(ui.ctx());
        }

        egui::CentralPanel::default().show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                for (tab, label) in [
                    (Tab::Buds, "Наушники"),
                    (Tab::Events, "События"),
                    (Tab::Info, "Инфо"),
                ] {
                    if pill(ui, self.tab == tab, label, None).clicked() {
                        self.tab = tab;
                    }
                }
            });
            ui.add_space(2.0);
            ui.separator();
            ui.add_space(8.0);
            match self.tab {
                Tab::Buds => {
                    // The settings list can be taller than the panel (the
                    // default window is short): scroll instead of letting
                    // CentralPanel clip — bottom buttons must stay visible and
                    // reachable at any window size.
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .show(ui, |ui| self.tab_buds(ui, &st));
                }
                Tab::Events => self.tab_events(ui),
                Tab::Info => self.tab_info(ui, &st),
            }
        });
    }
}

/// Mirror update rule (#1): with no write in flight the mirrored control value
/// always follows the device state — a rejected or lost write rolls back by
/// itself; while `frozen` (a write is pending) the mirror stays at the target.
fn follow_device<T>(mirror: &mut T, frozen: bool, device: Option<T>) {
    if !frozen {
        if let Some(d) = device {
            *mirror = d;
        }
    }
}

#[cfg(test)]
mod mirror_tests {
    use super::{follow_device, pending_stale};
    use std::time::{Duration, Instant};

    #[test]
    fn mirror_follows_device_when_idle() {
        let mut mirror = 0x01u8;
        follow_device(&mut mirror, false, Some(0x20));
        assert_eq!(mirror, 0x20);
    }

    #[test]
    fn mirror_frozen_while_write_pending() {
        let mut mirror = 0x02u8;
        follow_device(&mut mirror, true, Some(0x01));
        assert_eq!(mirror, 0x02);
    }

    #[test]
    fn mirror_rolls_back_rejected_write() {
        // user picked 0x20 (radio_value mutated the mirror), the device
        // rejected it and still reports 0x01; write finished (pending=None)
        // → the control must snap back
        let mut mirror = 0x20u8;
        follow_device(&mut mirror, false, Some(0x01));
        assert_eq!(mirror, 0x01);
    }

    #[test]
    fn mirror_unchanged_without_device_answer() {
        let mut mirror = 0x04u8;
        follow_device(&mut mirror, false, None);
        assert_eq!(mirror, 0x04);
    }

    #[test]
    fn pending_stale_threshold() {
        let t0 = Instant::now();
        assert!(!pending_stale(None, t0, Duration::from_secs(10)));
        assert!(!pending_stale(Some(t0), t0, Duration::from_secs(10)));
        std::thread::sleep(Duration::from_millis(40));
        assert!(pending_stale(Some(t0), Instant::now(), Duration::from_millis(10)));
        assert!(!pending_stale(
            Some(Instant::now()),
            Instant::now(),
            Duration::from_secs(10)
        ));
    }
}