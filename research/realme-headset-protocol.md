# Realme Buds Air 8 Pro — BLE/BT control protocol recovered from the Realme Link APK

Source: `com.realme.link` 5.8.811.2814, decompiled with jadx → `C:/Users/user/Documents/DIY/bt/jadx-out/sources/`
All paths below are relative to `jadx-out/sources/`. Every claim cites `file:line`.
Target model: **realme Buds Air8 Pro**, modelId **066C12**.
Companion doc (public OPOv1 research, QuickBuds/EncoDeck/etc.): `research/known-protocols.md`.

---

## 0. TL;DR

- **Air8 Pro is a VENDOR_TL device. Its control channel is Classic Bluetooth RFCOMM (SPP,
  UUID `00001101-0000-1000-8000-00805F9B34FB`), over a bonded (paired) connection.**
  The app does **not** use BLE GATT for this model. (Evidence chain §2.)
- Wire format = **OPPOv1Wrapper frames** (`0xAA` + LEB128 length + ctrl + reserved + [FSN] +
  payload) carrying **5-byte-header packets** (`cmd u16 LE | transferId u8 | dataLen u16 LE | data`).
  **No CRC, no encryption.** (§3)
- Command IDs: high byte selects the family (0x01 get/poll, 0x02 notifications, 0x03 OTA,
  0x04 set, 0x05 device→app, 0x0F debug); **bit 15 set = response**, echoing the request's
  transferId. (§4)
- Key opcodes: battery `0x0106`, firmware `0x0105`, ANC read `0x010C` / set `0x0404`,
  touch-key table read `0x0108` / write `0x0401`, feature toggles `0x010D`/`0x0403`,
  events pushed on `0x0204` after subscribing via `0x0201`/`0x0205`. (§5–§8)
- **For the PC goal:** the protocol is fully recovered, but the transport is classic SPP, not
  BLE. `bleak` (BLE-only) will only work if the earbuds happen to expose a GATT control
  service — the APK gives no evidence they do. Public research (QuickBuds) confirms the
  Air8 Pro works on PC over RFCOMM; Windows options are in §11. This is the #1 thing to
  verify on the actual device. (§11)

---

## 1. Device identity & vendor routing

- Model-name match: `com/realme/iot/common/utils/HeadsetUtil.java` static block field
  `s0 = "realme Buds Air8 Pro"` (~line 220); exact-match helper `w(str)` at lines 738–740.
- Local RUS config asset `assets/headsetRusConfig/dn4PRxdiX3hnEQdmbRkdQE5cEEFpblRTZWlOAg==`
  (filename = ConstantEncrypt-encoded "realme Buds Air8 Pro") is plain JSON, dumped to
  `C:/Users/user/Documents/DIY/bt/tmp/air8pro-rus.json`:
  - `androidConfig.sdkVendor = "VENDOR_TL"`, `modelId = "066C12"`,
    `sppUUIDType = "TYPE_DEFAULT"`, `sppCmdInterval = 10` (ms), `delaySppConnect = "0"`.
  - `productAttr`: `TYPE_TWS`, `noiseControlProtocol = PROTOCOL_STANDARD`,
    `pullSwitchProtocol = PROTOCOL_STANDARD`, `registerAllNotifyAtOnce = PROTOCOL_STANDARD`.
- Vendor routing: `com/realme/iot/headset/manager/HeadsetManagerFactory.java:61-77` —
  `VENDOR_LD`→`ld.LDHeadsetManagerImpl`, `VENDOR_WM`→`wm.WMHeadsetManagerImpl`,
  `VENDOR_TL`→`tl.TLHeadsetConnectionImp`.
- Vendor selection logic: `com/realme/iot/common/utils/HeadsetLocalRusConfigManager.java:117-136`
  — LD only for "realme Buds Air Neo"/"realme Buds Air"; WM only for Buds Q/Qs/Q2/Q2Neo/GoPodsD/
  Wireless Pro; **everything else (incl. Air8 Pro) = TL**.
- UI vocabulary for this model (`viewItems` in the RUS JSON): noise control (ANC/off/
  transparency + smart/deep/medium/light levels, voice strengthen, wind noise), sound effects
  (golden hearing, 3D sound, sound enhance, hi-res, dynamic), AI (assist, translate), game
  mode, white noise, **key setting (touch)**, personalized theme, triple-device connect,
  smart play/pause, auto answer, take photo, compactness detect, search headset, find phone;
  per-ear gestures: double click / triple click / long-press-1s with function options.

## 2. Transport: Classic RFCOMM/SPP (NOT GATT) for Air8 Pro

Evidence chain (all in `com/realme/iot/headset/tl/`):

1. `connectDevice()` — `TLHeadsetConnectionImp.java:1617-1652`:
   `this.k.a(mac, Product.b(name), name)` → `DeviceInfoManager.a()`.
