# Known reverse-engineering: OPPO / OnePlus / realme earbud control protocol ("OPOv1")

Research for: Realme Buds Air 8 Pro control from Windows PC, no phone.
Date: 2026-12-12. Method: web search + raw GitHub reads (URLs inline).

## TL;DR

- The protocol family is openly documented: **"OPPO v1" / OPOv1** — realme Link's own
  headset module names it "OPPO v1"; community projects call it OPOv1 / the HeyMelody protocol.
- Primary transport is **Classic Bluetooth RFCOMM/SPP**, NOT BLE GATT. A GATT variant
  (service `0000079A-…`) exists for LE Audio models and is used by some projects.
- The **Air8 Pro is already supported** by QuickBuds (product id `066C12`) and has working
  precedents on PC without any phone.
- Frame format, ~90 opcodes, realme-specific ANC/EQ/gesture tables, init sequence and
  per-model quirks are all captured in QuickBuds' `docs/OPPO-PROTOCOL.md` (evidence-tagged).

## 1. Lineage and identity

- Realme Link (`com.realme.link`) and HeyMelody (`com.heytap.headset`, 欢律) are both clients
  of the same protocol; OPPO Enco / OnePlus Buds / realme Buds share one firmware protocol stack.
- QuickBuds implements the whole family for Android+Windows+Linux (Rust core + Kotlin):
  - Protocol doc (authoritative, evidence-tagged):
    https://github.com/spizganed/QuickBuds/blob/main/docs/OPPO-PROTOCOL.md
    (raw: https://raw.githubusercontent.com/spizganed/QuickBuds/main/docs/OPPO-PROTOCOL.md)
  - Model catalog: https://raw.githubusercontent.com/spizganed/QuickBuds/main/app/src/main/assets/models.json
  - Models list: https://github.com/spizganed/QuickBuds/blob/main/docs/MODELS.md
- EncoDeck (Windows/WinUI, Chinese docs): https://github.com/TIANLI0/EncoDeck
  docs/PROTOCOL_FINDINGS.md — independent implementation, verified on Enco X4.
- WaveTune Linux client API notes (cites EncoDeck):
  https://github.com/onlymash/WaveTune/blob/master/docs/api/OPPO_BLUETOOTH_API.md
- BudsLink (Linux/GNOME, Flathub): https://github.com/maniacx/BudsLink
  docs: https://maniacx.github.io/BudsLink/realme — Realme Buds Air 7, Air 7 Pro,
  Wireless 5 ANC, OnePlus Buds 4 confirmed working.
- OneBuds (macOS): https://github.com/himanshudev28/OneBuds — realme Buds Air 5 "experimental",
  "same OPO protocol with realme's own values; tries the 079A service first, then the standard
  serial port" (i.e. uses the GATT path).
- OBudsManager (Windows): https://github.com/thesidproject/OBudsManager — ANC+battery for
  "OPOv1" buds (Nord Buds 2/3/3 Pro, Buds Pro/2, Enco X2, Enco Air2/3 Pro, …).
- Realme-Web-Control (browser, Web Serial over OS-paired SPP):
  https://github.com/DuGanTaDa/Realme-Web-Control (from r/Realme thread
  https://www.reddit.com/r/Realme/comments/1wmanx9/ — Air 5 Pro RE from HCI snoop logs).
  Community-reported: Air 7 Pro works, **Air 8 works partially** (bass control broken,
  HD/LDAC toggle interrupts playback), T310/T500 Pro work. Prototype:
  https://realmewebcontrol.vercel.app
- cracked-oneplus-buds (macOS/CoreBluetooth, BLE GATT):
  https://github.com/AasheeshLikePanner/cracked-oneplus-buds + blog
  https://aasheesh.vercel.app/blog/oneplus-buds ("Cracking OPOv1").
- realme-specific small projects:
  - https://github.com/funinkina/realme-t310-anc-controls (Buds T310, docs/protocol.md)
  - https://github.com/krolyxon/budctl (Buds T310, Linux+Android)
  - https://github.com/codeRisshi25/realme-t500-control (Buds T500 Pro, Ubuntu)
  - https://github.com/wergio/GameModeTray (Windows tray; RE'd Realme Buds T200 Lite protocol)
  - https://github.com/noctalia-dev/community-plugins (oppo-pods/scripts/oppo_ctl.py,
    encobuds/scripts/enco/cli.py — RFCOMM "OPOv1" clients)
  - https://github.com/herenickname/HeadBridge (docs/OppoRFCOMM.md)
  - https://github.com/silverpoetry/HyperEars (docs/oppo-enco-protocol.md, Chinese)
  - https://github.com/Leaf-lsgtky/OppoPods (docs/HeyMelody_Bluetooth_Protocol_Notes.md —
    JADX decompile notes of HeyMelody)
  - https://github.com/swift-lee/heymelody-windows (docs/research/oppo-device-support.md —
    product-id table; authoritative LEB128 framer in src/HeyMelody.Protocol/Packets.cs)
  - https://github.com/Zhaoyi-ya/OppoPodsManager (model catalog, cited by WaveTune)
  - https://github.com/vedanth-jadhav/open-oneplus-buds (macOS; FE2C-is-telemetry warning)
  - Buds Air 7 Pro gesture patch gist (product id + fn bytes):
    https://gist.github.com/ijin82/2292ff5ee2b9cf6c2489b53c72705212

