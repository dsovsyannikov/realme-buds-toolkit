# Realme Buds Toolkit

Ревёрс-инжиниринг протокола TWS-наушников Realme (на примере Realme Buds Air8 Pro):
GUI, CLI и заметки по протоколу.

[English](README.md) | **Русский**

## Состав

| Путь | Что это |
|---|---|
| `budgui/` | GUI (Rust + egui/eframe): ANC, эквалайзер, пространственный звук, тумблеры, батарея, журнал событий |
| `opo_client.py` | CLI: информация, батарея, ANC/EQ, детекция ношения, прошивка, тумблеры, raw-кадры |
| `research/` | Заметки по протоколу, дизайн-ревью GUI, исследования WSL; `combridge.py` — мост COM↔TCP |
| `tools/ocr.ps1` | Распознавание текста со скриншотов (Windows OCR) |
| `ble_scan.py`, `rfcomm_probe.py`, `rfcomm_probe.ps1` | Исследование BLE/SPP-транспорта |

## Сборка и запуск GUI

### Windows

Нужен Rust с тулчейном MSVC:

```
cd budgui
cargo build --release
target\release\budgui.exe --port COM4
```

`COM4` — Bluetooth SPP-порт наушников (Диспетчер устройств → Bluetooth → свойства
устройства → исходящий порт). Готовый пакет — `budgui-win.zip` (exe + `run.bat` + README).

### Linux

Сборка — **проверено** (компилируется в WSL2 Ubuntu; код кроссплатформенный,
`windows-sys` используется только под `cfg(windows)`):

```bash
# тулчейн (если нет)
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y && source $HOME/.cargo/env
# системные зависимости (eframe + serialport)
sudo apt-get install libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev \
    libxkbcommon-dev libssl-dev libudev-dev
cd budgui && cargo build --release
```

`libudev-dev` требуется крейтом `serialport` — без него сборка падает с
«Package libudev not found».

Запуск:

- **Нативная Linux с рабочим GPU**: окно должно отображаться штатно (на «чистом» железе
  не проверялось — нет тестовой машины; обоим рендерерам, wgpu и glow, нужны EGL/GLX,
  которые нативные системы дают). Порт: `/dev/rfcomm0` (см. ниже).
- **WSL2**: окно GUI **не появляется** — сломана GPU-паравиртуализация WSL
  (ioctl'ы `dxg` падают, нет `/dev/dri`, EGL не инициализируется; это не проблема budgui —
  голое egui-приложение падает так же). Подробности и доказательства:
  `research/linux-gui-build.md`. Headless-режимы работают: `budgui --list-ports`,
  `budgui --smoke`.

Serial на нативной Linux (RFCOMM/SPP):

```bash
sudo apt install bluetooth bluez
bluetoothctl        # power on; agent on; scan on — дождаться наушников
sdptool browse <MAC>          # найти SPP-канал (SCN), обычно 1
sudo rfcomm bind 0 <MAC> <channel>
./target/release/budgui --port /dev/rfcomm0
```

В WSL2 Bluetooth-адаптера нет — канал мостуется с Windows: запустить
`research/combridge.py` на Windows (TCP :4444 ↔ COM4, нужен `pip install pyserial`),
затем в WSL:

```bash
WINIP=$(ip route show default | awk '{print $3}')
sudo apt-get install socat
socat PTY,raw,echo=0,link=/tmp/budcom TCP:$WINIP:4444
./target/release/budgui --port /tmp/budcom
```

Внимание: мост занимает COM4 эксклюзивно на своё время работы — закрывай Windows-клиенты.

## CLI

Python 3 + pyserial (работает на Windows и Linux):

```
pip install pyserial
python opo_client.py --port COM4 --help      # Windows
python3 opo_client.py --port /dev/rfcomm0   # Linux
```

## Протокол

Транспорт — Bluetooth SPP (RFCOMM), кадры с CRC. Описание команд, опкоды и разборы —
в `research/` (начни с `realme-headset-protocol.md` и `known-protocols.md`).