2. `protocol/device/DeviceInfoManager.java:34-49` — `a()` hardcodes
   **`deviceInfo.setProductType(113)`** and `setMTU(600)`. (Only other `setProductType` call:
   `internal/DeviceConnectionImpl.java:204`, generic helper; `111`/`112` are never assigned
   to earbuds anywhere in the package.)
3. `internal/connect/impl/DeviceInteractionImpl.java:73-89` — `G(deviceInfo)`:
   `111`→`GattDevice`, `112`→`BRServiceDevice`, **`113`→`BRClientDevice`** (also default).
4. `internal/connect/br/BRClientDevice.java:237-252` — `f0()`: RUS `sppUUIDType ==
   "TYPE_DEFAULT"` → `BaseBRDevice.K`, else `BaseBRDevice.L`.
   `internal/connect/common/BaseBRDevice.java:13-16` + `ld/util/LDConstant.java:10`:
   - `K = 00001101-0000-1000-8000-00805F9B34FB` (standard SPP) ← **Air8 Pro (TYPE_DEFAULT)**
   - `L = 0000079A-D102-11E1-9B23-00025B00A5A5` (OPPO vendor UUID)
   - `I/J = db764ac8-4b08-7f25-aafe-59d03c27bae3 / …bae4` (used by `BRServiceDevice`,
     productType 112 — not Air8 Pro).
5. `internal/connect/br/BRClientConnection.java:163-188` — `o0()`:
   `bluetoothDevice.createRfcommSocketToServiceRecord(uuid)` (SDP-based RFCOMM connect).
6. **Bond required**: `BRClientConnection.java:231-241` — `s0()`: if not bonded
   (`p0()`), logs *"device is not bonded, abort to connect"* and aborts. The app pairs at
   device-add time: `com/realme/link/devices/BluetoothDeviceManager.java:1172`,
   `com/realme/iot/common/utils/HidConnectUtil.java:140-143,221`,
   `com/realme/link/devices/scan/SearchDeviceActivity.java:327`,
   `SearchTypeDeviceActivity.java:395` (`createBond()`).
7. Raw write path adds **no extra framing**: `internal/connect/common/BaseBRConnection.java:188-200`
   — `G()` writes the frame bytes straight to the socket `OutputStream` + `flush()`.
   Read loop: same file ~270-295 (`startReadLoop` → handler → wrapper reassembly).
8. Discovery is **classic inquiry**, not BLE scan: `com/realme/link/devices/BluetoothDeviceManager.java:1533`
   (`BluetoothAdapter.startDiscovery()`).

TL BLE path exists in code but is dead for earbuds (productType 111 never assigned):
`internal/connect/ble/GattConnection.java` (connectGatt transport LE ~line 431,
`requestMtu(512)` ~line 359), `UUIDStorage.java` defaults service `0000180d`/char `00002a37`
(Heart Rate UUIDs — legacy placeholder, no overrides found), `GattWriteCommand.java:28-35`,
CCC `00002902` (`GattSetNotificationCommand.java:16`).

Per-model transport params (`internal/DeviceConnectionImpl.java:273-332`, `t()`):
productType 113 → `OPPOv1Wrapper` with frame size = device MTU (**600** for BR),
inter-command delay = RUS `sppCmdInterval` = **10 ms** (lines 322-323).

## 3. Wire framing (byte-exact)

### 3.1 Transport frame — `internal/message/wrapper/OPPOv1Wrapper.java`

```
offset  size  field
0       1     0xAA            SOF (constant u = -86, line 20)
1       1-2   LEB128 length   value L = 2 + P        (single-frame)
                              value L = 3 + P        (multi-frame slice)
                              where P = packet byte count (§3.2); 7 bits/byte, LSB group
                              first, bit7 = "more groups follow" (o() lines 325-345,
                              n() decode lines 310-323; varint byte count from j() 197-205:
                              1 byte if payload ≤125/124 else 2)
1+iJ    1     CTRL            bits0-1 frag type: 0=single, 1=first, 2=middle, 3=last
                              bit2 = flag4 (always 0 in this app), bit3 = encrypt (always 0)
                              (m() lines 235-310; b5 = z2?8:b3; z4→|4; callers pass
                              z2=z4=false via c() lines 44-48 → m(bArr,false,false))
2+iJ    1     0x00            reserved byte, always 0 (m(): bArr2[iJ+2] = b3, b3=0)
3+iJ    0/1   FSN             frame sequence number (0-based), ONLY in multi-frame messages
                              (m(): bArr2[iJ+3] = i when hasFSN)
…       P     payload         = complete Packet (§3.2)
```

- Multi-frame splitting: first slice fragtype 1, middle 2, last 3; slice payload capacity =
  frameSize − varintLen − 4 (m() lines 240-260).
- Receiver parse: `f()` lines 65-99 — checks `bArr[0]==0xAA`, varint at offset 1,
  ctrl at `i+1` (&3), single payload from `i+3`, multi payload from `i+4` (FSN skipped).
