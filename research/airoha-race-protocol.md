# Airoha RACE stack in Realme Link 5.8.811.2814 — runtime or factory?

Date: 2026-12-12. Sources: jadx decompile of `C:/Users/user/Documents/DIY/bt/apk/dex/classes40.dex` →
`C:/Users/user/Documents/DIY/bt/jadx-out/sources/...` (all cited paths relative to that `sources/` root),
plus APK assets. All airoha classes live in classes40.dex.

## VERDICT

**The Airoha `com.airoha.android.lib` stack IS a full runtime control channel — battery, key actions,
game mode, EQ (PEQ), ANC gain, TWS relay, OTA — but it is NOT the channel for Realme Buds Air 8 Pro.**

- It is the **VENDOR_LD** vendor stack, assigned only to legacy models "realme Buds Air" and
  "realme Buds Air Neo" (AB152x/AB153x chips).
- **Buds Air8 Pro (modelId `066C12`) is `VENDOR_TL`** per the bundled RUS config inside the APK
  (decrypted below). All 34 bundled device configs are VENDOR_TL; **zero** are VENDOR_LD.
  The 8 Pro's runtime protocol lives in `com/realme/iot/headset/tl/**` (own TLV packet protocol —
  see `com/realme/iot/headset/tl/internal/message/tlv/`, `.../tl/protocol/`), which is the
  HeadsetProtocol worker's scope.
- Factory-only parts of the airoha lib: **AntennaUT** (RF production test, no callers outside its own
  package), **RACE_FLASH_\*** / **RACE_STORAGE_\*** (production flash/storage tools), raw
  **NVKEY_WRITEFULLKEY** (factory NV write; also reused by the runtime EQ-save path).
  FOTA is runtime (OTA updates) but bricking-risky — treat opcodes as DO-NOT-SEND from a PC client.

## 1. Caller evidence (who instantiates the stack)

Only one non-airoha caller cluster exists (grep `com.airoha` over all decompiled java):
`com/realme/iot/headset/ld/helper/` — `LDHeadSetManager.java`, `SettingsManager.java`,
`OTAManager.java`, `AirohaLinkHelper.java`, `HeadAir*Listener.java`. No TL/WM callers.

Runtime wiring — `com/realme/iot/headset/ld/helper/LDHeadSetManager.java`:
- Fields: `AirohaLink a`, `AirohaMmiMgr b`, `AirohaPeqMgr c`, `Airoha153xMceRaceOtaMgr d` (lines 30–33).
- Lazy init `r()` (lines 615–628): `new AirohaLink(ctx)`, `new AirohaMmiMgr(a)`,
  `new Airoha153xMceRaceOtaMgr(a)`, `new AirohaPeqMgr(a, this)`.
- Consumer ops: battery `l()` → `mmiMgr.getBattery()` (388–398); key action set `E()` →
  `setKeyAction()` (113–118), get `p()` → `getKeyAction()` (594–600); game mode `D()`/`n()`
  (106–111, 404–415); EQ profile `B()` → `setPeqInternalIndexToRam()` (78–93), `q()` (602–613);
  OTA `F()`/`G()` → `startDualFota`/`startSingleFota` (120–132); connect `g()`/`h()` →
  `airohaLink.connect(mac)` (345–370).
- Callbacks: `OnBattery(byte side, byte level)` (197–202), `notifyGetKeyAction` (467–472),
  `notifyGameModeState` (458–464), `OnConnected/OnDisconnected` (205–245).

Vendor routing:
- `com/realme/iot/headset/manager/HeadsetManagerFactory.java` lines 61–77: cloud/local RUS config
  `androidConfig.sdkVendor` → `"VENDOR_LD"` → `LDHeadsetManagerImpl`, `"VENDOR_WM"` →
  `WMHeadsetManagerImpl`, `"VENDOR_TL"` → `TLHeadsetConnectionImp`.
- `com/realme/iot/headset/ld/LDHeadsetManagerImpl.java` line 30: `@Route(path = "/headset_ld/vendor")`.
- Local fallback mapping: `com/realme/iot/common/model/rus/headset/HeadsetLocalRusConfigManager.java`
  lines 117–136 `getAndroidConfig()`: `HeadsetUtil.k(str) || HeadsetUtil.j(str)` → **VENDOR_LD**.
- `com/realme/iot/common/utils/HeadsetUtil.java`: `S = "realme Buds Air"` (line 49),
  `U = "realme Buds Air Neo"` (line 51); `j()` compares S (595–597), `k()` compares U (603–605).
  → VENDOR_LD is hardcoded to those two 2020-era models.

