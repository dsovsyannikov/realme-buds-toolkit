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

    show_danger_dialog: bool,
    show_danger: bool,

    tab: Tab,
    connect_error: Option<String>,
    auto_connect: bool,
    events_autoscroll: bool,
    frame_log_autoscroll: bool,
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
            st.switches.clear();
            st.product_id = None;
            st.bitmap.clear();
            st.offered_codes.clear();
            st.firmware.clear();
            st.firmware_raw = String::new();
            st.gestures_raw.clear();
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
                    Some(id) => format!("· текущий: {}", tables::eq_name(id)),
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
            // dedicated section): own pending flag (spatial_pending, never
            // switch_pending); state falls back to st.switches[0x1B] when
            // spatial_type is unknown. First in the list (user request).
            {
                let cur = st
                    .spatial_type
                    .map(|t| t != 0)
                    .or_else(|| st.switches.get(&0x1B).map(|v| *v != 0))
                    .unwrap_or(false);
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
            }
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