## 2. Transport (UUIDs, channels)

Primary: **BR/EDR RFCOMM (SPP-like), one long-lived socket** (QuickBuds OPPO-PROTOCOL.md §1):

| UUID | Use |
|---|---|
| `0000079A-D102-11E1-9B23-00025B00A5A5` | Tried first; works on most models; SDP name `ELNK`, typically RFCOMM channel 15 (Enco X4/X3 device-tested). Company id 0x079A = OPPO. |
| `00001107-D102-11E1-9B23-00025B00A5A5` | Fallback default in vendor apps when no per-model UUID configured. |
| `00001101-0000-1000-8000-00805F9B34FB` | Plain SPP. realme Link picks this for 31 of its 34 built-in per-model configs [VENDOR]; JieLi-chipset realme budget models (T200 Lite etc.) expose it as `JL_SPP` on channel 1. |

- Connect order: 079A secure → 1107 secure → 079A insecure → 1107 insecure → channel 15 fallback.
- Windows: WSA error 10049 on 079A/1107 means "no SDP record" (QuickBuds issue #49).
  Windows clients use `RfcommDeviceService` + `StreamSocket` with protection level
  `BluetoothEncryptionAllowNullAuthentication` (EncoDeck; OBudsManager).
- **Single holder**: the RFCOMM socket accepts only one app at a time — close Realme Link /
  phone Bluetooth before connecting from the PC (BudsLink docs, Air7Pro gist).
- GATT/LE Audio variant (same frame format, 500-byte budget):
  service `0000079A-D102-11E1-9B23-00025B00A5A5`,
  write characteristic `0100079A-D102-11E1-9B23-00025B00A5A5` (Write/WriteWithoutResponse —
  **write-without-response required**, Aasheesh blog),
  notify characteristic `0200079A-D102-11E1-9B23-00025B00A5A5`.
  (EncoDeck PROTOCOL_FINDINGS §1 "LE Audio 时改走 GATT"; WaveTune; HeyMelody GattDevice.java
  uses the same 079A-derived UUIDs.)
- Other GATT services on OnePlus/realme buds (Aasheesh, Nord Buds 3 Pro):
  `FE2C1234-8366-4814-8EB0-01DE32100BEA` — telemetry/firmware-update, **NOT the control
  channel** (writing to it silently no-ops); `66666666-…` unknown/diagnostics;
  `0000079C-…` extended; standard 180A/180F.
  open-oneplus-buds README repeats: FE2C is telemetry/OTA, the real ANC channel is 079A.
- Battery without any connection: BLE advertisement manufacturer data, company ids
  0x079A (OPPO) / 0x072F (OnePlus) / **0xA408 (realme)**; layout: pid u24 LE, flags u16,
  `01 98`, optional pairing state / address / bud status / battery L,R,case / colour / CRC16
  (battery byte: bit0 valid, level = (byte>>1)&0x7F). Also Google Fast Pair service data
  `FE2C` type 0x16/0x11 with L=3. QuickBuds OPPO-PROTOCOL.md §13.
- Fast Pair Message Stream RFCOMM `df21fe2c-2515-4fdb-8886-f12c4d67927c` (public Google spec):
  on open the buds push `03 01` model id, `03 02` BLE addr, `03 03` battery L/R/case —
  battery-only fallback when 079A is held by another app.

## 3. Frame format (wire)

```
AA <TotalLen: LEB128 1-3B> <Slice> 00 [<Fsn>] <Cmd u16 LE> <Seq u8> <PayLen u16 LE> <payload>
```
- `AA` start; TotalLen = LEB128 (7 bits/byte, low first, bit7 = more), counts everything after
  itself; whole message: TotalLen = 7 + PayLen; slice: TotalLen = 3 + slice data.
- Slice: `00` whole, `01` first, `02` middle, `03` last; Fsn only in slices.
- **No checksum/CRC anywhere** (EncoDeck [X4 实测]; Aasheesh "Phantom CRC" mistake).
- Replies: `cmd | 0x8000`, echo the request Seq; first payload byte = status (`00` = accepted;
  `0E` = put buds in ears, `0F`/`09` = busy/other device, `10` = low battery).
- Pushes from buds use Seq `FF`.
- Examples (captures):
  - handshake: `AA 07 00 00 00 01 01 00 00`
  - battery query: `AA 07 00 00 06 01 F0 00 00` →
    `AA 0F 00 00 06 81 F0 08 00 00 03 01 C6 02 C6 03 46` (L 70% charging, R 70% charging, case 70%)
  - set ANC off: `AA 0A 00 00 04 04 06 03 00 01 01 01`
  - ANC push: `AA 0C 00 00 04 02 FF 05 00 03 01 01 08 00`
- LEB128 gotcha (heymelody-windows/OppoPods notes): frames ≥128 bytes need 2-byte length
  (`AA 83 01` = 131); single-byte-length decoders silently drop big packets (ear-scan, hearing test).

## 4. Init sequence (verified on Enco X4 / Buds 4; realme same family)

Wait 300 ms after connect, then one message per 200 ms:
1. `0x0100` handshake → `0x8100 [00][capability bitmap LSB-first…]` (69-bit table in
   QuickBuds §5; respect it — vendor apps never send a command whose bit is clear).
2. `0x0103` product id → `00 <3 bytes LE>` (e.g. Air8 Pro would report `12 6C 06`).
3. `0x0200` query offered event codes → `0x8200 00 <count> <codes…>`.
4. `0x0205 <count> <codes…>` subscribe (at least `01` battery, `02` wear, `03` ANC).
5. Reads: `0x010D` feature switches, `0x010C 01 01` ANC, `0x0130` prompt volume, `0x0106`
   battery, `0x0109` wear, `0x0108` gesture table, `0x0105` firmware, `0x012A` spatial,
   `0x0114` codec, `0x012B` game sound… (with bitmap bit 56 these batch into one `0x012F`).
6. **Answer earbud-originated requests or the link resets** (Nord Buds 3 Pro resets after
   3-5 s): `0x0500` time → `0x8500 [00][unix s u32 LE]`; `0x051C` host caps → `00 00 00`;
   `0x051D` phone spatial → `01`; push `F2` → `00 F2`; push `F4` JSON → `00 F4 {"cmd":…}`.
No authentication, no key exchange, no heartbeat at protocol layer (EncoDeck [X4 实测]).
OS-level pairing (bond) is required first; the OS must hold the ACL/audio connection.

## 5. Key opcodes (cmd u16 LE on the wire; groups 01 query / 02 events / 03 OTA / 04 set / 05 buds→host / 0F debug)

- `0x0100` handshake+bitmap; `0x0103` product id; `0x0105` firmware (CSV triples
  `deviceType,versionType,version`; type 1 L / 2 R / 3 case); `0x010B` colour id.
- **Battery** `0x0106` → `00 <count> <part> <raw>…`; part 01 L / 02 R / 03 case;
  level = raw & 0x7F, charging = raw & 0x80; level 0 = unknown. Push event `01`.
- **Wear** `0x0109` → `<count> <part> <state>`; bits: 0 out-of-case, 1 in-ear, 2 lid open.
  Push event `02`.
- **ANC**: query `0x010C 01 01` → `00 01 01 <mask LE 1-4B>`; hold-cycle `0x010C 02 01`
  (03 L / 04 R); smart level `0x010C 04 01`.
  **Set `0x0404 01 01 <mask>`** (one bit set, bit/8+1 mask bytes LE); hold cycle
  `0x0404 02 <kind> <mask>`. Push event `03` (`01 01 <mask>` = mode change).
  Buds-4/OPPO SET bits: Off 0, ANC 1, Transparency 2, Deep 4, Medium 5, Light 6, Smart 7,
  Adaptive 11 (mask `00 08`). **realme models: write table = report table**:
  Off `01`, Transparency `02`, Light `04`, Deep/plain ANC `08`, Medium `10`, Smart `20`
  (QuickBuds §14 [VENDOR], Air7 Pro owner [TESTED]; Air8 Pro models.json ancModes slots match:
  ANC slot 3 → `08`, children Light 2 → `04`, Deep 3 → `08`, Medium 4 → `10`, Smart 5 → `20`;
  Off slot 0 → `01`, Transparency slot 1 → `02`).
  Older OnePlus ANC mode bytes (Aasheesh, Nord Buds 3 Pro): `01` ANC on, `02` transparency,
  `04` ANC off — model-specific, don't mix.
  ANC depth levels (HeyMelody decompile, OppoPods notes): `0x80` smart, `0x40` light,
  `0x20` medium, `0x10` deep via `0x0404` type-2 form `01 02 <level>`.
- **EQ**: current `0x010F` → `00 <id>`; select preset `0x0406 <id>`; push `0x0504 <id>`.
  realme built-ins (`0x0406` ids): 0 Nature Balance, 1 Bass Boost, 2 Clear Vocals, 3 Clear Bass.
  Custom EQ: list `0x0122`, write `0x0418 <act 01 add/02 save/03 delete> <min> <max> <id>
  <nameLen> <name> <bands> [(freq u16 LE, gain s8)…],` bands default 62/250/1k/4k/8k/16k Hz,
  gain ±6; push `0x0506`. BassWave/dynamic sound: `0x041B FB 05 <level s8> [<band 01 L/02 M/03 H>]`,
  read `0x0124` (or `0x012C` on realme bassBands-3 models), push `0x0508`; switch `0x0403 1D`.
- **Feature switches** `0x0403 <id> <01|00>`, read `0x010D <count> <ids…>` →
  `00 <count> <id> <val>…`; push `0x0503`. Ids: `04` wear/auto-pause, `06` game mode (low
  latency), `09` voice enhance, `0B` hearing profile (Golden Sound), `0C` personalised ANC,
  `11` dual connection, `17` power saving (reboots buds!), `18` Hi-Res quality (refused
  unless phone plays LDAC/LHDC — a PC will get status `02`), `1A` wind-noise reduction,
  `1B` 3D/spatial sound (realme), `1D` bass/dynamic sound, `26` find phone, `27` game sound,
  `28` game-mode main switch (models with `0x0423`), `3B` head gestures.
- **Spatial/3D**: if bitmap bit 47 (`0x012A`/`0x0422`): `0x0422 <0 off/1 fixed/2 head-track>`,
  read `0x012A`, push `0x0510`. Else feature `1B`. realme Air7 Pro lists `0x012A` but never
  answers it — use `1B` (works, issue #9); Air8 Pro has `spatialToggle:1` in models.json too.
- **Gestures**: read table `0x0108` → `00 <count> <dev,btn,act,fn>…`; write
  `0x0401 <count> [dev,btn,act,fn]…` (whole table; read back after — ack alone is not proof).
  dev 01 L / 02 R / 04 both; btn 01 main / 06 call; act 01 single / 02 double / 03 triple /
  04 hold / 05 slide / 06 long-hold. fn: `00` none, `01` play/pause, `03` voice assistant,
  `05` prev, `06` next, `07` volume-slide, `08` ANC cycle, `0A` device switch (realme) / `0D`,
  `0B/0C` vol up/down, `11` game mode, `12` zen, `16` favourite, `19` AI summary,
  `1C/1D` decline/answer call. Gesture-fired push `F1`. Air7 Pro firmware accepts
  `01/05/06` in the hold slot even though realme Link doesn't offer them (gist above).
- **Find my earbuds** `0x0400 01/00`; **find phone** = switch `26` + buds request `0x0502 05/06`.
- **Dual connection**: list `0x0112` (push `06`), toggle `0x0403 11`, realme form
  `0x040B 01 <MAC> <00 disc/01 conn/02 forget>`, manager `0x0429`/`0x0132`.
- **Firmware/OTA**: group `0x03xx` — do not touch (brick risk; every project skips it).
- Full tables: QuickBuds OPPO-PROTOCOL.md §7-§9, §22; HeyMelody decompile command semantics:
  `0x0101` MTU, `0x0102` vendor id, `0x0104` protocol version, `0x0125` account key etc.

## 6. Realme Buds Air 8 Pro — exact known data

- **Product id: `066C12`** (QuickBuds OPPO-PROTOCOL.md §21.5 and models.json).
  Siblings: Air8 `066812`, Air7 Pro `064C12`, Air7 `064812`, Air6 Pro `063012`,
  Air 5 Pro `061C12`, Air 5 `062012`, T310 `063C12`, T500 Pro `066452`.
- QuickBuds models.json entry (verbatim):
  `{"id":"066C12","windMode":1,"bassBands":3,"name":"realme Buds Air8 Pro","tripleDevice":1,
  "voiceBoost":1,"findPhone":1,"autoAnswer":1,
  "confirmed":["battery","anc","game","hires","spatial","golden","dual","gestures","wear"],
  "statusQuery":"05 04 06 09 0B 11 18 1B",
  "ancModes":[{"mode":5,"variants":[{"mode":7,"slot":5},{"mode":4,"slot":3},{"mode":8,"slot":4},
  {"mode":3,"slot":2}],"slot":3},{"mode":1,"slot":0},{"mode":2,"slot":1}],
  "holdMask":8833,"sharedHold":1,
  "gestures":[{"gesture":2,"options":581},{"gesture":3,"options":8801},{"gesture":11,"minSelected":2}],
  "spatialToggle":1,"eqKind":1,
  "eqPresets":[{"mode":103,"slot":2},{"mode":101,"slot":0},{"mode":104,"slot":3},{"mode":102,"slot":1}],
  "codecs":["lhdc5","aac","sbc"],"deviceAction":1}`
  → confirmed working (owner report): battery, ANC, low latency, Hi-Res, 3D audio, hearing
  profile, dual connection, gestures, wear detection. (No EQ/find-my-buds confirmation yet.)
- Hardware (reviews, e.g. fonearena/ixbt/3dnews, June 2026): BT 6.1, LHDC 5.0/AAC/SBC,
  11 mm woofer + 6 mm tweeter, ANC up to 55 dB, companion app = Realme Link.
- Realme-Web-Control community report: Air 8 detected/controlled on PC (Web Serial over the
  OS-paired SPP port); bass control broken there; HD/LDAC toggle pauses playback until restarted.
- Air8 (non-Pro) BudsLink config for reference:
  https://raw.githubusercontent.com/maniacx/BudsLink/main/src/lib/devices/opoBuds/deviceConfigs/RealmeBudsAir8.js
  (gesture slots, fn mapping, EQ bands 62/250/1k/4k/8k/16k ±6). Air7 Pro config same dir.
- No Air8-Pro-specific HCI capture published yet; expect the Air7 Pro behavior set
  (case battery reports 0 with lid closed; `0x012A` may go unanswered; hold cycle mask
  `0A` = ANC+Transparency; shared hold kind `01`).

## 7. Pairing / access requirements

- OS bond (pairing) required before the control channel works; on Windows pair the buds
  normally, then open RFCOMM via `RfcommDeviceService`/`StreamSocket` (EncoDeck, OBudsManager)
  or use the SPP COM port (Web Serial path in Realme-Web-Control; Windows maps standard
  SPP `0x1101` to a COM port).
- The vendor socket is exclusive: one holder at a time (phone Realme Link must be closed /
  phone BT off). System earbud panels on OPPO/OnePlus/realme phones can also hold the link.
- No protocol-level auth/key exchange on the Air/Enco family (EncoDeck [X4 实测]).
  Aasheesh's Nord Buds 3 Pro flow needed "HELLO + REGISTER with device token `B5 50 A0 69`"
  (fixed per bud pair) — model-specific, unverified elsewhere; his CAT/SUB byte-split reading
  of the frame is a misparse of the same LE16 cmd field (compare QuickBuds framing); trust
  QuickBuds/EncoDeck framing.
- GATT path: subscribe to notify on BOTH 079A chars and any FE2C notify chars — responses
  may arrive on a different characteristic than commands (Aasheesh's breakthrough);
  use write-without-response on `0100079A`.
- MTU: SPP budget 660 B/frame default (GATT 500 B).

## 8. Vendor APK decompilation status

- **HeyMelody** (`com.heytap.headset`): publicly decompiled/analysed —
  https://github.com/Leaf-lsgtky/OppoPods/blob/master/docs/HeyMelody_Bluetooth_Protocol_Notes.md
  (JADX notes: `BaseBRConnection.createRfcommSocketToServiceRecord`, default UUID
  `00001107-…`, whitelist `["0000079A-…","00001107-…"]`, `Packet.java` inner structure,
  command name table). EncoDeck did static analysis of `com.heytap.headset` 17.6.5
  (model configs, spatial handling). swift-lee/heymelody-windows has more research notes.
- **Realme Link** (`com.realme.link`): no public full decompile found. But QuickBuds
  documents its behavior extensively under `[VENDOR]` tags (realme Link 5.8.811):
  per-model UUID config (31/34 pick `1101`), per-model statusQuery lists, setting types
  (`ITEM_AUTO_ANSWER`=16, `ITEM_FIND_PHONE`=42, `ITEM_VIRTUAL_BASS`=46, dynamic-sound items,
  `STRENGTH_VOICE/WIND_NOISE/DYNAMIC_SOUND_EFFECT` → `09/1A/1D`), `0x0502 05/06` ring-phone
  handling, triple-device config item. That is enough to interoperate without the APK.
- APK availability (for own decompilation if needed): APKMirror
  https://www.apkmirror.com/apk/realme-mobile/realme-link/ (versions incl. 5.3.307.3702),
  Google Play `com.realme.link`, APKPure/Uptodown mirrors; security report
  https://bevigil.com/report/com.realme.link. Package = `com.realme.link`.
- Searches that found nothing new: `"com.realme.link" apk decompiled OR jadx OR apkmirror`,
  `realme link apk ble uuid`, `hey melody bluetooth protocol`,
  `realme buds air control linux python`, `site:github.com realme buds ble`,
  `realme buds ble protocol github`, `oppo enco reverse engineering ble`.

## 9. Dead ends / traps (consolidated)

- FE2C-style services on the buds look juicy but are telemetry/OTA — not control (Aasheesh,
  open-oneplus-buds).
- No CRC exists; "trailing checksum" is miscounted payload (Aasheesh mistake #3).
- Wrong write type on GATT (`withResponse` vs without) fails silently (Aasheesh mistake #2).
- Skipping the handshake → buds silently ignore commands (mistake #4).
- Single-byte length assumption breaks every frame ≥128 B (heymelody-windows/OppoPods).
- Single-socket exclusivity makes "second app" attempts look like device faults.
- Hi-Res switch `18` refuses from a PC (needs LDAC/LHDC audio link) — status `02` is a
  condition, not a bug.
- Power-saving switch `17` reboots the buds (~12 s link loss).
- BudsLink maintainer froze a pair by enabling an unsupported firmware feature (Air7Pro gist
  "Risk" note) — write only documented values, read back after every write.
- OTA group `0x03xx` — never implement.
- Aasheesh's "register token" and CAT/SUB taxonomy: Nord-Buds-3-Pro-specific / misparse;
  do not port blindly to the Air series.