**Buds Air 8 Pro proof (assets):** local RUS configs live in `assets/headsetRusConfig/`
(dir constant `HeadsetLocalRusConfigManager.java` line 33); filenames are encrypted with
`com/realme/iot/common/security/ConstantEncrypt.java` (double Base64 + XOR with key
`"#*8&@45***453$"`, `b[i] = (b[i] ^ key[i%16]) ^ (i & 0xFF)`; file content is plain JSON).
Decrypting filenames maps 34 device names. For **"realme Buds Air8 Pro"**
(file `dn4PRxdiX3hnEQdmbRkdQE5cEEFpblRTZWlOAg==`) the JSON contains:

```json
"androidConfig": { "modelId": "066C12", "sdkVendor": "VENDOR_TL",
                   "sppUUIDType": "TYPE_DEFAULT", "sppCmdInterval": 10, ... }
```

"realme Buds Air8" (`066812`) is also VENDOR_TL. Scan of all 34 configs: **34× VENDOR_TL, 0× VENDOR_LD**.
(Open question: a cloud RUS response could in principle override this; the APK's own bundled
fallback says TL for every modern model.)

## 2. GATT / SPP UUIDs (physical layer)

Transport selection — `com/airoha/android/lib/transport/AirohaLink.java` lines 281–285:
`BluetoothDevice.getType() == 2` (LE-only) → `AirohaBleController`, else → `AirohaSppController`.
Also explicit `connectBle()` / `connectSpp()` (299–317) and AB1520 channel variants
`connect(str, 2|3)` → `AirohaSppControllerCh2/Ch3` (498–521).

**BLE GATT** — `com/airoha/android/lib/physical/ble/AirohaBleController.java`:
- Service: `UUID_AIROHA_LE_MMI_SERVICE = 5052494D-2DAB-0341-6972-6F6861424C45` ("PRIM-AB03AirohaBLE") — line 126.
- Notify characteristic ("read"): `43484152-2DAB-3141-6972-6F6861424C45` ("CHAR-AB1AirohaBLE") — line 127;
  CCC descriptor (`getDescriptors().get(0)`) set to `ENABLE_NOTIFICATION_VALUE` (lines 117–120);
  `onCharacteristicChanged` → `AirohaLink.handlePhysicalPacket(value)` (31–36).
- Write characteristic: `43484152-2DAB-3241-6972-6F6861424C45` ("CHAR-AB2AirohaBLE") — line 128;
  `write()` → `writeCharacteristic` (196–206).
- MTU: `requestMtu(273)` on GATT connected (line 54); `connectGatt(ctx, false, cb)` (line 164).
  Flow: connect → MTU → discoverServices → find service/chars → enable notify → connected.

**SPP (RFCOMM)** — `AirohaLink.java` lines 48–50:
- `UUID_AIROHA_SPP = 00000000-0000-0000-0099-AABBCCDDEEFF` (used by `AirohaSppController.getConnUUID()`,
  `physical/spp/AirohaSppController.java` lines 216–217; also a server `listen()` mode, 242–249).
- `UUID_AIROHA1520_CH2 = 81C2E72A-0591-443E-A1FF-05F988593351` (`AirohaSppControllerCh2.java` 14–15).
- `UUID_AIROHA1520_CH3 = F8D1FBE4-7966-4334-8024-FF96C9330E15` (`AirohaSppControllerCh3.java` 16–17).

These are the same ASCII-embedded UUIDs found in classes40.dex strings; they map 1:1 to the
constants above (no byte-array builders involved — plain `UUID.fromString`).

## 3. RacePacket framing (RACE protocol)

`com/airoha/android/lib/RaceCommand/packet/RacePacket.java`:
- Constants: `START_CHANNEL_BYTE = 5` (0x05), `IDX_PAYLOAD_START = 6` (lines 8–9).
- **TX layout** (`getRaw()`, lines 51–72):
  `[0x05][type u8][len u16 LE][id/raceId u16 LE][payload...]`
  where `len = 2 (id) + payload.length` (`setPayload()`, lines 102–114). **No checksum/CRC** —
  `util/CRC8.java`, `util/Crc16.java` have zero callers in the airoha lib (grep).
- **Type byte** (`RaceCommand/constant/RaceType.java` lines 5–8):
  `0x5A` (90) CMD_NEED_RESP, `0x5C` (92) CMD_NO_RESP, `0x5D` (93) INDICATION, `0x5B` (91) RESPONSE.
