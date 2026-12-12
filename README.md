# Realme Buds Toolkit

Reverse engineering of the Realme TWS earbuds protocol (example device: Realme Buds Air8 Pro):
Windows GUI, CLI, and protocol notes.

**English** | [Русский](README.ru.md)

## Contents

| Path | What it is |
|---|---|
| `budgui/` | GUI (Rust + egui/eframe): ANC, EQ, spatial audio, switches, battery, event log |
| `opo_client.py` | CLI: info, battery, ANC/EQ, wear detection, firmware, switches, raw frames |
| `research/` | Protocol notes, GUI design review, WSL findings; `combridge.py` — COM↔TCP bridge |
| `tools/ocr.ps1` | Text recognition from screenshots (Windows OCR) |
| `ble_scan.py`, `rfcomm_probe.py`, `rfcomm_probe.ps1` | BLE/SPP transport research scripts |

## Building and running the GUI

### Windows

Rust with the MSVC toolchain:

```
cd budgui
cargo build --release
target\release\budgui.exe --port COM4
```

`COM4` is the earbuds' Bluetooth SPP port (Device Manager → Bluetooth → device properties →
outgoing port). A prebuilt package is available as `budgui-win.zip` (exe + `run.bat` + README).

### Linux

Build — **verified** (compiles in WSL2 Ubuntu; the code is cross-platform, `windows-sys` is
only used under `cfg(windows)`):

```bash
# toolchain (if missing)
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y && source $HOME/.cargo/env
# system dependencies (eframe + serialport)
sudo apt-get install libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev \
    libxkbcommon-dev libssl-dev libudev-dev
cd budgui && cargo build --release
```

`libudev-dev` is required by the `serialport` crate — without it the build fails with
"Package libudev not found".

Running:

- **Native Linux with a working GPU**: the GUI should display normally (untested on
  bare metal — no test hardware; both wgpu and glow renderers need EGL/GLX, which native
  systems provide). Port: `/dev/rfcomm0` (see below).
- **WSL2**: the GUI window does **not** appear — WSL GPU paravirtualization is broken
  (`dxg` ioctls fail, no `/dev/dri`, EGL cannot init; not a budgui problem — a bare egui
  app fails the same way). Details and evidence: `research/linux-gui-build.md`.
  Headless modes work fine: `budgui --list-ports`, `budgui --smoke`.

Serial on native Linux (RFCOMM/SPP):

```bash
sudo apt install bluetooth bluez
bluetoothctl        # power on; agent on; scan on — wait for the earbuds
sdptool browse <MAC>          # find the SPP channel (SCN), usually 1
sudo rfcomm bind 0 <MAC> <channel>
./target/release/budgui --port /dev/rfcomm0
```

WSL2 has no Bluetooth adapter — bridge the channel from Windows instead:
run `research/combridge.py` on Windows (TCP :4444 ↔ COM4, needs `pip install pyserial`),
then in WSL:

```bash
WINIP=$(ip route show default | awk '{print $3}')
sudo apt-get install socat
socat PTY,raw,echo=0,link=/tmp/budcom TCP:$WINIP:4444
./target/release/budgui --port /tmp/budcom
```

Note: the bridge holds COM4 exclusively while running — close Windows-side clients first.

## CLI

Python 3 + pyserial (works on Windows and Linux):

```
pip install pyserial
python opo_client.py --port COM4 --help      # Windows
python3 opo_client.py --port /dev/rfcomm0   # Linux
```

## Protocol

Transport — Bluetooth SPP (RFCOMM), CRC-framed packets. Command descriptions, opcodes and
analysis notes are in `research/` (start with `realme-headset-protocol.md` and
`known-protocols.md`).
