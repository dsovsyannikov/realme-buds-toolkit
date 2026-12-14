//! budgui — GUI control panel for Realme Buds Air8 Pro (OPOv1 over BT SPP).
//! Port of the verified Python client opo_client.py.
//!
//! Usage:
//!   budgui [--port P]           open the GUI window (--port pre-fills the port and auto-connects)
//!   budgui --smoke [--port P]  headless connect -> init -> info -> battery ->
//!                              no-op write round-trips -> disconnect, print, exit
//!   budgui --list-ports        print available serial ports and exit

#![windows_subsystem = "windows"]

mod app;
mod codec;
mod ports;
mod session;
mod tables;

use std::sync::{mpsc, Arc, Mutex};

use session::{DeviceState, LogLevel, Session, UiEvent};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut port_arg: Option<String> = None;
    let mut smoke = false;
    let mut list = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--smoke" => smoke = true,
            "--list-ports" => list = true,
            "--port" => {
                i += 1;
                if i < args.len() {
                    port_arg = Some(args[i].clone());
                }
            }
            a if a.starts_with("--port=") => port_arg = Some(a["--port=".len()..].to_string()),
            other => {
                eprintln!(
                    "неизвестный аргумент: {other} (доступно: --smoke, --list-ports, --port <порт>)"
                );
                std::process::exit(2);
            }
        }
        i += 1;
    }

    if list {
        for p in ports::list_ports() {
            println!(
                "{}\t{}\t{}",
                p.port,
                if p.bluetooth { "[BT]" } else { "[--]" },
                p.display
            );
        }
        return;
    }

    if smoke {
        match smoke_run(port_arg.as_deref().unwrap_or("COM4")) {
            Ok(()) => {}
            Err(e) => {
                eprintln!("smoke: {e}");
                std::process::exit(1);
            }
        }
        return;
    }

    let native_options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_inner_size([900.0, 800.0])
            .with_title("BudGUI — Realme Buds Air8 Pro"),
        ..Default::default()
    };
    if let Err(e) = eframe::run_native(
        "budgui",
        native_options,
        Box::new(|cc| {
            let app = app::BudApp::new(cc, port_arg);
            Ok(Box::new(app) as Box<dyn eframe::App>)
        }),
    ) {
        eprintln!("eframe: {e}");
        std::process::exit(1);
    }
}

// ---------------------------------------------------------------- smoke mode

fn level_tag(level: LogLevel) -> &'static str {
    match level {
        LogLevel::Info => "инфо  ",
        LogLevel::Ok => "ок     ",
        LogLevel::Warn => "warn   ",
        LogLevel::Error => "ОШИБКА",
        LogLevel::Push => "push   ",
    }
}

/// Headless verification run: connect -> init -> info/battery/ANC/EQ/switches
/// -> no-op write round-trips (write the CURRENT value back; user settings are
/// not changed) -> disconnect -> verify the port was released.
fn smoke_run(port_name: &str) -> Result<(), String> {
    println!("== budgui --smoke: порт {port_name} ==");
    let state = Arc::new(Mutex::new(DeviceState::default()));
    let (tx, rx) = mpsc::channel::<UiEvent>();
    let mut session = Session::connect(port_name, Arc::clone(&state), tx.clone())
        .map_err(|e| format!("{e}\n{}", session::TRANSPORT_HINT))?;
    let core = Arc::clone(&session.core);

    println!("порт открыт; инициализация...");
    session::task_init(Arc::clone(&core), tx.clone());
    drain_logs(&rx);

    let init_err = state.lock().unwrap().error.clone();
    if let Some(err) = init_err {
        println!("ОШИБКА инициализации: {err}");
        drop(session); // lock already released — shutdown() can take it
        return Err(err);
    }
    {
        let st = state.lock().unwrap();
        let pid = st
            .product_id
            .map(|p| format!("0x{p:06X}"))
            .unwrap_or_else(|| "(нет ответа)".into());
        let model = st
            .product_id
            .and_then(tables::model_name)
            .unwrap_or("модель неизвестна");
        println!("Product id : {pid} ({model})");
        println!(
            "Битмап     : {} ({} бит, LSB-first)",
            codec::hex_up(&st.bitmap),
            st.bitmap.len() * 8
        );
        println!(
            "Прошивка   : {}   (raw: {})",
            tables::fmt_firmware(&st.firmware),
            st.firmware_raw
        );
        for (part, lvl, ch) in &st.battery {
            println!(
                "Батарея    : {} {}%{}",
                tables::part_name(*part),
                lvl,
                if *ch { " (зарядка)" } else { "" }
            );
        }
        println!(
            "ANC        : {}",
            st.anc_mask
                .map(tables::anc_name)
                .unwrap_or_else(|| "(нет ответа)".into())
        );
        println!(
            "EQ         : {}",
            st.eq_id
                .map(tables::eq_name)
                .unwrap_or_else(|| "(нет ответа)".into())
        );
        let mut sw: Vec<String> = st
            .switches
            .iter()
            .map(|(id, v)| format!("0x{id:02X}={v}"))
            .collect();
        sw.sort();
        println!("Тумблеры   : {}", sw.join(" "));
    }

    // -- write-path exercise: no-op writes (current value written back) --
    println!("-- пробная запись (no-op: записывается ТЕКУЩЕЕ значение) --");
    // bind values FIRST: an `if let` over `state.lock()...` would hold the
    // mutex for the whole block and deadlock task_wrap's state lock.
    let anc_now = state.lock().unwrap().anc_mask;
    if let Some(m) = anc_now {
        session::task_set_anc(Arc::clone(&core), tx.clone(), m as u8);
    }
    let eq_now = state.lock().unwrap().eq_id;
    if let Some(id) = eq_now {
        session::task_set_eq(Arc::clone(&core), tx.clone(), id);
    }
    let sw4 = state.lock().unwrap().switches.get(&0x04).copied();
    if let Some(v) = sw4 {
        session::task_set_switch(Arc::clone(&core), tx.clone(), 0x04, v != 0, false);
    }
    drain_logs(&rx);

    session.shutdown();
    println!("порт закрыт; выход");

    // verify the port really was released
    match serialport::new(port_name, session::BAUD).open() {
        Ok(p) => {
            drop(p);
            println!("проверка: порт освобождён корректно");
        }
        Err(e) => println!("проверка: порт не открылся повторно ({e}) — возможно, ещё освобождается"),
    }
    Ok(())
}

fn drain_logs(rx: &mpsc::Receiver<UiEvent>) {
    while let Ok(ev) = rx.try_recv() {
        if let UiEvent::Log { level, text } = ev {
            println!("[{}] {text}", level_tag(level));
        }
    }
}