- **RX parse** — `transport/PacketParser/RacePacketByH4Dispatcher.java`:
  valid packet iff `bArr[0] == 5`; `type = bArr[1]`; `raceId = U16LE(bArr[4..5])`;
  `payloadLen = U16LE(bArr[2..3]) - 2`; IND payload copied from `bArr[6]`.
  RESPONSE/IND status handling in `mmi/stage/MmiStage.java` `handleResp()`: `status = bArr[6]`.
  (The RX ctor `RacePacket(byte[])` lines 139–148 also reads `status@6`, `addr@7..10` — 4-byte BT
  address — but has no callers in the lib; treat RESPONSE layout as `[05][5B][len][id][status@6][payload@7+]`.)
- **TWS relay** (phone→agent→partner): `RaceCmdRelayPass` payload = `[Dst.Type, Dst.Id][inner raw packet]`
  (`RaceCommand/packet/fota/for153xMCE/RaceCmdRelayPass.java`); relay response inner packet starts at
  offset **8** (`fota/stage/for153xMCE/RelayRespExtracter.extractRelayRespPacket` = `copyOfRange(bArr, 8, len)`;
  outer status @6). `Dst` = `{Type u8, Id u8}` (`fota/stage/for153xMCE/Dst.java`).
- **Flow control**: commands needing resp (0x5A) get a 6000 ms timeout (`AirohaLink.java` line 53,
  `CmdTimeoutTask` 114–127); one outstanding cmd at a time via `QueuedCmdsCommander`
  (`sendOrEnqueue`, lines 446–459); retry limit 3 (`RacePacket.isRetryUpperLimit()` line 87).
- `AirohaLink.sendCommand()` (420–444) writes raw bytes to the physical layer (BLE write char or SPP socket).

## 4. Opcodes (RaceId) — consumer vs factory

Full table: `RaceCommand/constant/RaceId.java` (lines 5–78). Grouped by evidence:

### Runtime consumer controls (LD devices only)
| RaceId | Name | Payload / notes | Evidence |
|---|---|---|---|
| 3074 / 3286 | RACE_GET_BATTERY / RACE_BLUETOOTH_GET_BATTERY | cmd payload `[0x00]`; TWS battery arrives as IND 3286, level at `payload[2]` (`bArr[8]`), side flag `bArr[7]` | `mmi/stage/MmiStageGetBattery.java`, `RaceCommand/packet/fota/fotTws/RaceCmdTwsGetBattery.java` |
| 4608 | RACE_ANC_ON | payload `[0x01]` | `RaceCommand/packet/mmi/anc/RaceCmdAncOn.java` |
| 4609 | RACE_ANC_OFF | no payload | `.../RaceCmdAncOff.java` |
| 4610 | RACE_ANC_GET_STATUS | resp status only | `RacePacketByH4Dispatcher.parseSend` |
| 4611 | RACE_ANC_SET_GAIN | `[gain1, gain2]` | `.../RaceCmdAncSetGain.java` |
| 4612 | RACE_ANC_READ_PARAM_FROM_NVKEY | IND payload from `[6]` | `.../RaceCmdAncReadParamFromNvKey.java`, dispatcher |
| 4613 | RACE_ANC_WRITE_GAIN_TO_NVKEY | `[g1, g2]` | `.../RaceCmdAncWriteGainToNvKey.java` |
| 4353 | RACE_MMI_KEY_COMMAND | game mode: `[0xA4, 0x00]` ON / `[0xA5, 0x00]` OFF | `mmi/stage/MmiStageSetGameMode.java` genRacePackets |
| 2570 | RACE_SET_KEY_ACTION_NVKEY_TO_RAM | payload = opaque NV blob (app round-trips it; default hardcoded in `LDHeadSetManager.C()` line 97: `05005A000800000006005300080000000100330008000001`) | `mmi/stage/MmiStageSetKeyActionToRam.java` |
| 2571 | RACE_READ_KEY_ACTION_NVKEY_FROM_RAM | IND, payload from `[6]` | `.../MmiStageGetKeyActionFromRam.java` |
| 2569 | RACE_RELOAD_NVKEY_TO_RAM | `[nvkeyId u16 LE]` | `.../MmiStageReloadNv.java` |
| 3587 | DSP_REALTIME_PEQ | `[0x00][rateCount u16 LE][00 00]` then per rate: `[sampleRateId u16 LE][paramCount u16 LE][coef bytes]`; Rate enum 0=32k,1=44.1k,2=48k,3=16k,4=8k | `peq/PeqStageRealTimeUpdate.java` genCmd, `peq/CoefParamStruct.java`, `peq/Rate.java` |
| 5393 / 5649 | SET/GET_INTERNAL_PEQ_INDEX_TO/FROM_RAM | EQ profile index byte 1–4 | `LDHeadSetManager.B()` 78–93, `peq/PeqStageSetInternalIndexToRam.java` |
| 2557 | RACE_HOSTAUDIO_PEQ_SAVE_STATUS | EQ save status | `peq/PeqStageHostAudioSaveStatus.java` |
| 2561 | RACE_NVKEY_WRITEFULLKEY | `[nvkeyId u16 LE][value]`; NvKeyId: AUDIO_PATH=62003, NV_RECONNECT=14848 (`RaceCommand/constant/NvKeyId.java`) | `peq/PeqStageSaveCoef.java`, `RaceCmdWriteNv.java` |
| 2563 | RACE_NVKEY_RECLAIM | NV reclaim | `peq/PeqStageReclaimNvkey.java` |
| 3283/3284/3287 | BT client existence / agent-right / role switch | IND 3287: status @6 | `RaceCommand/packet/mmi/RaceIndRoleSwitch.java`, dispatcher |
| 3328 / 3329 | RELAY_GET_AVA_DST / RELAY_PASS_TO_DST | TWS partner discovery/relay | `mmi/AirohaMmiMgr.checkTwsLinkStatusChangeReport` 70–94 |
| 524 / 525 | GET/ SWITCH_POWER_MODE | power mode byte | `RaceCmdGetPowerMode/RaceCmdSwitchPowerMode.java` |

