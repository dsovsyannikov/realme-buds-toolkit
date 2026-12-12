# budgui под WSL2 Ubuntu: GUI, транспорт до наушников, сборка

Дата проверки: 2026-12-12. Окружение: Windows 11 + WSL2 **Ubuntu** (WSL 2.7.10.0, kernel 6.18.33.2-microsoft-standard-WSL2, WSLg 1.0.73.2, Direct3D 1.611.1, DXCore 10.0.26100). Приложение: `budgui` (Rust + egui/**eframe 0.38** + serialport 4.10, edition 2024). На Windows работает проверено; канал — COM4 (BT SPP, MAC 28:04:C6:DB:A0:D0, baud 115200).

> **Короткий вердикт:** GUI **НЕ отображается** на этой машине «из коробки» — не из-за budgui и не из-за WSLg-дисплея (тот жив), а из-за сломанной GPU-паравиртуализации WSL (`dxg` ioctl падают, `/dev/dri` не создаётся → EGL не может инициализировать контекст). Приложение **компилируется и работает headless** в WSL без проблем. Транспорт до наушников (COM4→WSL) решаем через Windows-мост + socat PTY (механизм проверен). Подробности и доказательства ниже.

---

## (a) WSLg / GUI — вердикт: НЕТ на этой машине (частично: дисплей-сервер жив, GPU-рендер сломан)

### Что РАБОТАЕТ (инфраструктура WSLg)
Проверено в `wsl.exe -d Ubuntu -- bash -lc`:
- `DISPLAY=:0`, `WAYLAND_DISPLAY=wayland-0`; сокет `/tmp/.X11-unix/X0` присутствует; `/mnt/wslg/` смонтирован (`runtime-dir`, `PulseServer`, `versions.txt`, …) → WSLg активен, X11 и Wayland доступны.
- Прямой OpenGL-запрос через GLX работает: `glxinfo` → `direct rendering: Yes`, `OpenGL renderer string: llvmpipe (LLVM 21.1.8, 256 bits)`, `OpenGL version string: 4.5 (Compatibility Profile) Mesa 26.0.3`. т.е. **програмнный рендер (llvmpipe) через GLX исправен**.
- `mesa-utils` и `libgl1-mesa-dri` установлены через `sudo apt-get` (sudo в этом дистрибутиве **без пароля** — `sudo -n true` → OK, всё ставилось свободно, без блокировки).

### Что СЛОМАНО (почему окно не появляется)
Корень — GPU-паравиртуализация WSL не работает:
- `/dev/dxg` существует (`crw-rw-rw- 10,258`), `hv_vmbus: registering driver dxgkrnl` в dmesg есть, но далее:
  ```
  misc dxg: dxgk: dxgkio_is_feature_enabled:   Ioctl failed: -22
  misc dxg: dxgk: dxgkio_query_adapter_info:   Ioctl failed: -22   (и -2)
  ```
  → драйвер паравиртуализации GPU **не может опросить адаптер** (EINVAL/ENOENT).
- Следствие: **`/dev/dri/` отсутствует**, `/sys/class/drm/` пуст (только `version`), DRM-карта не создаётся.
- Из-за этого Mesa **EGL** не может создать контекст: `EGL_BAD_ALLOC in eglInitialize: DRI2: failed to get driver name`, `MESA: error: ZINK: failed to choose pdev`, `egl: failed to create dri2 screen`, `DRI3 error: Could not get DRI3 device`.
- winit/glutin (через который egui создаёт окно+контекст) идут именно через EGL → не могут получить рендер-серфейс → event loop падает.

### Фактический прогон (эмпирическое подтверждение)
Минимальное egui-приложение (`/tmp/eguitest`, eframe 0.38, фича `glow`, окно 400×300) и сам `budgui` (debug-сборка в WSL) — **оба падают одинаково**, окно не появляется, процесс завершается за ~1–3 с:
```
MESA-EGL: warning: failed to get driver name for fd -1
MESA: error: ZINK: failed to choose pdev
MESA-EGL: warning: egl: failed to create dri2 screen
Error: WinitEventLoop(ExitFailure(1))      # минимальный app
# budgui (wgpu по умолчанию):  panic «The surface isn't supported by this adapter» (egui-wgpu winit.rs:267)
# budgui (glow):               тот же ExitFailure(1)
```
Вывод: **дело не в budgui** (падает и голый egui) и **не в выборе рендерера** (wgpu и glow падают одинаково) — это EGL/GPU-слой.

### Что пробовал (не помогло)
- `WINIT_UNIX_BACKEND=x11` и `=wayland` — тот же сбой DRI2.
- `LIBGL_ALWAYS_SOFTWARE=1`, `GALLIUM_DRIVER=llvmpipe`, `__EGL_VENDOR_LIBRARY_FILENAMES=…/50_mesa.json` — тот же ZINK/DRI2 сбой.
- Установка `libgl1-mesa-dri` (вернула каталог DRI-драйверов, включая `d3d12_dri.so`) — EGL-платформы в `eglinfo` начали инициализироваться, но **приложение всё равно падает**, т.к. нет самого устройства `/dev/dri` (а `d3d12`-драйверу нужен рабочий `dxg`, который тут отваливается по ioctl).
- `eglinfo`: GBM-платформа — `eglInitialize failed`; Wayland/X11-платформы инициализируются, но контекст/серфейс для приложения не создаётся.

### Вердикт и путь к починке
**На текущей WSL-машине egui-окно не показывается.** Это дефект Windows-стороны/паравиртуализации GPU, а не дефицит пакетов в WSL. Что имеет смысл:
1. **Починить GPU-паравиртуализацию WSL** (Windows-сторона): обновить/переустановить драйвер Windows GPU и/или сам WSL (`wsl --update`), проверить, что адаптер определяется хостом. Критерий успеха — появление `/dev/dri/card0` и отсутствие `dxgkio_query_adapter_info: Ioctl failed` в `dmesg`. После этого EGL/zink должны заработать и egui-окно покажется (llvmpipe-запас есть через GLX, но приложению нужен EGL).
2. **Нативная Linux-машина** с рабочим GPU (см. вариант 2 в п. «сборка») — там EGL/GLX штатно доступны.
3. Пока GUI в WSL не починить — **пользоваться проверенной Windows-сборкой budgui** (она работает), а WSL использовать для headless-задач (`--smoke`, `--list-ports`) и для разработки/сборки.

> Примечание: в логах также есть `Io error: Broken pipe (os error 32)` ×3 — появляется и у минимального приложения без всякого serial-кода, т.е. это не логикаbudgui, а side-эффект обрыва display-пайпа при падении EGL. Не является причиной сам по себе.

---

## (b) Rust в WSL — уже установлен, проверен

- `cargo 1.99.1 (5f94df478 2026-08-27)`, `rustc 1.99.1 (58cf8f9c3 2026-10-13)`, rustup на месте: `/home/user/.cargo/bin/`. **Ставить не пришлось.**
- Тулчейн проверен: `cargo new /tmp/hello && cargo build` → бинарь собрался и напечатал `Hello, world!` (rc=0).
- edition 2024 (нужен budgui) поддерживается с rustc 1.85 — 1.99 подходит.
- На чистой машине ставится так: `curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y && source $HOME/.cargo/env`.

---

## (c) Serial COM4 → WSL: варианты по убыванию надёжности

### Вариант 0 (ОТКЛОНЁН): `/dev/ttyS3` как «маппинг COM4» — НЕ РАБОТАЕТ
- `/dev/ttyS0..ttyS7` в WSL2 существуют как виртуальные UART ядра, но **не привязаны к COM-портам Windows** (COM-порт мост — фича WSL1, в WSL2 её нет).
- Доказательство: пользователя добавлено в группу `dialout` (`sudo usermod -aG dialout user`, выполнено), после чего `stty -F /dev/ttyS3` и чтение дают **`Input/output error`** — за устройством нет реального UART. Писать байты было запрещено заданием, но открывать нечего.
- `budgui --list-ports` в WSL перечисляет только `ttyS0..ttyS7` (BT-портов нет), подтверждая отсутствие реального serial/BT канала.

### Вариант 1 (РЕКОМЕНДУЕМЫЙ): мост TCP↔COM4 на Windows + socat PTY в WSL
Идея: на Windows лёгкий мост (Python + pyserial — **оба уже есть**: Python 3.13.15, pyserial 3.5) слушает TCP и ретранслирует в COM4; в WSL `socat` превращает TCP-коннект в псевдо-TTY, который budgui открывает как обычный порт.

Механизм socat **проверен в WSL** (loopback): `socat PTY,raw,echo=0,link=/tmp/testpty TCP:127.0.0.1:4445` создал `/tmp/testpty -> /dev/pts/4`, записанные в pty байты дошли до TCP-приёмника, `stty -F /tmp/testpty` работает. `socat` установлен (`sudo apt-get install -y socat` — ок).

**Шаг 1 — Windows, мост COM4↔TCP.** Сохранить, например, как `research\combridge.py`:
```python
# combridge.py — TCP(0.0.0.0:4444) <-> COM4 115200, один клиент за раз
import socket, serial, threading

def pipe(src, dst):
    try:
        while True:
            data = src.read(256)
            if not data:
                break
            dst.write(data)
            dst.flush()
    except OSError:
        pass
    finally:
        try:
            dst.close()
        except OSError:
            pass

srv = socket.socket()
srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
srv.bind(("0.0.0.0", 4444))
srv.listen(1)
print("listening on :4444, bridging to COM4")
conn, _ = srv.accept()
port = serial.serial_for_url("COM4", baudrate=115200, timeout=None)
threading.Thread(target=pipe, args=(port, conn), daemon=True).start()
pipe(conn, port)
```
Запуск: `python C:\Users\user\Documents\DIY\bt\research\combridge.py`
Замечания:
- Мост занимает **COM4 эксклюзивно** на своё время работы — на Windows в это время budgui/другие клиенты к COM4 не подключатся. Запускать, когда Windows-клиент не нужен.
- При первом запуске Windows Firewall может спросить разрешение для python — разрешить (либо привязать мост к IP адаптера `vEthernet (WSL)`).
- IP хоста со стороны WSL2: шлюз по умолчанию **`172.21.80.1`** (проверено `ip route show default`). Меняется при перезапуске WSL — брать динамически.

**Шаг 2 — WSL, псевдо-порт:**
```bash
WINIP=$(ip route show default | awk '{print $3}')
socat PTY,raw,echo=0,link=/tmp/budcom TCP:$WINIP:4444
```

**Шаг 3 — запуск:** `budgui --port /tmp/budcom` (serialport откроет pty как обычный tty; скорость 115200 применяется через tcsetattr, на pty это безопасно).

Ограничение: это не «настоящий» BT-канал — +1 хоп латентности, но для панелей управления неощутимо; OPOv1 — асинхронные команды/ответы, на loopback потерь нет.

### Вариант 2: нативная Linux-машина с Bluetooth-адаптером
Если есть Linux-железо с BT-радио (не WSL — там адаптера нет):
```bash
sudo apt install bluetooth bluez
bluetoothctl        # power on; agent on; scan on — дождаться наушников
sdptool browse 28:04:C6:DB:A0:D0    # найти SPP-канал (ProtocolDescriptorList -> SCN), обычно канал 1
sudo rfcomm bind 0 28:04:C6:DB:A0:D0 <channel>
budgui --port /dev/rfcomm0
```
В WSL2 это невозможно без passthrough USB-адаптера (`usbipd-win`): `rfcomm`, `sdptool`, `bluetoothctl` в текущем Ubuntu **отсутствуют**, служба `bluetooth` — `inactive`. Документируется как есть.

---

## (d) Сборка budgui на Linux (Ubuntu/WSL)

### Системные зависимости
Из официального README eframe (сверено с github.com/emilk/egui `crates/eframe/README.md`):
```bash
sudo apt-get install libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev libxkbcommon-dev libssl-dev
```
**Дополнительно, выявлено при реальной сборке budgui (важно!):**
```bash
sudo apt-get install libudev-dev        # НУЖНО: serialport 4.10 на Linux тянет libudev-sys,
                                        # без него build.rs паникует «Package libudev not found»
sudo apt-get install libgl1-mesa-dri    # DRI-драйверы Mesa (иначе EGL уж лучше не работает)
sudo apt-get install mesa-utils         # glxinfo/eglinfo для диагностики графики
```
Все четыре пакета в этой WSL установлены (sudo без пароля).

### Порядок сборки
```bash
# 1. тулчейн (в этой WSL уже есть; на чистой машине — rustup, см. п.(b))
# 2. системные зависимости выше
# 3. из каталога budgui:
cargo build --release        # или cargo run
./target/release/budgui --port /tmp/budcom   # либо --smoke / --list-ports (headless)
```
Зависимости budgui: eframe 0.38 (рендер по умолчанию **wgpu**; есть фича `glow`), serialport 4.10 (на Linux — ioctls + libudev), chrono, serde_json. `windows-sys` — только под `cfg(windows)`, на Linux не компилируется.

### Фактическая проверка сборки в этой WSL
- Копия исходников budgui собрана в `/tmp/budgui-test` (исходник в `budgui/` **не тронут**), зависимости установлены.
- **`cargo build` (debug) — УСПЕХ**: бинарь `target/debug/budgui` собрался (единственное замечание — 1 warning `unused_imports`, не критично). Потребовался `libudev-dev`.
- **Headless-запуск — УСПЕХ**: `./target/debug/budgui --list-ports` отработал (rc=0), напечатал `ttyS0..ttyS7` (BT-портов в WSL нет).
- **GUI-запуск — ПРОВАЛ** (см. п.(a)): окно не появляется, `ExitFailure(1)` / wgpu-panic из-за сломанного EGL/GPU. Это ограничение среды, не кода.

---

## (e) Открытые вопросы
1. **Починка GPU-паравиртуализации WSL** — главный блокер GUI. Требует действий на Windows-стороне (драйвер GPU / `wsl --update`); изнутри WSL не чинится. Критерий успеха — `/dev/dri/card0` + отсутствие `dxgkio_query_adapter_info: Ioctl failed`. После починки стоит перепроверить, достаточно ли llvmpipe/zink или понадобится реальный адаптер.
2. **Firewall Windows** для моста (вариант 1): нужен ли ручной пропуск или первый запуск спросит интерактивно — проверить при первом реальном запуске `combridge.py`.
3. **Скорость pty-моста** не замерялась; для OPOv1 (короткие команды) ожидаемо несущественна. Если появятся таймауты сессии — смотреть в сторону `com0com` или буферизации socat.
4. **Альтернатива мосту:** `usbipd` passthrough внешнего USB BT-адаптера в WSL — тогда работает вариант 2 (rfcomm) прямо внутри WSL. Не проверялось (адаптера нет).
5. **renderer wgpu vs glow** на починенной GPU: сейчас оба падают по одной причине (EGL). После починки GPU имеет смысл зафиксировать рабочий путь (по умолчанию wgpu; при проблемах с Vulkan — фича `glow` + `Renderer::Glow`).