- Stream reassembly across socket reads: `i()` lines 111-190 ("spliceMTUPackage").
- **No CRC anywhere**: `internal/message/utils/CRCUtil.java:33-41` implements CRC-16/USB but
  has **zero references** in the decompiled tree (dead code).
- **No encryption**: wrapper encrypt bits hardcoded false (§3.1 CTRL); `tl/common/enums/
  EncryptType.java` is an unused stub; no `Cipher`/`AES` usage anywhere in `tl/`.

### 3.2 Packet — `protocol/packet/Packet.java`

```
offset  size  field
0       2     cmdId   u16 LE   bit15 = response flag (constants: e=32767 mask, f=32768 flag,
                               lines 10-11; j() = (a & 32768) != 0)
2       1     transferId  u8   per-device sequence 0..255 (PacketFactory.f() lines 49-69:
                               increments per send per MAC, wraps 255→0); responses echo it
                               (Packet.c() lines 50-52: new Packet(cmd|0x8000, same transferId))
3       2     dataLen u16 LE
5       N     payload
```

- `Packet.a()` lines 50-60 serializes (all LE via `ProtocolUtil.c(..., z=true)`).
- Listener key = `(transferId << 16) | (cmdId & 0x7FFF)` (`g()` lines 66-68).

### 3.3 Cross-check vs public captures (known-protocols.md §3)

Public example `AA 0A 00 00 04 04 06 03 00 01 01 01` = set-ANC-off:
`04 04` = cmd 0x0404 LE, `06` = transferId, `03 00` = len 3, `01 01 01` = [left,right,level]
— matches `SetCommandManager.a()` (§5.3) exactly. Battery response example decodes per §6.1.
Frame length math matches: single-frame L = 2 + P where P = 5 + dataLen.

## 4. Command ID scheme & routing

`TLHeadsetConnectionImp.java:2061-2090` — `r5()` (handleRecvPacket) routes on
`Protocol.a(cmd) = cmd & 0x7F00` (`protocol/packet/Protocol.java:193-195`, `b = 32512` line 72):

| masked cmd      | family              | handler |
|-----------------|---------------------|---------|
| `0x01xx` (256+) | get/poll/status     | `PollCommandManager.u0()` |
| `0x02xx` (512+) | notifications       | `NotificationCommandManager.t()` |
| `0x03xx` (768+) | upgrade/OTA         | `UpgradeManager` (do not touch) |
| `0x04xx` (1024+)| set commands        | `SetCommandManager.e()` |
| `0x05xx` (1280+)| device→app requests | `RequestCommandManager.f()` |
| `0x0Fxx` (3840+)| debug               | `DebugCommandManager` |

- **Request IDs carry no response bit; the reply sets bit 15** (`cmd | 0x8000`) and echoes
  the transferId. Example: request `0x0106` → reply `0x8106`.
- First payload byte of every reply = **status** (`CommandUtil.n()` `CommandUtil.java:455-465`;
  `0` = OK, checked everywhere via `CommandUtil.n(0, data) != 0` → fail).
- Always-available commands (capability-independent), `Protocol.java` static block
  `c2 = {256, 257, 258, 259, 260, 267, 3840}`.
- Capability bitmap: request `0x0100` (256, empty payload) → reply `0x8100`
  `[status, capBytes…]`; each bit N enables the commands in `Protocol.b2[N]`
  (`Protocol.java:181+`, **61 bits** in this app version). `l0()` (PollCommandManager.java:831-879)
  collects the supported set and then fires the full device-info poll (§9).
  Notable bits: 0→261 firmware, 1→262 battery, 3→264/1025 keys, 4→265 ear status,
  5→1024 find-mode, 6→1026 free-music, 7→269/1027 feature switches, 8→268/1028 ANC,
  10→1030/271 EQ, 11→272/1031 high-volume, 15→1034/273 auto-power-off, 19→hearing
  (1038/1037/277/278), 22→517 multi-notify, 25→280/1041 restore, 26→282/1042 personalized
  NR, 29→274/1035 multi-connect, 30→286/287/1045 ear-scan, 32→288 language,
  34→290/1048 EQ info, 38→292/1051 bass, 43→1054 spatial, 46→296/1294 use-time,
  54→300 multi-bass, 58→305/1064 AI, 60→1068 mic.
  (Public QuickBuds table has 69 bits — newer/other models; respect the bitmap either way.)

## 5. Command tables

### 5.1 GET/poll family (`tl/protocol/commands/PollCommandManager.java`)

Master sequence `i(str)` lines 728-762 (fired on connect after capability handshake):
sends 257, 267, 262, 288, 269, 268, 261, 263, 264, 265, 271, 272, 273, 277, 290, 296, 282,
280([1]), 292, 300, 305, then handler msg 7 → notification subscribe (§5.3) etc.

