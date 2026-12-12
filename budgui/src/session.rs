//! Serial session: reader thread -> mpsc -> app state; request/response
//! matching by (cmd|0x8000, seq); automatic answers to bud-originated
//! requests; init sequence with pacing; device tasks (writes with read-back).
//! Faithful port of `OpoClient` from opo_client.py.

use std::{
    collections::{HashMap, VecDeque},
    sync::{
        atomic::{AtomicBool, AtomicU8, Ordering},
        mpsc::{self, Sender},
        Arc, Mutex,
    },
    thread::JoinHandle,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use serialport::SerialPort;

use crate::{
    codec::{self, Framer},
    tables,
};

pub const BAUD: u32 = 115_200;
pub const READ_TIMEOUT: Duration = Duration::from_millis(200);
pub const INIT_PACE: Duration = Duration::from_millis(200); // one message per 200 ms (spec §6)
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(3);
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(2);
pub const REQ_TIMEOUT: Duration = Duration::from_millis(1500);

/// Hint shown for transport-style failures (buds in case / powered off).
pub const TRANSPORT_HINT: &str =
    "наушники в кейсе или выключены? Также проверьте, что порт не занят другим \
     приложением (Realme Link, телефон, другое приложение) — SPP-линк одноклиентный.";

#[derive(Debug)]
pub enum SessionError {
    /// Port closed / link gone.
    Closed,
    /// No reply within the timeout.
    Timeout { cmd: u16, seq: u8, rx_tail: String },
    /// Safety refusal (OTA group, dangerous switch without confirmation).
    Refused(String),
    /// Init-stage failure with a human-readable message.
    Init(String),
    /// Serial IO error.
    Io(String),
}

impl std::fmt::Display for SessionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SessionError::Closed => write!(f, "порт закрыт"),
            SessionError::Timeout { cmd, seq, rx_tail } => write!(
                f,
                "нет ответа на 0x{cmd:04X} seq={seq:02X} (последний RX: {rx_tail})"
            ),
            SessionError::Refused(s) => write!(f, "отказано: {s}"),
            SessionError::Init(s) => write!(f, "{s}"),
            SessionError::Io(s) => write!(f, "ошибка ввода-вывода: {s}"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogLevel {
    Info,
    Ok,
    Warn,
    Error,
    Push,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskKind {
    Init,
    Refresh,
    Anc,
    Eq,
    Switch(u8),
    Spatial,
    FindBuds,
    AutoOff,
    Bass,
    HighVol,
    SpatialMode,
    Gestures,
    CustomEq,
}

#[derive(Debug, Clone)]
pub enum UiEvent {
    Log { level: LogLevel, text: String },
    Connected,
    Disconnected { reason: String },
    InitFailed { message: String },
    TaskDone(TaskKind),
}

#[derive(Debug, Clone)]
pub struct FrameLog {
    pub time: String,
    pub tx: bool,
    pub text: String,
}

#[derive(Debug, Clone, Default)]
pub struct DeviceState {
    pub connected: bool,
    pub busy: bool,
    pub init_step: String,
    pub product_id: Option<u32>,
    pub bitmap: Vec<u8>,
    pub offered_codes: Vec<u8>,
    pub firmware: Vec<(u8, u8, String)>,
    pub firmware_raw: String,
    pub battery: Vec<(u8, u8, bool)>, // (part, level, charging)
    pub wear: Vec<(u8, u8)>,          // (part, state)
    pub anc_mask: Option<u32>,
    pub eq_id: Option<u8>,
    /// Last ANC/EQ write failure, shown on the «Наушники» tab; cleared on the
    /// next successful write, on refresh, and on disconnect.
    pub anc_error: Option<String>,
    pub eq_error: Option<String>,
    pub spatial_type: Option<u8>, // 0x012A: 0=off 1=fixed 2=head (may be unanswered)
    pub switches: HashMap<u8, u8>,
    pub use_time: HashMap<u8, u32>, // 0x050E use-time push: devType -> raw value
    pub auto_off: Option<u8>, // 0x0111: auto power-off minutes (may be unanswered)
    pub high_vol: Option<bool>, // 0x0110: high-volume flag (may be unanswered)
    pub bass_bands: Option<Vec<(u8, i8)>>, // 0x0124/0x012C/0x0508: (band 1-3, level s8)
    /// Parsed 0x0108 gesture table: (devType, button, action, function) per slot.
    pub gestures: Vec<(u8, u8, u8, u8)>,
    /// 0x0122 custom-EQ list (parsed EqInfo records).
    pub custom_eqs: Vec<codec::CustomEq>,
    pub notes: Vec<String>,
    pub error: Option<String>,
}

impl DeviceState {
    /// Capability bitmap bit test (LSB-first per byte).
    pub fn bit(&self, n: usize) -> bool {
        match self.bitmap.get(n / 8) {
            Some(b) => b & (1 << (n % 8)) != 0,
            None => false,
        }
    }

    pub fn battery_part(&self, part: u8) -> Option<(u8, bool)> {
        self.battery
            .iter()
            .find(|(p, _, _)| *p == part)
            .map(|(_, l, c)| (*l, *c))
    }
}

/// True when at least one bud reports «в ухе»: wear state masked with 0b1011
/// equals 3 or 7 (same mapping as `tables::wear_state_name`). The firmware
/// rejects ANC writes while the buds are not worn (status 0x0E).
pub fn buds_in_ears(st: &DeviceState) -> bool {
    st.wear.iter().any(|(_, s)| matches!(s & 0b1011, 3 | 7))
}

/// Human-readable ANC rejection message for the «Наушники» tab.
pub fn anc_reject_message(st2: u8) -> String {
    let reason = match st2 {
        0x0E => "сначала наденьте наушник",
        0x01 => "наушники не знают этот id/режим",
        0x02 => "режим сейчас отклонён",
        _ => "режим отклонён",
    };
    format!("ANC не установлен: {reason} (статус 0x{st2:02X})")
}

/// Human-readable EQ rejection message for the «Наушники» tab.
pub fn eq_reject_message(st: u8) -> String {
    format!("EQ не установлен: отклонено прошивкой (статус 0x{st:02X})")
}

// ---------------------------------------------------------------- core

pub struct Core {
    port: Arc<Mutex<Option<Box<dyn SerialPort>>>>,
    pub stop: Arc<AtomicBool>,
    seq: AtomicU8,
    pending: Mutex<HashMap<(u16, u8), Sender<(u16, Vec<u8>)>>>,
    pub state: Arc<Mutex<DeviceState>>,
    /// Serializes device tasks (only one task talks to the buds at a time).
    pub task_lock: Mutex<()>,
    rx_tail: Mutex<VecDeque<u8>>,
    frame_log: Mutex<VecDeque<FrameLog>>,
    events_tx: Sender<UiEvent>,
}

impl Core {
    fn new(
        port: Arc<Mutex<Option<Box<dyn SerialPort>>>>,
        state: Arc<Mutex<DeviceState>>,
        events_tx: Sender<UiEvent>,
    ) -> Self {
        Core {
            port,
            stop: Arc::new(AtomicBool::new(false)),
            seq: AtomicU8::new(0),
            pending: Mutex::new(HashMap::new()),
            state,
            task_lock: Mutex::new(()),
            rx_tail: Mutex::new(VecDeque::new()),
            frame_log: Mutex::new(VecDeque::new()),
            events_tx,
        }
    }

    /// 1..=0xFE, never FF (push marker); wraps like the Python client.
    fn next_seq(&self) -> u8 {
        let mut s = self.seq.load(Ordering::SeqCst);
        s = (s + 1) % 0xFF;
        if s == 0 {
            s = 1;
        }
        self.seq.store(s, Ordering::SeqCst);
        s
    }

    fn ota_guard(cmd: u16) -> Result<(), SessionError> {
        if cmd & 0xFF00 == 0x0300 {
            return Err(SessionError::Refused(format!(
                "OTA-команда 0x{cmd:04X} жёстко заблокирована (риск «кирпича»)"
            )));
        }
        Ok(())
    }

    /// Write one whole frame (OTA-hard-blocked); logs the TX frame.
    pub fn send_frame(&self, cmd: u16, seq: u8, payload: &[u8]) -> Result<(), SessionError> {
        Self::ota_guard(cmd)?;
        let frame = codec::build_frame(cmd, seq, payload);
        self.log_tx(cmd, seq, payload);
        let mut guard = self.port.lock().map_err(|_| SessionError::Closed)?;
        let port = guard.as_mut().ok_or(SessionError::Closed)?;
        port.write_all(&frame)
            .map_err(|e| SessionError::Io(e.to_string()))?;
        let _ = port.flush();
        Ok(())
    }

    /// Send a request; wait for the (cmd|0x8000, seq) reply.
    pub fn request(
        &self,
        cmd: u16,
        payload: &[u8],
        timeout: Duration,
    ) -> Result<(u16, Vec<u8>), SessionError> {
        Self::ota_guard(cmd)?;
        let seq = self.next_seq();
        let key = (cmd & 0x7FFF, seq);
        let (tx, rx) = mpsc::channel();
        self.pending.lock().unwrap().insert(key, tx);
        if let Err(e) = self.send_frame(cmd, seq, payload) {
            self.pending.lock().unwrap().remove(&key);
            return Err(e);
        }
        match rx.recv_timeout(timeout) {
            Ok((rcmd, rpayload)) => Ok((rcmd, rpayload)),
            Err(_) => {
                self.pending.lock().unwrap().remove(&key);
                let tail = {
                    let t = self.rx_tail.lock().unwrap();
                    codec::hex(&t.iter().copied().collect::<Vec<u8>>())
                };
                Err(SessionError::Timeout {
                    cmd,
                    seq,
                    rx_tail: if tail.is_empty() { "ничего".into() } else { tail },
                })
            }
        }
    }

    /// Request expecting a status byte; returns it (0 = accepted).
    pub fn request_status(&self, cmd: u16, payload: &[u8], timeout: Duration) -> Result<u8, SessionError> {
        let (_, p) = self.request(cmd, payload, timeout)?;
        Ok(p.first().copied().unwrap_or(0xFF))
    }

    pub fn state_snapshot(&self) -> DeviceState {
        self.state.lock().unwrap().clone()
    }

    pub fn frame_log_snapshot(&self) -> Vec<FrameLog> {
        self.frame_log.lock().unwrap().iter().cloned().collect()
    }

    fn push_rx_tail(&self, data: &[u8]) {
        let mut t = self.rx_tail.lock().unwrap();
        t.extend(data);
        while t.len() > 64 {
            t.pop_front();
        }
    }

    fn now_hms() -> String {
        chrono::Local::now().format("%H:%M:%S").to_string()
    }

    fn log_frame(&self, tx: bool, cmd: u16, seq: u8, payload: &[u8]) {
        let arrow = if tx { "→" } else { "←" };
        let text = format!("{arrow} 0x{cmd:04X} seq={seq:02X} {}", codec::hex(payload));
        let mut log = self.frame_log.lock().unwrap();
        log.push_back(FrameLog {
            time: Self::now_hms(),
            tx,
            text,
        });
        while log.len() > 50 {
            log.pop_front();
        }
    }

    fn log_tx(&self, cmd: u16, seq: u8, payload: &[u8]) {
        self.log_frame(true, cmd, seq, payload);
    }

    fn log_rx(&self, cmd: u16, seq: u8, payload: &[u8]) {
        self.log_frame(false, cmd, seq, payload);
    }

    fn log(&self, level: LogLevel, text: String) {
        self.events_tx
            .send(UiEvent::Log { level, text })
            .ok();
    }

    /// Log a push/unknown cmd and fold known payloads into DeviceState.
    fn push_event(&self, cmd: u16, seq: u8, payload: &[u8]) {
        let text = if cmd == 0x0204 {
            if payload.is_empty() {
                format!("push 0x0204 seq={seq:02X} (пусто)")
            } else {
                let code = payload[0];
                let name = tables::push_event_name(code);
                let extra = tables::decode_push(code, &payload[1..]);
                format!(
                    "push 0x{code:02X} · {name} · {extra} · [{}]",
                    codec::hex(&payload[1..])
                )
            }
        } else {
            format!("cmd 0x{cmd:04X} seq={seq:02X} [{}]", codec::hex(payload))
        };
        self.log(LogLevel::Push, text);

        let mut st = self.state.lock().unwrap();
        match cmd {
            0x0204 if !payload.is_empty() => match payload[0] {
                0x01 => st.battery = codec::parse_battery_body(&payload[1..]),
                0x02 => {
                    if let Some(w) = codec::parse_wear(&payload[1..]) {
                        st.wear = w;
                    }
                }
                0x03 if payload.len() >= 5 && payload[1] == 1 && payload[2] == 1 => {
                    st.anc_mask = Some(u16::from_le_bytes([payload[3], payload[4]]) as u32);
                }
                _ => {}
            },
            0x0503 => {
                // feature-switch sync push: [count, (id, val)...] (status-byte
                // variant tolerated)
                for &off in &[0usize, 1] {
                    if off >= payload.len() {
                        continue;
                    }
                    let count = payload[off] as usize;
                    if count == 0 || off + 1 + 2 * count != payload.len() {
                        continue;
                    }
                    let mut map = HashMap::new();
                    for i in 0..count {
                        map.insert(payload[off + 1 + 2 * i], payload[off + 2 + 2 * i]);
                    }
                    st.switches = map;
                    break;
                }
            }
            0x050E => {
                // use-time push: records [devType, time u32 LE]; §5.5: no app
                // reply required — parse only. Replace the whole map on match.
                let recs = codec::parse_use_time(payload);
                if !recs.is_empty() {
                    st.use_time.clear();
                    for (dev, t) in recs {
                        st.use_time.insert(dev, t);
                    }
                }
            }
            0x0508 => {
                // bass engine status push: layout not byte-documented —
                // conservative parse; raw hex always to stderr for device checks.
                eprintln!("[budgui] 0x0508 push: [{}]", codec::hex(payload));
                if let Some(bands) = codec::parse_bass_status(payload) {
                    st.bass_bands = Some(bands);
                }
            }
            0x0504 => {
                // EQ mode change push: `[id]` (known-protocols §5) — conservative
                // decode, first byte as the new eq id; raw hex to stderr.
                eprintln!("[budgui] 0x0504 push: [{}]", codec::hex(payload));
                if !payload.is_empty() {
                    st.eq_id = Some(payload[0]);
                }
            }
            0x0506 => {
                // custom EQ push: `[count, EqInfo×]` (device-confirmed
                // 2026-12-12) — merge the parsed records into the list:
                // replace by eqId, else append. Raw hex always to stderr.
                eprintln!("[budgui] 0x0506 push (custom EQ): [{}]", codec::hex(payload));
                if let Some(recs) = codec::parse_custom_eq_push(payload) {
                    for rec in recs {
                        match st.custom_eqs.iter().position(|e| e.eq_id == rec.eq_id) {
                            Some(i) => st.custom_eqs[i] = rec,
                            None => st.custom_eqs.push(rec),
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

// ---------------------------------------------------------------- reader thread

enum ReaderSrc {
    Own(Box<dyn SerialPort>),
    Shared(Arc<Mutex<Option<Box<dyn SerialPort>>>>),
}

impl ReaderSrc {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            ReaderSrc::Own(p) => p.read(buf),
            ReaderSrc::Shared(arc) => {
                let mut g = arc.lock().map_err(|_| {
                    std::io::Error::new(std::io::ErrorKind::Other, "порт заблокирован")
                })?;
                match g.as_mut() {
                    Some(p) => p.read(buf),
                    None => Err(std::io::Error::new(
                        std::io::ErrorKind::NotConnected,
                        "порт закрыт",
                    )),
                }
            }
        }
    }
}

fn reader_loop(mut src: ReaderSrc, core: Arc<Core>) {
    let mut framer = Framer::new();
    let mut buf = [0u8; 512];
    loop {
        if core.stop.load(Ordering::SeqCst) {
            break;
        }
        match src.read(&mut buf) {
            Ok(0) => continue, // read timeout — normal on SPP
            Ok(n) => {
                core.push_rx_tail(&buf[..n]);
                for pk in framer.feed(&buf[..n]) {
                    dispatch(&core, pk.cmd, pk.seq, &pk.payload);
                }
            }
            Err(e) => {
                // Windows reports a read timeout as Err(TimedOut) instead of Ok(0);
                // that is normal on SPP — keep polling until the stop flag is set.
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                ) {
                    if core.stop.load(Ordering::SeqCst) {
                        break;
                    }
                    continue;
                }
                if !core.stop.load(Ordering::SeqCst) {
                    let reason = format!("связь потеряна: {e}");
                    {
                        let mut st = core.state.lock().unwrap();
                        st.connected = false;
                        st.busy = false;
                        st.error = Some(reason.clone());
                    }
                    core.events_tx
                        .send(UiEvent::Disconnected { reason })
                        .ok();
                }
                break;
            }
        }
    }
}

/// Route one decoded frame: reply -> pending waiter; bud-originated request ->
/// auto-answer (or the link may reset); push/unknown -> event log.
fn dispatch(core: &Arc<Core>, cmd: u16, seq: u8, payload: &[u8]) {
    core.log_rx(cmd, seq, payload);
    if cmd & 0x8000 != 0 {
        let key = (cmd & 0x7FFF, seq);
        let reply_tx = core.pending.lock().unwrap().remove(&key);
        if let Some(tx) = reply_tx {
            let _ = tx.send((cmd, payload.to_vec()));
        }
        // unmatched reply: ignore (Python logs it in debug mode only)
        return;
    }
    match cmd {
        0x0204 => {
            core.push_event(cmd, seq, payload);
            if !payload.is_empty() {
                match payload[0] {
                    0xF2 => {
                        // connected-devices info: answer 00 F2
                        let _ = core.send_frame(0x8204, seq, &[0x00, 0xF2]);
                    }
                    0xF4 => {
                        // diagnostic JSON: answer with the body when it parses
                        // as a JSON object, else status 01
                        let body = &payload[1..];
                        let ok = std::str::from_utf8(body)
                            .ok()
                            .and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok())
                            .map(|v| v.is_object())
                            .unwrap_or(false);
                        let reply: Vec<u8> = if ok {
                            let mut r = vec![0x00, 0xF4];
                            r.extend_from_slice(body);
                            r
                        } else {
                            vec![0x01, 0xF4]
                        };
                        let _ = core.send_frame(0x8204, seq, &reply);
                    }
                    _ => {}
                }
            }
        }
        0x0500 => {
            // time sync request -> [00, unix s u32 LE]
            let t = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs() as u32)
                .unwrap_or(0);
            let mut p = vec![0x00];
            p.extend_from_slice(&t.to_le_bytes());
            let _ = core.send_frame(0x8500, seq, &p);
        }
        0x051C => {
            // host caps -> 00 00 00
            let _ = core.send_frame(0x851C, seq, &[0x00, 0x00, 0x00]);
        }
        0x051D => {
            // phone spatial -> 01
            let _ = core.send_frame(0x851D, seq, &[0x01]);
        }
        0x0402 => {
            // buds-side "find earbuds" button: the app must answer [00]
            // (public spec §5.3) or the link may reset.
            core.push_event(cmd, seq, payload);
            let _ = core.send_frame(0x8402, seq, &[0x00]);
        }
        // 0x0503/0x0504/0x0510... status pushes and anything unknown: no answer
        _ => core.push_event(cmd, seq, payload),
    }
}

// ---------------------------------------------------------------- session lifecycle

pub struct Session {
    pub core: Arc<Core>,
    reader: Option<JoinHandle<()>>,
}

impl Session {
    /// Open the port, start the reader thread, mark the state connected.
    pub fn connect(
        port_name: &str,
        state: Arc<Mutex<DeviceState>>,
        events_tx: Sender<UiEvent>,
    ) -> Result<Session, String> {
        let port = serialport::new(port_name, BAUD)
            .timeout(READ_TIMEOUT)
            .open()
            .map_err(|e| format!("не удалось открыть {port_name}: {e}"))?;
        let core = Arc::new(Core::new(
            Arc::new(Mutex::new(Some(port))),
            Arc::clone(&state),
            events_tx.clone(),
        ));
        let reader_src = {
            let guard = core
                .port
                .lock()
                .map_err(|_| "порт заблокирован".to_string())?;
            match guard.as_ref().and_then(|p| p.try_clone().ok()) {
                Some(rp) => ReaderSrc::Own(rp),
                None => ReaderSrc::Shared(Arc::clone(&core.port)),
            }
        };
        core.stop.store(false, Ordering::SeqCst);
        {
            let mut st = state.lock().unwrap();
            st.connected = true;
            st.busy = true;
            st.init_step = "открытие порта...".into();
            st.error = None;
        }
        let handle = {
            let core2 = Arc::clone(&core);
            std::thread::Builder::new()
                .name("opo-reader".into())
                .spawn(move || reader_loop(reader_src, core2))
                .map_err(|e| {
                    // connected=true was already set above: never leave the UI
                    // showing a connected session that has none — clicks would
                    // then be silent no-ops with pending flags stuck (the
                    // frozen ANC circle root cause).
                    let mut st = state.lock().unwrap_or_else(|p| p.into_inner());
                    st.connected = false;
                    st.busy = false;
                    format!("не удалось запустить поток чтения: {e}")
                })?
        };
        events_tx.send(UiEvent::Connected).ok();
        events_tx
            .send(UiEvent::Log {
                level: LogLevel::Ok,
                text: format!("порт {port_name} открыт"),
            })
            .ok();
        Ok(Session {
            core,
            reader: Some(handle),
        })
    }

    /// Stop the reader, close the port, reset connection state. Idempotent.
    pub fn shutdown(&mut self) {
        let core = &self.core;
        core.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.reader.take() {
            let _ = h.join(); // reader exits within one read timeout (~200 ms)
        }
        core.pending.lock().unwrap().clear();
        {
            let mut st = core.state.lock().unwrap();
            st.connected = false;
            st.busy = false;
            st.init_step = String::new();
        }
        if let Ok(mut g) = core.port.lock() {
            *g = None; // drop the SerialPort handle -> close the port
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.shutdown();
    }
}

// ---------------------------------------------------------------- tasks

/// Wrap a task body: serialize on the task lock, set busy, always emit TaskDone.
fn task_wrap<F>(core: &Arc<Core>, events: &Sender<UiEvent>, kind: TaskKind, f: F)
where
    F: FnOnce(&Arc<Core>, &Sender<UiEvent>),
{
    let _guard = core.task_lock.lock().unwrap_or_else(|e| e.into_inner());
    core.state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .busy = true;
    // Panic safety: if f panics the thread would die before TaskDone — the UI
    // pending flag and busy would stick. Catch, log, and still finish cleanly.
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(core, events)));
    core.state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .busy = false;
    events.send(UiEvent::TaskDone(kind)).ok();
    if let Err(panic) = outcome {
        let msg = panic
            .downcast_ref::<&str>()
            .map(|s| (*s).to_string())
            .or_else(|| panic.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "неизвестная паника".to_string());
        core.log(LogLevel::Error, format!("задача {kind:?} прервана паникой: {msg}"));
    }
}

fn note(core: &Arc<Core>, text: String) {
    core.state.lock().unwrap().notes.push(text.clone());
    core.log(LogLevel::Info, text);
}

fn set_step(core: &Arc<Core>, text: &str) {
    core.state.lock().unwrap().init_step = text.to_string();
}

fn codes_hex(codes: &[u8]) -> String {
    format!(
        "[{}]",
        codes
            .iter()
            .map(|c| format!("{c:02X}"))
            .collect::<Vec<_>>()
            .join(" ")
    )
}

/// One tolerant init/refresh read: parse on success, note on timeout, fail on
/// real errors.
fn read_step(
    core: &Arc<Core>,
    cmd: u16,
    payload: &[u8],
    name: &str,
    parse: impl FnOnce(&mut DeviceState, &[u8]),
) -> Result<(), SessionError> {
    match core.request(cmd, payload, REQ_TIMEOUT) {
        Ok((_, p)) => {
            let mut st = core.state.lock().unwrap();
            parse(&mut st, &p);
            Ok(())
        }
        Err(SessionError::Timeout { .. }) => {
            note(core, format!("чтение 0x{cmd:04X} ({name}) без ответа"));
            Ok(())
        }
        Err(e) => Err(e),
    }
}

fn parse_switches_reply(st: &mut DeviceState, p: &[u8]) {
    // 0x810D: [00, count, (id, val)...]
    if p.is_empty() || p[0] != 0 || p.len() < 2 {
        return;
    }
    let count = p[1] as usize;
    let mut off = 2;
    let mut map = HashMap::new();
    for _ in 0..count {
        if off + 1 >= p.len() {
            break;
        }
        map.insert(p[off], p[off + 1]);
        off += 2;
    }
    st.switches = map;
}

/// 0x8128 query reply: `[status, count, count×(devType, time u32 LE в МИНУТАХ)]`.
/// Map хранит секунды (fmt_use_time ждёт секунды) → ×60 при приёме. Путь push
/// 0x050E наполняет map как прежде — не трогаем.
fn parse_use_time_reply(st: &mut DeviceState, p: &[u8]) {
    if p.is_empty() || p[0] != 0 {
        return;
    }
    let recs = codec::parse_use_time(p);
    if recs.is_empty() {
        return;
    }
    st.use_time.clear();
    for (dev, t) in recs {
        st.use_time.insert(dev, t.saturating_mul(60));
    }
}

/// Read one switch via 0x010D [01, id] -> value or None.
fn read_switch(core: &Arc<Core>, id: u8) -> Option<u8> {
    let (_, p) = core.request(0x010D, &[0x01, id], DEFAULT_TIMEOUT).ok()?;
    if !p.is_empty() && p[0] == 0 && p.len() >= 4 && p[2] == id {
        Some(p[3])
    } else {
        None
    }
}

/// Full init sequence (spec §4/§6): handshake -> product id -> offered codes ->
/// subscribe -> reads. One retry after 2 s, mirroring the Python client's main().
pub fn task_init(core: Arc<Core>, events: Sender<UiEvent>) {
    task_wrap(&core, &events, TaskKind::Init, |core, events| {
        for attempt in 1..=2u8 {
            {
                let mut st = core.state.lock().unwrap();
                st.init_step = format!("инициализация (попытка {attempt})...");
                st.error = None;
                st.notes.clear();
            }
            match run_init(core, events) {
                Ok(()) => {
                    core.state.lock().unwrap().init_step = String::new();
                    core.log(
                        LogLevel::Ok,
                        format!(
                            "инициализация завершена{}",
                            core.state.lock().unwrap().product_id
                                .map(|pid| format!(
                                    ": {:06X} {}",
                                    pid,
                                    tables::model_name(pid).unwrap_or("модель неизвестна")
                                ))
                                .unwrap_or_default()
                        ),
                    );
                    return;
                }
                Err(e) => {
                    if attempt == 1 {
                        core.log(
                            LogLevel::Warn,
                            format!("попытка 1 не удалась: {e}; повтор через 2 с..."),
                        );
                        std::thread::sleep(Duration::from_secs(2));
                    } else {
                        core.state.lock().unwrap().error = Some(e.to_string());
                        events
                            .send(UiEvent::InitFailed {
                                message: e.to_string(),
                            })
                            .ok();
                        return;
                    }
                }
            }
        }
    });
}

/// Bass engine read: 0x0124, fallback 0x012C (bassBands-3 models). The byte
/// layout is undocumented — conservative parse; the raw reply always goes to
/// stderr so the exchange can be verified on a real device.
fn read_bass_bands(core: &Arc<Core>) -> Result<(), SessionError> {
    let read = |cmd: u16| -> Result<Option<Vec<(u8, i8)>>, SessionError> {
        match core.request(cmd, &[], REQ_TIMEOUT) {
            Ok((_, p)) => {
                eprintln!("[budgui] bass 0x{cmd:04X} reply: [{}]", codec::hex(&p));
                Ok(codec::parse_bass_status(&p))
            }
            Err(SessionError::Timeout { .. }) => Ok(None),
            Err(e) => Err(e),
        }
    };
    match read(0x0124)? {
        Some(bands) => {
            core.state.lock().unwrap().bass_bands = Some(bands);
            Ok(())
        }
        None => match read(0x012C)? {
            Some(bands) => {
                core.state.lock().unwrap().bass_bands = Some(bands);
                Ok(())
            }
            None => {
                note(core, "чтение баса (0x0124/0x012C) без ответа".into());
                Ok(())
            }
        },
    }
}

fn run_init(core: &Arc<Core>, events: &Sender<UiEvent>) -> Result<(), SessionError> {
    std::thread::sleep(Duration::from_millis(300)); // wait 300 ms after connect

    // 1. handshake — mandatory; without it the buds ignore everything
    set_step(core, "рукопожатие 0x0100 (bitmap возможностей)...");
    let (_, p) = core
        .request(0x0100, &[], HANDSHAKE_TIMEOUT)
        .map_err(|_| {
            SessionError::Init(format!(
                "рукопожатие 0x0100 без ответа — наушники в кейсе или выключены? \
                 неверный порт, или порт занят другим приложением"
            ))
        })?;
    if p.is_empty() || p[0] != 0 {
        return Err(SessionError::Init(format!(
            "рукопожатие отклонено: [{}]",
            codec::hex(&p)
        )));
    }
    let bitmap = p[1..].to_vec();
    core.state.lock().unwrap().bitmap = bitmap;
    std::thread::sleep(INIT_PACE);

    // 2. product id
    set_step(core, "product id 0x0103...");
    match core.request(0x0103, &[], REQ_TIMEOUT) {
        Ok((_, p)) => {
            if p.len() >= 4 && p[0] == 0 {
                let pid = (p[1] as u32) | ((p[2] as u32) << 8) | ((p[3] as u32) << 16);
                core.state.lock().unwrap().product_id = Some(pid);
            }
        }
        Err(SessionError::Timeout { .. }) => note(core, "0x0103 product id без ответа".into()),
        Err(e) => return Err(e),
    }
    std::thread::sleep(INIT_PACE);

    // 3. offered event codes
    set_step(core, "коды событий 0x0200...");
    match core.request(0x0200, &[], REQ_TIMEOUT) {
        Ok((_, p)) => {
            if !p.is_empty() && p[0] == 0 && p.len() >= 2 {
                let count = p[1] as usize;
                let codes = p[2..2 + count.min(p.len() - 2)].to_vec();
                core.state.lock().unwrap().offered_codes = codes;
            }
        }
        Err(SessionError::Timeout { .. }) => note(core, "0x0200 offered-codes без ответа".into()),
        Err(e) => return Err(e),
    }
    std::thread::sleep(INIT_PACE);

    // 4. subscribe: 0x0205 batch when the bitmap has bit 22, else 0x0201 per code
    let (bitmap, offered) = {
        let st = core.state.lock().unwrap();
        (st.bitmap.clone(), st.offered_codes.clone())
    };
    let desired = [0x01u8, 0x02, 0x03]; // battery, wear, ANC
    let codes: Vec<u8> = desired
        .iter()
        .copied()
        .filter(|c| offered.is_empty() || offered.contains(c))
        .collect();
    set_step(core, "подписка на события...");
    if bitmap.get(2).map(|b| b & 0x40 != 0).unwrap_or(false) {
        // capability bitmap bit 22 = byte 2, bit 6 (LSB-first within the byte)
        let mut body = vec![codes.len() as u8];
        body.extend_from_slice(&codes);
        match core.request(0x0205, &body, REQ_TIMEOUT) {
            Ok((_, p)) => note(
                core,
                format!(
                    "подписка 0x0205 {} → [{}]",
                    codes_hex(&codes),
                    codec::hex(&p)
                ),
            ),
            Err(SessionError::Timeout { .. }) => note(
                core,
                format!(
                    "подписка 0x0205 {} без ответа (push может работать)",
                    codes_hex(&codes)
                ),
            ),
            Err(e) => return Err(e),
        }
    } else {
        for &c in &codes {
            if let Err(e) = core.request(0x0201, &[c], Duration::from_secs(1)) {
                if !matches!(e, SessionError::Timeout { .. }) {
                    return Err(e);
                }
            }
        }
        note(core, format!("подписка 0x0201 поштучно {}", codes_hex(&codes)));
    }
    std::thread::sleep(INIT_PACE);

    // 5. reads (tolerant: some models leave some unanswered)
    set_step(core, "чтение состояний...");
    let mut body = vec![tables::STATUS_QUERY_IDS.len() as u8];
    body.extend_from_slice(&tables::STATUS_QUERY_IDS);
    read_step(core, 0x010D, &body, "тумблеры", parse_switches_reply)?;
    read_step(core, 0x010C, &[0x01, 0x01], "ANC", |st, p| {
        if let Some(m) = codec::parse_anc_mask(p) {
            st.anc_mask = Some(m);
        }
    })?;
    read_step(core, 0x0130, &[], "громкость подсказок", |_st, _p| {})?;
    read_step(core, 0x0106, &[], "батарея", |st, p| {
        if let Some(b) = codec::parse_battery(p) {
            st.battery = b;
        }
    })?;
    read_step(core, 0x0109, &[], "надевание", |st, p| {
        if let Some(w) = codec::parse_wear(p) {
            st.wear = w;
        }
    })?;
    read_step(core, 0x0108, &[], "жесты", |st, p| {
        match codec::parse_gestures(p) {
            Some(g) => st.gestures = g,
            None => eprintln!("[budgui] 0x0108: unparsed table: [{}]", codec::hex(p)),
        }
    })?;
    read_step(core, 0x0105, &[], "прошивка", |st, p| {
        if let Some((t, raw)) = codec::parse_firmware(p) {
            st.firmware = t;
            st.firmware_raw = raw;
        }
    })?;
    std::thread::sleep(INIT_PACE);

    // extra reads for the GUI (not in the Python init): EQ + spatial type
    read_step(core, 0x010F, &[], "EQ", |st, p| {
        if !p.is_empty() && p[0] == 0 && p.len() >= 2 {
            st.eq_id = Some(p[1]);
        }
    })?;
    read_step(core, 0x0122, &[], "свой EQ", |st, p| {
        eprintln!("[budgui] 0x0122 reply: [{}]", codec::hex(p));
        if let Some(list) = codec::parse_custom_eq_list(p) {
            st.custom_eqs = list;
        }
    })?;
    read_step(core, 0x0110, &[], "высокая громкость", |st, p| {
        if let Some(v) = codec::parse_flag_u8(p) {
            st.high_vol = Some(v != 0);
        }
    })?;
    read_step(core, 0x0111, &[], "автоотключение", |st, p| {
        if let Some(m) = codec::parse_flag_u8(p) {
            st.auto_off = Some(m);
        }
    })?;
    read_step(core, 0x0128, &[], "время использования", parse_use_time_reply)?;
    match core.request(0x012A, &[], Duration::from_millis(1200)) {
        Ok((_, p)) => {
            if !p.is_empty() && p[0] == 0 && p.len() >= 2 {
                core.state.lock().unwrap().spatial_type = Some(p[1]);
            }
        }
        Err(SessionError::Timeout { .. }) => {
            // realme quirk: 0x012A may never be answered; use switch 1B
        }
        Err(e) => return Err(e),
    }
    // bass engine: 0x0124, fallback 0x012C (bassBands-3 models)
    read_bass_bands(core)?;
    let _ = events; // events used via note()/log() above
    Ok(())
}

/// Re-read battery/ANC/EQ/wear/firmware/switches into the state.
pub fn task_refresh_all(core: Arc<Core>, events: Sender<UiEvent>) {
    task_wrap(&core, &events, TaskKind::Refresh, |core, _events| {
        let ids = {
            let mut body = vec![tables::STATUS_QUERY_IDS.len() as u8];
            body.extend_from_slice(&tables::STATUS_QUERY_IDS);
            body
        };
        let mut failed = 0;
        let steps: [(&str, u16, Vec<u8>); 11] = [
            ("батарея", 0x0106, vec![]),
            ("ANC", 0x010C, vec![0x01, 0x01]),
            ("EQ", 0x010F, vec![]),
            ("надевание", 0x0109, vec![]),
            ("прошивка", 0x0105, vec![]),
            ("тумблеры", 0x010D, ids),
            ("высокая громкость", 0x0110, vec![]),
            ("автоотключение", 0x0111, vec![]),
            ("жесты", 0x0108, vec![]),
            ("свой EQ", 0x0122, vec![]),
            ("время использования", 0x0128, vec![]),
        ];
        for (name, cmd, payload) in steps {
            let r = read_step(
                core,
                cmd,
                &payload,
                name,
                |st, p| match cmd {
                    0x0106 => {
                        if let Some(b) = codec::parse_battery(p) {
                            st.battery = b;
                        }
                    }
                    0x010C => {
                        if let Some(m) = codec::parse_anc_mask(p) {
                            st.anc_mask = Some(m);
                        }
                    }
                    0x010F => {
                        if !p.is_empty() && p[0] == 0 && p.len() >= 2 {
                            st.eq_id = Some(p[1]);
                        }
                    }
                    0x0109 => {
                        if let Some(w) = codec::parse_wear(p) {
                            st.wear = w;
                        }
                    }
                    0x0105 => {
                        if let Some((t, raw)) = codec::parse_firmware(p) {
                            st.firmware = t;
                            st.firmware_raw = raw;
                        }
                    }
                    0x010D => parse_switches_reply(st, p),
                    0x0110 => {
                        if let Some(v) = codec::parse_flag_u8(p) {
                            st.high_vol = Some(v != 0);
                        }
                    }
                    0x0111 => {
                        if let Some(m) = codec::parse_flag_u8(p) {
                            st.auto_off = Some(m);
                        }
                    }
                    0x0108 => {
                        if let Some(g) = codec::parse_gestures(p) {
                            st.gestures = g;
                        }
                    }
                    0x0122 => {
                        eprintln!("[budgui] 0x0122 reply: [{}]", codec::hex(p));
                        if let Some(list) = codec::parse_custom_eq_list(p) {
                            st.custom_eqs = list;
                        }
                    }
                    0x0128 => parse_use_time_reply(st, p),
                    _ => {}
                },
            );
            if r.is_err() {
                failed += 1;
            }
        }
        {
            // refresh re-reads the device truth: stale write errors no longer apply
            let mut st = core.state.lock().unwrap();
            st.anc_error = None;
            st.eq_error = None;
        }
        // spatial type re-read: 0x012A may never answer (Air8 Pro quirk)
        if let Ok((_, p)) = core.request(0x012A, &[], Duration::from_millis(1200)) {
            if !p.is_empty() && p[0] == 0 && p.len() >= 2 {
                core.state.lock().unwrap().spatial_type = Some(p[1]);
            }
        }
        // bass engine re-read (0x0124, fallback 0x012C)
        if read_bass_bands(core).is_err() {
            failed += 1;
        }
        if failed == 0 {
            core.log(LogLevel::Ok, "данные обновлены".into());
        } else {
            core.log(
                LogLevel::Warn,
                format!("обновлено с ошибками: {failed} запросов без ответа"),
            );
        }
    });
}

/// Set ANC mode (mask form first, per-bud form as fallback), then read back.
pub fn task_set_anc(core: Arc<Core>, events: Sender<UiEvent>, mask: u8) {
    task_wrap(&core, &events, TaskKind::Anc, |core, _events| {
        // old value for the "old -> new" log
        let old = core
            .request(0x010C, &[0x01, 0x01], DEFAULT_TIMEOUT)
            .ok()
            .and_then(|(_, p)| codec::parse_anc_mask(&p));
        // mask form (public doc; Air7 Pro tested): 0x0404 01 01 <mask LE>
        let mut payload = vec![0x01, 0x01];
        payload.extend(codec::anc_mask_bytes(mask as u32));
        let st1 = match core.request_status(0x0404, &payload, DEFAULT_TIMEOUT) {
            Ok(s) => s,
            Err(e) => {
                core.log(LogLevel::Error, format!("ANC: {e}"));
                core.state.lock().unwrap().anc_error =
                    Some(format!("ANC не установлен: {e}"));
                return;
            }
        };
        if st1 != 0 {
            // per-bud form (realme Link APK): 0x0404 <L> <R> <level>
            core.log(
                LogLevel::Warn,
                format!("маска-форма отклонена (статус {st1:02X}); пробую по-будную форму..."),
            );
            match core.request_status(0x0404, &[0x01, 0x01, mask], DEFAULT_TIMEOUT) {
                Ok(0) => {}
                Ok(st2) => {
                    core.log(
                        LogLevel::Error,
                        format!(
                            "установка ANC не удалась: маска статус {st1:02X}, \
                             по-будная статус {st2:02X}"
                        ),
                    );
                    core.state.lock().unwrap().anc_error = Some(anc_reject_message(st2));
                    return;
                }
                Err(e) => {
                    core.log(LogLevel::Error, format!("ANC: {e}"));
                    core.state.lock().unwrap().anc_error =
                        Some(format!("ANC не установлен: {e}"));
                    return;
                }
            }
        }
        // write accepted (either form) — clear the stale error
        core.state.lock().unwrap().anc_error = None;
        // always read back
        std::thread::sleep(Duration::from_millis(300));
        match core.request(0x010C, &[0x01, 0x01], DEFAULT_TIMEOUT) {
            Ok((_, p)) => {
                let new = codec::parse_anc_mask(&p);
                let old_s = old.map(tables::anc_name).unwrap_or("?".into());
                let new_s = new.map(tables::anc_name).unwrap_or("?".into());
                core.log(
                    LogLevel::Ok,
                    format!("ANC: {old_s} → {new_s} (обратное чтение)"),
                );
                if new != Some(mask as u32) {
                    core.log(
                        LogLevel::Warn,
                        "предупреждение: обратное чтение отличается от записанного — \
                         наушники отбросили значение"
                            .into(),
                    );
                    // persistent visible error near ANC (cosmetic fix): the
                    // device ACKed but did not apply — usually buds not in ears.
                    core.state.lock().unwrap().anc_error = Some(format!(
                        "ANC не применён: наушники отбросили значение (текущий: {new_s}) — \
                         вероятно, не в ушах"
                    ));
                }
                core.state.lock().unwrap().anc_mask = new;
            }
            Err(e) => core.log(LogLevel::Error, format!("обратное чтение ANC: {e}")),
        }
    });
}

/// Set EQ preset id, then read back.
pub fn task_set_eq(core: Arc<Core>, events: Sender<UiEvent>, id: u8) {
    task_wrap(&core, &events, TaskKind::Eq, |core, _events| {
        match core.request_status(0x0406, &[id], DEFAULT_TIMEOUT) {
            Ok(0) => {}
            Ok(st) => {
                core.log(
                    LogLevel::Error,
                    format!("EQ: установка отклонена, статус {st:02X}"),
                );
                core.state.lock().unwrap().eq_error = Some(eq_reject_message(st));
                return;
            }
            Err(e) => {
                core.log(LogLevel::Error, format!("EQ: {e}"));
                core.state.lock().unwrap().eq_error = Some(format!("EQ не установлен: {e}"));
                return;
            }
        }
        // write accepted — clear the stale error
        core.state.lock().unwrap().eq_error = None;
        std::thread::sleep(Duration::from_millis(300));
        match core.request(0x010F, &[], DEFAULT_TIMEOUT) {
            Ok((_, p)) => {
                let cur = if !p.is_empty() && p[0] == 0 && p.len() >= 2 {
                    Some(p[1])
                } else {
                    None
                };
                let cur_name = cur.map(tables::eq_name).unwrap_or("?".into());
                core.log(
                    LogLevel::Ok,
                    format!("EQ → {cur_name} (обратное чтение)"),
                );
                if cur != Some(id) {
                    core.log(
                        LogLevel::Warn,
                        "предупреждение: обратное чтение отличается — наушники отбросили значение"
                            .into(),
                    );
                }
                core.state.lock().unwrap().eq_id = cur;
            }
            Err(e) => core.log(LogLevel::Error, format!("обратное чтение EQ: {e}")),
        }
    });
}

/// Set a feature switch (0x0403), then read back. Dangerous ids (0x05/0x17)
/// require `forced` — the UI only passes it after the warning dialog.
pub fn task_set_switch(core: Arc<Core>, events: Sender<UiEvent>, id: u8, on: bool, forced: bool) {
    task_wrap(&core, &events, TaskKind::Switch(id), move |core, _events| {
        let name = tables::switch_name(id);
        if tables::DANGEROUS_SWITCHES.contains(&id) && !forced {
            core.log(
                LogLevel::Error,
                format!(
                    "ОТКАЗ: тумблер 0x{id:02X} ({name}) — энергосбережение перезагружает \
                     наушники (~12 с потери связи). Подтвердите через диалог в интерфейсе."
                ),
            );
            return;
        }
        // read old state
        let old = read_switch(core, id);
        if id == 0x18 {
            core.log(
                LogLevel::Info,
                "примечание: Hi-Res (0x18) с ПК обычно отвечает статусом 02 — нужен \
                 телефон с LDAC/LHDC"
                    .into(),
            );
        }
        let val = if on { 1u8 } else { 0 };
        let st = match core.request_status(0x0403, &[id, val], DEFAULT_TIMEOUT) {
            Ok(s) => s,
            Err(e) => {
                core.log(LogLevel::Error, format!("тумблер 0x{id:02X}: {e}"));
                return;
            }
        };
        if st != 0 {
            let meaning = match st {
                0x01 => "наушники не знают этот id",
                0x02 => "наушники отклоняют сейчас (условие)",
                _ => "отклонено",
            };
            core.log(
                LogLevel::Warn,
                format!("установка 0x{id:02X} → статус {st:02X} ({meaning})"),
            );
            return;
        }
        std::thread::sleep(Duration::from_millis(400));
        let new = read_switch(core, id);
        let fmt = |v: Option<u8>| match v {
            Some(0) => "выкл".to_string(),
            Some(_) => "вкл".to_string(),
            None => "?".to_string(),
        };
        core.log(
            LogLevel::Ok,
            format!(
                "тумблер 0x{id:02X} ({name}): {} → {} (обратное чтение)",
                fmt(old),
                fmt(new)
            ),
        );
        if new != Some(val) {
            core.log(
                LogLevel::Warn,
                "предупреждение: обратное чтение отличается — наушники отбросили значение"
                    .into(),
            );
        }
        core.state
            .lock()
            .unwrap()
            .switches
            .insert(id, new.unwrap_or(val));
    });
}

/// Spatial/3D toggle. Bitmap bit 47 -> 0x0422 type (read back via 0x012A,
/// which realme may not answer); else feature switch 1B on/off.
pub fn task_set_spatial(core: Arc<Core>, events: Sender<UiEvent>, on: bool) {
    task_wrap(&core, &events, TaskKind::Spatial, move |core, _events| {
        let t = if on { 1u8 } else { 0 }; // 0=off, 1=fixed (1B has no head-tracking variant)
        let bit47 = core.state_snapshot().bit(47);
        if bit47 {
            core.log(
                LogLevel::Info,
                format!("битмап бит 47 установлен → пишу 0x0422 тип {t}"),
            );
            match core.request_status(0x0422, &[t], DEFAULT_TIMEOUT) {
                Ok(0) => {
                    std::thread::sleep(Duration::from_millis(300));
                    match core.request(0x012A, &[], Duration::from_millis(1200)) {
                        Ok((_, p)) => {
                            if !p.is_empty() && p[0] == 0 && p.len() >= 2 {
                                core.log(
                                    LogLevel::Ok,
                                    format!("spatial: обратное чтение тип {}", p[1]),
                                );
                                core.state.lock().unwrap().spatial_type = Some(p[1]);
                                return;
                            }
                            core.log(
                                LogLevel::Warn,
                                "0x0422 принят, но 0x012A без ответа (quirk Air7 Pro)".into(),
                            );
                        }
                        Err(SessionError::Timeout { .. }) => core.log(
                            LogLevel::Warn,
                            "0x0422 принят; 0x012A без ответа (quirk Air7 Pro)".into(),
                        ),
                        Err(e) => core.log(LogLevel::Error, format!("0x012A: {e}")),
                    }
                }
                Ok(st) => {
                    core.log(
                        LogLevel::Warn,
                        format!("0x0422 статус {st:02X}; пробую фичу 1B"),
                    );
                }
                Err(e) => {
                    core.log(LogLevel::Error, format!("0x0422: {e}"));
                    return;
                }
            }
        }
        // feature 1B path (realme): on/off only
        let val = if on { 1u8 } else { 0 };
        match core.request_status(0x0403, &[0x1B, val], DEFAULT_TIMEOUT) {
            Ok(0) => {}
            Ok(st) => {
                core.log(LogLevel::Warn, format!("0x0403 1B установка → статус {st:02X}"));
                return;
            }
            Err(e) => {
                core.log(LogLevel::Error, format!("0x0403 1B: {e}"));
                return;
            }
        }
        std::thread::sleep(Duration::from_millis(400));
        let new = read_switch(core, 0x1B);
        let fmt = |v: Option<u8>| match v {
            Some(0) => "выкл".to_string(),
            Some(_) => "вкл".to_string(),
            None => "?".to_string(),
        };
        core.log(
            LogLevel::Ok,
            format!(
                "spatial: 1B {} → обратное чтение {}",
                if val != 0 { "вкл" } else { "выкл" },
                fmt(new)
            ),
        );
        core.state
            .lock()
            .unwrap()
            .switches
            .insert(0x1B, new.unwrap_or(val));
    });
}

/// Find-my-earbuds: 0x0400 [01] start / [00] stop — the buds play a sound.
pub fn task_find_buds(core: Arc<Core>, events: Sender<UiEvent>, on: bool) {
    task_wrap(&core, &events, TaskKind::FindBuds, move |core, _events| {
        let val = if on { 1u8 } else { 0 };
        match core.request_status(0x0400, &[val], DEFAULT_TIMEOUT) {
            Ok(0) => core.log(
                LogLevel::Ok,
                format!(
                    "поиск наушников: звук {}",
                    if on { "включён (0x0400 01)" } else { "остановлен (0x0400 00)" }
                ),
            ),
            Ok(st) => core.log(LogLevel::Warn, format!("0x0400 → статус {st:02X}")),
            Err(e) => core.log(LogLevel::Error, format!("0x0400: {e}")),
        }
    });
}

/// Auto power-off timer: 0x040A [minutes], read back via 0x0111. On readback
/// timeout the state is left untouched — the UI falls back to the last chosen
/// preset and shows the «(нет ответа)» marker.
pub fn task_set_auto_off(core: Arc<Core>, events: Sender<UiEvent>, minutes: u8) {
    task_wrap(&core, &events, TaskKind::AutoOff, move |core, _events| {
        match core.request_status(0x040A, &[minutes], DEFAULT_TIMEOUT) {
            Ok(0) => {}
            Ok(st) => {
                core.log(LogLevel::Warn, format!("0x040A → статус {st:02X}"));
                return;
            }
            Err(e) => {
                core.log(LogLevel::Error, format!("0x040A: {e}"));
                return;
            }
        }
        std::thread::sleep(Duration::from_millis(400));
        match core.request(0x0111, &[], REQ_TIMEOUT) {
            Ok((_, p)) => match codec::parse_flag_u8(&p) {
                Some(m) => {
                    core.state.lock().unwrap().auto_off = Some(m);
                    core.log(LogLevel::Ok, format!("автоотключение: {m} мин (обратное чтение)"));
                }
                None => core.log(
                    LogLevel::Warn,
                    format!("0x0111 без разбора: [{}]", codec::hex(&p)),
                ),
            },
            Err(SessionError::Timeout { .. }) => {
                core.log(LogLevel::Warn, "0x040A принят; 0x0111 без ответа".into());
            }
            Err(e) => core.log(LogLevel::Error, format!("0x0111: {e}")),
        }
    });
}

/// High volume: 0x0407 [01/00], read back via 0x0110. On readback timeout the
/// written value is kept (optimistic toggle) — the log says so.
pub fn task_set_high_vol(core: Arc<Core>, events: Sender<UiEvent>, on: bool) {
    task_wrap(&core, &events, TaskKind::HighVol, move |core, _events| {
        let val = if on { 1u8 } else { 0 };
        match core.request_status(0x0407, &[val], DEFAULT_TIMEOUT) {
            Ok(0) => {}
            Ok(st) => {
                core.log(LogLevel::Warn, format!("0x0407 → статус {st:02X}"));
                return;
            }
            Err(e) => {
                core.log(LogLevel::Error, format!("0x0407: {e}"));
                return;
            }
        }
        std::thread::sleep(Duration::from_millis(400));
        match core.request(0x0110, &[], REQ_TIMEOUT) {
            Ok((_, p)) => match codec::parse_flag_u8(&p) {
                Some(v) => {
                    core.state.lock().unwrap().high_vol = Some(v != 0);
                    core.log(
                        LogLevel::Ok,
                        format!(
                            "высокая громкость: {} (обратное чтение)",
                            if v != 0 { "вкл" } else { "выкл" }
                        ),
                    );
                }
                None => core.log(
                    LogLevel::Warn,
                    format!("0x0110 без разбора: [{}]", codec::hex(&p)),
                ),
            },
            Err(SessionError::Timeout { .. }) => {
                core.state.lock().unwrap().high_vol = Some(on);
                core.log(
                    LogLevel::Warn,
                    "0x0407 принят; 0x0110 без ответа — показано заданное значение".into(),
                );
            }
            Err(e) => core.log(LogLevel::Error, format!("0x0110: {e}")),
        }
    });
}

/// Bass band level (QuickBuds form): 0x041B `FB 05 <level s8> <band>`. No
/// readback — the 0x0124 layout is undocumented; TX and status go to stderr
/// and the log for device verification.
pub fn task_set_bass(core: Arc<Core>, events: Sender<UiEvent>, band: u8, level: i8) {
    task_wrap(&core, &events, TaskKind::Bass, move |core, _events| {
        let payload = codec::bass_band_payload(level, band);
        eprintln!("[budgui] bass TX 0x041B [{}]", codec::hex(&payload));
        match core.request_status(0x041B, &payload, DEFAULT_TIMEOUT) {
            Ok(0) => {
                eprintln!("[budgui] bass OK: band {band} level {level}");
                core.log(
                    LogLevel::Ok,
                    format!("бас: полоса {band}, уровень {level:+} — записано"),
                );
            }
            Ok(st) => {
                eprintln!("[budgui] bass status {st:02X}: band {band} level {level}");
                core.log(LogLevel::Warn, format!("0x041B → статус {st:02X}"));
            }
            Err(e) => {
                eprintln!("[budgui] bass error: {e}");
                core.log(LogLevel::Error, format!("0x041B: {e}"));
            }
        }
    });
}

/// Spatial mode (radio path): 0x0422 type 0/1/2 + 0x012A readback — used when
/// 0x012A answers (spatial_type known). task_set_spatial keeps the 1B pill path.
pub fn task_set_spatial_mode(core: Arc<Core>, events: Sender<UiEvent>, t: u8) {
    task_wrap(&core, &events, TaskKind::SpatialMode, move |core, _events| {
        match core.request_status(0x0422, &[t], DEFAULT_TIMEOUT) {
            Ok(0) => {}
            Ok(st) => {
                core.log(LogLevel::Warn, format!("0x0422 → статус {st:02X}"));
                return;
            }
            Err(e) => {
                core.log(LogLevel::Error, format!("0x0422: {e}"));
                return;
            }
        }
        std::thread::sleep(Duration::from_millis(300));
        match core.request(0x012A, &[], Duration::from_millis(1200)) {
            Ok((_, p)) => {
                if !p.is_empty() && p[0] == 0 && p.len() >= 2 {
                    core.state.lock().unwrap().spatial_type = Some(p[1]);
                    core.log(
                        LogLevel::Ok,
                        format!("spatial: режим {t}, обратное чтение тип {}", p[1]),
                    );
                } else {
                    core.log(LogLevel::Warn, "0x0422 принят; 0x012A без разбора".into());
                }
            }
            Err(SessionError::Timeout { .. }) => {
                core.state.lock().unwrap().spatial_type = Some(t);
                core.log(
                    LogLevel::Warn,
                    "0x0422 принят; 0x012A без ответа — показано заданное значение".into(),
                );
            }
            Err(e) => core.log(LogLevel::Error, format!("0x012A: {e}")),
        }
    });
}

/// Gesture table write (0x0401, whole table) with mandatory read-back verify:
/// 0x0108 is re-read and compared — the ack alone is not proof (known-protocols
/// §5). On mismatch the device truth wins: state gets the read-back table and
/// the UI mirror follows it (revert). Whole table hex-logged before/after.
pub fn task_set_gestures(core: Arc<Core>, events: Sender<UiEvent>, table: Vec<(u8, u8, u8, u8)>) {
    task_wrap(&core, &events, TaskKind::Gestures, move |core, _events| {
        let payload = codec::gestures_write_payload(&table);
        eprintln!("[budgui] 0x0401 write: [{}]", codec::hex(&payload));
        match core.request_status(0x0401, &payload, DEFAULT_TIMEOUT) {
            Ok(0) => {}
            Ok(st) => {
                core.log(
                    LogLevel::Error,
                    format!("жесты: запись отклонена, статус {st:02X}"),
                );
                return;
            }
            Err(e) => {
                core.log(LogLevel::Error, format!("жесты: {e}"));
                return;
            }
        }
        std::thread::sleep(Duration::from_millis(300));
        match core.request(0x0108, &[], DEFAULT_TIMEOUT) {
            Ok((_, p)) => {
                eprintln!("[budgui] 0x0108 read-back: [{}]", codec::hex(&p));
                match codec::parse_gestures(&p) {
                    Some(read) if read == table => {
                        core.log(
                            LogLevel::Ok,
                            format!(
                                "жесты сохранены ({} слотов, сверено с устройством)",
                                table.len()
                            ),
                        );
                        core.state.lock().unwrap().gestures = table;
                    }
                    Some(read) => {
                        core.log(
                            LogLevel::Error,
                            "жесты: расхождение после записи — показано состояние устройства".into(),
                        );
                        core.state.lock().unwrap().gestures = read;
                    }
                    None => {
                        core.log(
                            LogLevel::Error,
                            format!(
                                "жесты: запись принята, но 0x0108 не разобран: [{}]",
                                codec::hex(&p)
                            ),
                        );
                    }
                }
            }
            Err(e) => {
                core.log(
                    LogLevel::Error,
                    format!("жесты: запись принята, но 0x0108 не прочитан: {e}"),
                );
            }
        }
    });
}

/// Custom-EQ write (0x0418): act 01=add / 02=save / 03=delete. The min/max bytes
/// are undocumented — the ±6 dB band range is sent (logged). After the write the
/// list is re-read (0x0122) so the UI shows the device truth.
pub fn task_custom_eq(
    core: Arc<Core>,
    events: Sender<UiEvent>,
    act: u8,
    eq_id: u8,
    name: String,
    bands: Vec<(u16, i8)>,
) {
    task_wrap(&core, &events, TaskKind::CustomEq, move |core, _events| {
        let payload = codec::custom_eq_write_payload(
            act,
            codec::CUSTOM_EQ_MIN_GAIN,
            codec::CUSTOM_EQ_MAX_GAIN,
            eq_id,
            &name,
            &bands,
        );
        let act_name = match act {
            0x01 => "добавление",
            0x02 => "сохранение",
            0x03 => "удаление",
            _ => "запись",
        };
        eprintln!(
            "[budgui] 0x0418 write ({act_name}, eqId {eq_id}): [{}]",
            codec::hex(&payload)
        );
        match core.request_status(0x0418, &payload, DEFAULT_TIMEOUT) {
            Ok(0) => {
                core.log(
                    LogLevel::Ok,
                    format!("свой EQ: {act_name} eqId {eq_id} принят"),
                );
            }
            Ok(st) => {
                core.log(
                    LogLevel::Error,
                    format!("свой EQ: {act_name} отклонён, статус {st:02X}"),
                );
                return;
            }
            Err(e) => {
                core.log(LogLevel::Error, format!("свой EQ: {e}"));
                return;
            }
        }
        std::thread::sleep(Duration::from_millis(300));
        match core.request(0x0122, &[], DEFAULT_TIMEOUT) {
            Ok((_, p)) => {
                eprintln!("[budgui] 0x0122 re-read: [{}]", codec::hex(&p));
                if let Some(list) = codec::parse_custom_eq_list(&p) {
                    core.state.lock().unwrap().custom_eqs = list;
                }
            }
            Err(e) => {
                core.log(
                    LogLevel::Warn,
                    format!("свой EQ: список не перечитан: {e}"),
                );
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn st_with_wear(wear: Vec<(u8, u8)>) -> DeviceState {
        DeviceState {
            wear,
            ..Default::default()
        }
    }

    #[test]
    fn buds_in_ears_true_when_worn() {
        assert!(buds_in_ears(&st_with_wear(vec![(1, 3), (2, 3)])));
        // «в ухе (крышка открыта)» = 7
        assert!(buds_in_ears(&st_with_wear(vec![(2, 7)])));
    }

    #[test]
    fn buds_in_ears_false_when_out_or_in_case() {
        // вне уха (1) / вне уха с открытой крышкой (5)
        assert!(!buds_in_ears(&st_with_wear(vec![(1, 1), (2, 5)])));
        // в кейсе (0) / крышка открыта (4)
        assert!(!buds_in_ears(&st_with_wear(vec![(1, 0), (2, 0), (3, 4)])));
        // надевание ещё не прочитано
        assert!(!buds_in_ears(&st_with_wear(vec![])));
    }

    #[test]
    fn buds_in_ears_mixed() {
        // L в ухе, R вне уха: подсказки не должно быть
        assert!(buds_in_ears(&st_with_wear(vec![(1, 3), (2, 1)])));
    }

    #[test]
    fn reject_messages_carry_hint_and_status() {
        let m = anc_reject_message(0x0E);
        assert!(m.starts_with("ANC не установлен:"), "{m}");
        assert!(m.contains("сначала наденьте наушник"), "{m}");
        assert!(m.contains("0x0E"), "{m}");
        assert!(anc_reject_message(0x01).contains("не знают"));
        assert!(anc_reject_message(0x77).contains("отклонён"));
        let e = eq_reject_message(0x03);
        assert!(e.starts_with("EQ не установлен:"), "{e}");
        assert!(e.contains("0x03"), "{e}");
    }
}