### Runtime but DANGEROUS (OTA — bricking risk)
7168–7193 `RACE_FOTA_*` + 7173 SOFTWARE_RESET + 1794–1807 FLASH + 1024–1185 STORAGE:
driven by `fota/Airoha153xMceRaceOtaMgr` via `LDHeadSetManager.F()/G()` (120–132) and
`OTAManager.java`. Runtime in-app, but **DO-NOT-SEND from a PC client** unless deliberately doing firmware updates.

### Factory / production-only — DO-NOT-SEND
- **AntennaUT** package (`lib/AntennaUT/`: AirohaRFMgr, AntennaInfoRpt, …, raceId 5888
  RACE_ANTENNAUT_REPORT_ENABLE): RF antenna production test. Grep shows **zero callers outside
  `com/airoha/android/lib/AntennaUT/`** — not wired to any UI/runtime path.
- 1794/1796/1799/1807 `RACE_FLASH_*` (protect bit, sector erase, page program, dual erase) and
  1024–1185 `RACE_STORAGE_*` (external flash programming): production flash tooling
  (`RaceCommand/packet/fota/forSingle/RaceCmdFlash*.java`, `RaceCmdStorage*.java`).
- 2560 `RACE_NVKEY_READFULLKEY` / 2561 raw write: factory NV access (2561 is *also* used by the
  runtime EQ-save path — sending arbitrary NV keys is unsafe).
- 7680–7689 `RACE_GET_BOOT_REASON`, `RACE_TOOL_ASSERT`, `RACE_GET_DUMP_ADDR`,
  `RACE_GET_OFFLINE_DUMP_ADDR`, `RACE_ONLINE_LOG_OVER_BT_START`, 7687 assert: debug/production logs.
- 3585/3586 SUSPEND/RESUME_DSP, 3595 AIRDUMP_ONOFF: DSP debug control.

## 5. Open questions

1. Cloud RUS could override `sdkVendor` per device at runtime; the APK's bundled fallback is
   authoritative for the APK but not proof of the server's current answer for `066C12`.
2. Key-action NV blob internal format (firmware-defined; app treats it as opaque hex,
   `SettingsManager.notifyGetKeyAction` stores it and `E()` writes it back, lines 387–392, 432–433).
3. Whether 8 Pro firmware exposes the Airoha GATT service at all — likely not (different stack);
   TL config says `sppUUIDType: TYPE_DEFAULT` (classic SPP path, consistent with the public
   OPOv1/ELNK findings in `research/known-protocols.md`).
4. Byte at offset 7 of a relay response (between outer status @6 and inner packet @8) — unidentified.
5. `RacePacket(byte[])` RX ctor (status@6 + addr@7..10) has no callers — dead or used by a
   non-decompiled dex; RESPONSE layout assumed without addr field.

## 6. Bottom line for the PC client goal

For **Buds Air 8 Pro**: ignore `com.airoha.android.lib` entirely — it is dead weight from legacy
Buds Air/Neo support. Use the TL stack's protocol (`com/realme/iot/headset/tl/**`, TLV-based,
SPP `TYPE_DEFAULT`) — cross-reference the HeadsetProtocol worker's OPOv1 findings.
The Airoha RACE protocol above is fully documented here only in case a legacy Buds Air/Neo
ever needs PC control (then: GATT service `5052494D-...`, write `43484152-...3241...`,
notify `...3141...`, frames `05 <type> <len16LE> <id16LE> <payload>`, no CRC).