| cmd (req→reply) | name | request payload | reply payload | parse cite |
|---|---|---|---|---|
| `0x0100`→`0x8100` | capability | — | `[status, capBytes…]` | l0() 831-879 |
| `0x0101`→`0x8101` | MTU | `[00 02]` (512 LE16) | `[status, mtu u16 LE]` | D() 152-160, m0() 881-899 |
| `0x0102`→`0x8102` | vendor id | `[BA 07]` (1946=0x079A LE16, `Protocol.f2`) | `[status, vendorId u16 LE]` | F() 170-179, o0() 938-957 |
| `0x0103`→`0x8103` | product id | — | `[status, productId u24 LE]` (len 4) | E() 162-168, n0() 915-936 |
| `0x0104`→`0x8104` | protocol version | `"001"` ASCII (`Protocol.g2="0.0.1"` joined) | `[status, …]` | B() 131-142, k0() 810-829 |
| `0x0105`→`0x8105` | **firmware versions** | — | `[status, count, ASCII "devType.versionType.version" triples joined by "."]` — count×3 dot-tokens; devType 1/2/3 = L/R/case, versionType 2/3, version digit-string formatted `M.m.p` (`ProtocolUtil.h()`) | G() 180-189, p0() 971-990, `CommandUtil.j()` 386-410, `sdk/VersionInfo.java`, q5() `TLHeadsetConnectionImp.java:2026-2049` |
| `0x0106`→`0x8106` | **battery** | — | `[status, count, count×(devType u8, levelByte)]` levelByte: bits0-6 = %, bit7 = charging | g() 668-676, W() 414-429, `CommandUtil.d()` 203-221, `sdk/BatteryInfo.java` |
| `0x0107`→`0x8107` | upgrade capability | — | `[status, count, count×2B UpgradeInfo]` | M() 247-254, r0() 1041-1069 |
| `0x0108`→`0x8108` | **key/gesture table** | `[count, buttonIds…]` (e.g. `[0E 01 03 04 05 06 0B 0C 08 0D 11 1F 1A 1B 00]`) | `[status, count, count×4 (devType, button, action, function)]` | t() 1088-1095 + u() 1106-1130, h0() 702-727, `commands/KeyFunctionInfo.java` |
| `0x0109`→`0x8109` | **ear status (wear/in-case)** | — | `[status, count, count×(devType, flags)]` flags: bit0 inv = in-box, bit1 = in-ear, bit2 inv = case-lid | l() 822-830, b0() 528-547, `CommandUtil.f()` 239-257, `commands/StatusInfo.java` |
| `0x010B`→`0x810B` | color id | — | `[status, colorId]` | k() 801-809, Y() 451+ |
| `0x010C`→`0x810C` | **ANC/noise-reduction level** | Air8 Pro: empty (y() 1283-1290); Air3/Lambo variants `[01 01]`=h() 693-700 / `[02 01]`=z() 1292-1299, dispatched by x() 1274-1281 | `[status, action, type, value]` (NoiseReductionInfo a/b/c) | a0() 508-521, `commands/NoiseReductionInfo.java` |
| `0x010D`→`0x810D` | **feature switch states** | `[count, featureIds…]` (K() 212-224 polls {7,6,4,5,11,8,17,19,24,9,26,12,29,27,54,38}) | `[status, count, count×(featureId u8, value u8)]` | L() 235-245, q0() 999-1020, w0() 55-121 |
| `0x010F`→`0x810F` | EQ status | — | `[status, eqId u8]` | j() 783-785, X() 433-446 |
| `0x0110`→`0x8110` | high volume | — | `[status, flag u8]` | s() 1071-1073, g0() 677-692 |
| `0x0111`→`0x8111` | auto power-off | — | `[status, minutes u8]` | e() 616-624, V() 400+ |
| `0x0112`→`0x8112` | multi-connect state | — | MAC-list per `CommandUtil.h()` | w() 1265-1272, i0() 764-781 |
| `0x0115`→`0x8115` | hearing enhancement data | — | `[status, count, count×3B, uid, name…]` | q() 990-998, Z() 467+ |
| `0x0116`→`0x8116` | hearing filter | `[count, data×3B, uid BE32]` | FreqPacket | r() 1021-1050, f0() 651-675 |
| `0x0118`→`0x8118` | ear restore data | `[count, dataIds…]` | `[status, count, count×(id, len u16 LE, data)]` | n() 897-919, c0() 558-588 |
| `0x011A`→`0x811A` | personalized-NR exist | — | `[status, exist]` | A() 122-130, j0() 787-800 |
| `0x011E`→`0x811E` | ear scan data | — | EarScanResult | o() 929-937, d0() 598-623 |
| `0x011F`→`0x811F` | ear scan filter | `[len u16 LE, data, uid BE32]` | FreqPacket | p() 952-983, e0() 625-641 |
| `0x0120`→`0x8120` | language | — | `[status, lang u8]` | m() 872-880, R() 316+ |
| `0x0122`→`0x8122` | all EQ info | — | `[status, EqInfo list]` | d() 589-596, P() 280+, `CommandUtil.b()` 42+ |
| `0x0124`→`0x8124` | bass engine | — | `[status, BassEngineInfo]` | f() 642-649, Q() 300+ |
| `0x0128`→`0x8128` | use time | — | `[status, count, count×(devType, time u32 LE)]` | N() 256-263, s0() 1075-1090, `CommandUtil.o()` 468-485, `commands/UseTimeInfo.java` |
| `0x0129`→`0x8129` | status features | `[count, featureIds…]` | `[status, count, count×(featureId, value u32 LE)]` | I() 193-200, T() 350-385 |
| `0x012C`→`0x812C` | multi bass engine | — | `[status, count, BassEngineInfo×]` | v() 1252-1260, S() 347-363 |
| `0x012A`→`0x812A` | feature detect | `[featureId]` | `[status, ?, u32 LE]` | b() 522-526, O() 264-280 |
| `0x0131`→`0x8131` | AI state | — | `[status, aiStatus, aiType]` | c() 549-557, U() 379+ |

