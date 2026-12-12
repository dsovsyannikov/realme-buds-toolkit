# Realme Buds Toolkit

Ревёрс-инжиниринг протокола TWS-наушников Realme (на примере Realme Buds Air8 Pro):
Windows-GUI, CLI и заметки по протоколу.

## Состав

| Путь | Что это |
|---|---|
| `budgui/` | Windows GUI (Rust + egui/eframe): ANC, эквалайзер, пространственный звук, тумблеры, батарея, журнал событий |
| `opo_client.py` | CLI: информация, батарея, ANC/EQ, детекция ношения, прошивка, тумблеры, raw-кадры |
| `research/` | Заметки по протоколу и дизайн-ревью GUI |
| `tools/ocr.ps1` | Распознавание текста со скриншотов (Windows OCR) |
| `ble_scan.py`, `rfcomm_probe.py`, `rfcomm_probe.ps1` | Исследование BLE/SPP-транспорта |

## Сборка и запуск GUI

Нужен Rust с тулчейном MSVC:

```
cd budgui
cargo build --release
target\release\budgui.exe --port COM4
```

`COM4` — Bluetooth SPP-порт наушников (Диспетчер устройств → Bluetooth).
Порт можно посмотреть в том же диспетчере; GUI работает только на Windows.

## CLI

```
python opo_client.py --help
```

## Протокол

Транспорт — Bluetooth SPP (RFCOMM), кадры с CRC. Описание команд, опкоды и
разборы — в `research/` (начни с `realme-headset-protocol.md`, если он есть,
и `known-protocols.md`).