EqInfo layout (`CommandUtil.b()` 42+): `isSelect u8, min i8, max i8, eqId u8, nameLen u8,
name, freqNum u8, freqNum×(freq u16 LE, gain i8)`.

### 5.2 Feature IDs (switch features, `0x010D`/`0x0403`/`0x0503`)

`commands/CommandProtocol.java:199-219` `SWITCH_FEATURE` = {1,2,3,4,5,6,7,8,9,11,12,17,19,24,26,27,29,38,54}.
Names recoverable from this APK's code:
- **5 = power saving** (`S5()` `TLHeadsetConnectionImp.java:1386-1391`, log "setPowerSavingMode")
- **7 = "party mode"** (w0→msg 24→`PartyModeStatus`, `TLHeadsetConnectionImp.java` case 24 ~line 470)
- **11 = hearing profile / Golden Hearing** (`y3()` 2399-2427 "switchHearIdFeature")
- **26 = wind-noise control** (`C5()` 788-793 "setControlWindNoise")
- others map to opaque SettingsInfo keys (4→11, 6→3, 8→16, 9→33, 12→29, 17→20, 19→22,
  24→31, 27→38, 29→36, 38→42, 54→46 — `TLHeadsetConnectionImp.java` handleMessage cases 23-61).
  Public QuickBuds table (known-protocols.md §5) gives different ids for some features
  (e.g. 17=power saving, 06=game mode) — **ids are model/app-version dependent; treat the
  table above as ground truth for this APK+model, verify others on-device.**
- Status sync push: `0x0503` (device→app) carries `[count, (featureId, status)×]`
  (`RequestCommandManager.a()` 31-46, `CommandUtil.i()` 367-384, `commands/FeatureSwitchInfo.java`).

### 5.3 SET family (`tl/protocol/commands/SetCommandManager.java`)

Reply = `0x84xx` `[status]` (dispatch `e()` lines 133-235).

| cmd | name | payload | cite |
|---|---|---|---|
| `0x0400` | setFindMode (find my earbuds) | `[01/00]` | q() 495-507 |
| `0x0401` | **setKeyFunction (touch/gesture table)** | `[count, count×(devType, button, action, function)]` (whole table) | s() 522-551 |
| `0x0402` | *device→app* "free music" (find-earbuds button on buds) | app replies `[00]` | e() case 1026 ~140-146; handler msg 8 `TLHeadsetConnectionImp.java:336-338` |
| `0x0403` | setSwitchFeature | `[featureId, 01/00]` | y() 646-658 |
| `0x0404` | **setNoiseReduction (ANC)** | `[left(01/02), right(01/02), wireLevel]` | a() 62-75 |
| `0x0405` | compactness detection | `[action]` | z() 660-671 |
| `0x0406` | setEQStatus (sound effect mode) | `[mode]` (or bool) | n() 411-422, o() 424-435 |
| `0x0407` | setHighVolume | `[01/00]` | r() 509-520 |
| `0x040A` | setAutoPowerOffTime | `[minutes]` | k() 373-385 |
| `0x040B` | setMultiConnectAction | `[01, mac 6B reversed, action]` | u() 567-586 |
| `0x040D` | generic action | `[actionId]` / `[actionId, x]` / `[actionId, x, u32 LE]`: 2=compactness action, 4=ear-scan start/stop `[04, on, u32 uniqueId]` | g() 266-289; callers `TLHeadsetConnectionImp.java:1433-1445` (U3), 1751 |
| `0x040E` | hearing detection process | `[3, 1, data×3]` / `[action, count, data×3, uid, name]` | A() 41-60, i() 324-357 |
| `0x0411` | setRestoreData | `[count, items…]` | w() 601-630 |
| `0x0412` | setPersonalizedNR | `[action]` | v() 588-599 |
| `0x0415` | ear-scan process data | `[action, (len u16 LE, data, uid BE32)]` | h() 291-322 |
| `0x0418` | setEqInfo (custom EQ) | `[action(05=delete?), min, max, eqId, nameLen, name, freqCount, freqCount×(freq u16 LE, gain i8)]` | p() 437-493 |
| `0x041B` | setBassEngine | `[min, max, cur, type?]` | l() 387-405, m() 407-409 |
| `0x041E` | setSpatialAudioType | `[type]` | x() 632-644 |
| `0x0428` | setAIStatus | `[status, type]` | j() 359-371 |
| `0x042C` | setMicState | `[state]` | t() 553-565 |

### 5.4 Notification family (`tl/protocol/commands/NotificationCommandManager.java`)

| cmd | name | payload | cite |
|---|---|---|---|
| `0x0200`→`0x8200` | getNotificationCapabilities | — | `[status, count, eventIds…]` | b() 48-52, i() 124-154 |
| `0x0201`→`0x8201` | registerNotification | `[eventId]` | c() 54-60, r() 281-293 |
| `0x0202`→`0x8202` | unregisterNotification | `[eventId]` | c() 54-60 (x0), g() 105-122 → parses event at offset 1 |
| `0x0203`→`0x8203` | cancelRegisterNotification | `[eventId]` | a() 42-46, f() 91-103 |
| `0x0204` | **event push (unsolicited)** | `[eventCode, event data…]` | t() 303-347 (`iF == 516` → l() 230-237 → k() at offset 0) |
| `0x0205` | registerMultiNotification | `[count, eventIds…]` | v() 353-371 |

Subscription flow: after connect, app sends `0x0200`; on reply registers each offered event
(`0x0201` per event, or `0x0205` batch when supported — t() lines 317-333); events then arrive
on `0x0204`. (t0()→C()→256→0x8100→i()→msg 7→n.b() = `NotificationCommandManager.b()` 512.)

### 5.5 Device→app requests (`tl/protocol/commands/RequestCommandManager.java`, f() 105-142)

**Must be answered or the link may drop** (public research: Nord Buds reset after 3-5 s).

| cmd | name | app reply | cite |
|---|---|---|---|
| `0x0500` | time sync | `[00, unixSeconds u32 LE]` | i() 172-180 |
| `0x0502` | operation (action 5/6) | — | h() 159-170 |
| `0x0503` | feature-switch sync | — | a() 31-46 |
| `0x0504` | EQ mode change | — | e() 93-103 |
| `0x0506` | custom EQ push | — | d() 78-91 |
| `0x0508` | bass engine status | — | c() 67-76 |
| `0x050E` | use-time push | — | g() 144-157 |
| `0x0516` | one-shot audio data | — | b() 48-65 |

## 6. Event codes (pushed on `0x0204`)

Dispatch `k()` lines 156-228; enum `CommandProtocol.java:151-163` `NOTIFICATION_EVENT`:

| event | name | payload | cite |
|---|---|---|---|
| `01` | battery change | same as `0x8106` body (after event byte) | k() 186-193 |
| `02` | ear status change (wear/in-case) | StatusInfo list | k() 194-201 |
| `03` | **ANC change** | `[action, type, value]` NoiseReductionInfo | k() 202-208 |
| `04` | compactness detection | 2×CompactnessDetectionInfo | k() 209-210, j() 147-154 |
| `05` | (feature ~6) | `[value]` → msg 21 | m() 239-242 |
| `06` | multi-connect state | MultiConnectInformations | k() 215-216, h() 115-122 |
| `07` | (feature ~7 / party mode) | `[value]` → msg 24 | o() 264-267 |
| `08` | hearing-protect status | `[kind(2/4), value]` → msg 30/46 | n() 244-262 |
| `0B` (11) | personalized-NR result | PersonalizedNoiseReductionResult | p() 269-275 |
| `0E` (14) | ear scan result | EarScanResult | k() 172-181 |
| `0F` (15) | public event | `[mask u16 LE]`: bit3 = volume level byte follows, bit1 = AI state (2 more bytes) | e() 66-90 |
| `F1` (-15) | **user interaction / touch gesture** | `[devType, button, buttonAction, function, scene, options u16 LE ×]` | k() 156-171, `commands/UserInteractionEventInfo.java` |

Gesture enums: `BUTTON_ACTION` 1-10, `DEVICE_BUTTON` 0-6 (`CommandProtocol.java:48-58, 68-75`);
`ActionScene` 1-3 (lines 41-45). Public fn-byte table (known-protocols.md §5): fn `00` none,
`01` play/pause, `03` voice assistant, `05` prev, `06` next, `08` ANC cycle, `0B/0C` vol
up/down, `11` game mode… (model-dependent — verify on-device).

## 7. ANC wire values (Air8 Pro)

`O5()` `TLHeadsetConnectionImp.java:1196-1237` maps UI setting → wire byte for `0x0404`:

| UI value | wire byte | meaning (public realme table, known-protocols.md §5) |
|---|---|---|
| 1 | `08` | Deep / plain ANC on |
| 2 | `01` | Off |
| 4 | `02` | Transparency |
| 8 | `04` | Light |
| 16 | `16` (`0x10`) | Medium |
| 32 | `32` (`0x20`) | Smart |

Inverse map in event-3 handler (case 20, line 439+). Cycle-mode variant `P5()` 1266-1298:
UI 6→3, 5→10, 3→9 (+ special 11) via `0x0404 [02, side, value]`.
Public QuickBuds models.json for Air8 Pro (`066C12`) lists the same wire bytes
(Off `01`, Transparency `02`, Light `04`, Deep `08`, Medium `10`, Smart `20`) — **two
independent sources agree**.

## 8. Battery / wear / firmware payload details

- **Battery** (`sdk/BatteryInfo.java` ctor): per device `[devType, raw]`; `level = raw & 0x7F`,
  `charging = (raw & 0x80) != 0`. devType: **1 = left, 2 = right, 3 = case**
  (`TLHeadsetConnectionImp.java` case 10 handler ~342-380: `HeadsetRole.LEFT_EAR/RIGHT_EAR/BOX_EAR`).
  Public capture confirms: `00 03 01 C6 02 C6 03 46` = L 70% charging, R 70% charging, case 70%.
- **Wear status** (`commands/StatusInfo.java` ctor): per device `[devType, flags]`;
  `inBox = (flags & 1) == 0`, `inEar = (flags & 2) != 0`, `caseLid = (flags & 4) == 0`.
- **Firmware** (`0x8105`): `[status, count, ASCII]` — remaining bytes are a dot-joined string
  of `count×3` tokens `(devType, versionType, versionDigits)`; digits formatted `M.m.p`
  by `ProtocolUtil.h()`; devType 1/2/3 = L/R/case; consumed in q5() (`TLHeadsetConnectionImp.java:2026-2049`,
  TWS version = PodsUtils.a(left, right)).
- **UseTime** (`commands/UseTimeInfo.java`): per device `[devType, time u32 LE]` (5 bytes each).

## 9. Connect & init sequence (as implemented)

1. OS: classic discovery + **bond/pair** (link package, §2.6). App then:
2. `connectDevice()` (`TLHeadsetConnectionImp.java:1617`) → DeviceInfo(productType 113, MTU 600)
   → `BRClientDevice` → RFCOMM socket to SPP UUID (§2). 10 ms between commands.
3. On socket up → `x5()` (`TLHeadsetConnectionImp.java:2351-2394`) → after 50 ms
   `PollCommandManager.t0()`→`C()`: send **`0x0100`** capability (empty).
4. Reply `0x8100` → `l0()` builds supported-command set → fires `i()` master poll (§5.1):
   MTU, color, battery, language, feature states, ANC level, firmware, upgrade cap, key table,
   ear status, EQ, high-vol, auto-power-off, hearing, all-EQ, use-time, pers-NR, restore,
   bass, multi-bass, AI-state.
5. Msg 7 → `NotificationCommandManager.b()`: send `0x0200` (notification capabilities);
   on `0x8200` register offered events (`0x0201`/`0x0205`); events start arriving on `0x0204`.
6. Steady state: answer device→app requests (`0x0500` time sync etc., §5.5);
   per-send timeout 5 s (`protocol/PacketTimeoutProcessor.java:16-18`, retry/disconnect logic
   `b()/e()/f()` lines 55-187).
7. Public-research init notes (known-protocols.md §4): wait ~300 ms after connect, space
   messages ~200 ms; **skip the `0x0100` handshake and the buds silently ignore commands**.

## 10. Security summary

- **No protocol-level auth, no key exchange, no encryption, no CRC** (§3.1; `EncryptType` stub;
  CRCUtil dead).
- The only gate is the **OS-level bond** (§2.6) and the single-holder RFCOMM socket
  (public research: phone's Realme Link must be disconnected first).
- Status byte `00` = accepted; public captures list `0E` (put buds in ears), `0F/09`
  (busy/other device), `10` (low battery) as error statuses (known-protocols.md §3).

## 11. Implications for the Windows PC / Python goal — and open questions

**Transport reality check (the critical one):**
- The app controls the Air8 Pro over **Classic RFCOMM/SPP (`0x1101`), bonded** — not BLE GATT.
  `bleak` is BLE-only, so a bleak-based CLI works **iff** the earbuds also expose a GATT
  control service. The APK contains no GATT path for TL earbuds (§2), and the earbud-side
  GATT server is firmware — invisible to APK analysis. **Verify on the actual device first:**
  scan with nRF Connect/bleak; look for a `0000079A-D102-11E1-9B23-00025B00A5A5`-derived
  service (public research: write char `0100079A-…` write-without-response, notify
  `0200079A-…`, known-protocols.md §2) or any vendor service carrying the `0xAA` frames.
- If GATT is absent (likely, per APK evidence): use **classic RFCOMM from Windows**:
  - WinRT `RfcommDeviceService` + `StreamSocket` (protection level
    `BluetoothEncryptionAllowNullAuthentication`) — reachable from Python via `winsdk` or
    pythonnet (public clients EncoDeck/OBudsManager do exactly this, known-protocols.md §2/§7).
  - Or the SPP COM-port / Web Serial path (Windows maps standard SPP `0x1101` to a COM port
    for some setups; Realme-Web-Control does this).
  - The frame codec (§3) is transport-agnostic — the same Python encoder/decoder works for
    GATT or RFCOMM once a byte pipe exists.
- Public precedent: **QuickBuds supports Air8 Pro (`066C12`) on Windows without a phone**
  (known-protocols.md §6) — battery, ANC, game mode, Hi-Res, spatial, hearing profile, dual
  connection, gestures, wear confirmed working by owners.

**Open questions (unresolved from APK alone):**
1. Does the Air8 Pro expose the OPOv1 GATT service (`079A`-derived) at all? (On-device check.)
2. Exact semantics of feature ids beyond the four named in §5.2 (model-dependent; public
   table disagrees on some — verify per feature on-device).
3. ANC GET (`0x010C`) reply layout: app parses `[status, a, b, c]` (4 bytes) but Air8 Pro
   sends an empty request — whether the reply is `[status, 01, 01, mask…]` (public form
   `00 01 01 <mask>`) needs a device capture to confirm byte-for-byte.
4. Cloud RUS override: `HeadsetConfigManager` may fetch per-model config from the network at
   runtime (local asset is the fallback). A PC client should replicate the *observed*
   behavior, not trust the asset blindly.
5. `0x010C` request variants: Air8 Pro uses empty payload; Air3/Lambo use `[01 01]`/`[02 01]`
   (x() 1268-1275) — confirm which the Air8 Pro firmware expects.
6. CRCUtil exists but is unused — possibly legacy from another product line; ignore.
7. ProductType 111/UUIDStorage `0000180D`/`00002A37` (Heart Rate UUIDs) — legacy placeholder
   in the TL SDK; no earbud use found. Ignore.

## 12. Appendix A — LD/Airoha stack (other models, NOT Air8 Pro)

For completeness (old Buds Air / Air Neo = VENDOR_LD, Airoha chipset):
- BLE service `5052494D-2DAB-0341-6972-6F6861424C45` ("PRIM-AB03AirohaBLE"),
  read `43484152-2DAB-3141-…` ("CHAR-AB1AirohaBLE"), write `43484152-2DAB-3241-…`
  ("CHAR-AB2AirohaBLE"), VERIFIED_MTU=273 —
  `com/airoha/android/lib/physical/ble/AirohaBleController.java:126-128` (classes40.dex).
- SPP `00000000-0000-0000-0099-AABBCCDDEEFF`, CH2 `81C2E72A-0591-443E-A1FF-05F988593351`,
  CH3 `F8D1FBE4-7966-4334-8024-FF96C9330E15` — `com/airoha/android/lib/AirohaLink.java:48-50`.
- RaceCommand framing in `com/airoha/android/lib/RaceCommand/**`.
Not relevant to Air8 Pro control; listed only to rule it out.

## 13. Appendix B — key file index (jadx-out/sources/)

| area | file |
|---|---|
| vendor routing | `com/realme/iot/headset/manager/HeadsetManagerFactory.java` |
| model matchers | `com/realme/iot/common/utils/HeadsetUtil.java` |
| RUS config | `com/realme/iot/common/utils/HeadsetLocalRusConfigManager.java`, `com/realme/iot/common/model/rus/headset/HeadsetAndroidConfig.java` |
| connection impl | `com/realme/iot/headset/tl/TLHeadsetConnectionImp.java` |
| transport | `com/realme/iot/headset/tl/internal/connect/**` (br/, ble/, impl/, common/) |
| framing | `com/realme/iot/headset/tl/internal/message/wrapper/OPPOv1Wrapper.java`, `internal/message/MessageTransceiver.java`, `internal/TLVDataProcesser.java` |
| packets | `com/realme/iot/headset/tl/protocol/packet/{Packet,PacketFactory,Protocol}.java` |
| command managers | `com/realme/iot/headset/tl/protocol/commands/{Poll,Set,Notification,Request,Debug}CommandManager.java`, `CommandUtil.java`, `CommandProtocol.java` |
| payload beans | `com/realme/iot/headset/tl/sdk/{BatteryInfo,VersionInfo}.java`, `tl/protocol/commands/{StatusInfo,NoiseReductionInfo,KeyFunctionInfo,FeatureSwitchInfo,UseTimeInfo,UserInteractionEventInfo}.java` |
| crypto/CRC (dead) | `tl/internal/message/utils/CRCUtil.java`, `tl/common/enums/EncryptType.java` |
| bond | `com/realme/link/devices/BluetoothDeviceManager.java`, `com/realme/iot/common/utils/HidConnectUtil.java`, `com/realme/link/devices/scan/Search*Activity.java` |

RUS asset dump: `C:/Users/user/Documents/DIY/bt/tmp/air8pro-rus.json`.