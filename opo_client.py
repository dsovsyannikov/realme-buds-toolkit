#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""opo_client.py — OPOv1 (OPPO/OnePlus/realme) earbud control CLI over Classic BT SPP.

Target: realme Buds Air8 Pro (product id 066C12), Windows SPP port COM4 (RFCOMM 00001101).
Specs: research/known-protocols.md, QuickBuds docs/OPPO-PROTOCOL.md,
       research/realme-headset-protocol.md (realme Link 5.8.811 APK decompile).

Wire format:
    AA <TotalLen LEB128 1-3B> <Slice> 00 [<Fsn>] <Cmd u16 LE> <Seq u8> <PayLen u16 LE> <payload>
  - TotalLen counts every byte after itself; whole frame: TotalLen = 7 + PayLen.
  - No checksum. Replies: cmd|0x8000 echoing Seq; payload[0] = status (00 = ok).
  - Bud pushes: cmd 0x0204 (and 0x05xx status pushes) with Seq FF.

Safety:
  - OTA group 0x03xx is hard-blocked everywhere (brick risk).
  - Every write is read back; old -> new is printed.
  - Switch ids 0x05 and 0x17 (power saving candidates, reboot the buds ~12 s)
    are refused unless --force.
  - The RFCOMM link is single-holder: close Realme Link / phone BT first.
"""

import argparse
import json
import queue
import struct
import sys
import threading
import time

try:
    import serial
except ImportError:  # pragma: no cover
    print("pyserial is required: pip install pyserial", file=sys.stderr)
    sys.exit(1)

# ---------------------------------------------------------------- constants

MAX_FRAME = 12388          # from heymelody-windows Packets.cs
INIT_PACE = 0.2            # one message per 200 ms (spec §6)
HANDSHAKE_TIMEOUT = 3.0
DEFAULT_TIMEOUT = 2.0

MODELS = {
    0x066C12: "realme Buds Air8 Pro",
    0x066812: "realme Buds Air8",
    0x064C12: "realme Buds Air7 Pro",
    0x064812: "realme Buds Air7",
    0x063012: "realme Buds Air6 Pro",
    0x061C12: "realme Buds Air5 Pro",
    0x062012: "realme Buds Air5",
    0x063C12: "realme Buds T310",
    0x066452: "realme Buds T500 Pro",
    0x065414: "OnePlus Buds 4",
    0x064414: "OnePlus Nord Buds 3 Pro",
    0x060C14: "OnePlus Buds Pro",
}

# realme ANC wire table (write table == report table, QuickBuds §14 [VENDOR],
# Air7 Pro owner [TESTED]; Air8 Pro models.json ancModes slots agree).
ANC_MODES = {
    0x01: "off",
    0x02: "transparency",
    0x04: "light",
    0x08: "deep/anc",
    0x10: "medium",
    0x20: "smart",
}
ANC_ALIASES = {
    "off": 0x01, "0": 0x01, "01": 0x01,
    "transparency": 0x02, "transp": 0x02, "ambient": 0x02, "2": 0x02,
    "light": 0x04, "4": 0x04,
    "deep": 0x08, "anc": 0x08, "8": 0x08,
    "medium": 0x10, "10": 0x10,
    "smart": 0x20, "20": 0x20,
}

# Feature switch ids (known-protocols.md §5 + realme Link APK notes).
# ids are hex as in the spec; dangerous ones reboot or disturb the buds.
SWITCH_NAMES = {
    0x04: "wear detection (auto play/pause)",
    0x05: "? / power saving (realme Link reports it here; APK: setPowerSavingMode)",
    0x06: "game mode (low latency)",
    0x07: "party mode",
    0x08: "auto-answer calls",
    0x09: "voice enhance",
    0x0B: "hearing profile / Golden Sound (dec 11)",
    0x0C: "personalised ANC applied",
    0x0F: "zen mode",
    0x11: "dual connection",
    0x13: "sound record",
    0x16: "lost reminder / fall detection",
    0x17: "power saving (public doc; reboots buds ~12 s)",
    0x18: "Hi-Res quality (status 02 likely from a PC without LDAC/LHDC)",
    0x1A: "wind noise reduction (dec 26)",
    0x1B: "spatial / 3D sound (realme)",
    0x1C: "smart volume",
    0x1D: "BassWave / bass boost",
    0x1E: "log collection",
    0x21: "game equalizer",
    0x26: "find phone (public doc)",
    0x27: "game sound",
    0x28: "game mode main switch",
    0x30: "adaptive volume",
    0x31: "adaptive ear",
    0x32: "conversation awareness",
    0x35: "hold volume",
    0x3A: "swift pair",
    0x3B: "head gestures",
    0x36: "virtual bass",
}
DANGEROUS_SWITCHES = {0x05, 0x17}   # power-saving candidates: reboot the buds

STATUS_QUERY_IDS = [0x05, 0x04, 0x06, 0x09, 0x0B, 0x11, 0x18, 0x1B]  # Air8 Pro models.json

# Bitmap bit -> commands enabled (QuickBuds OPPO-PROTOCOL.md §5, 69 bits).
BITMAP_TABLE = {
    0: ["0x0105 firmware"], 1: ["0x0106 battery"], 2: ["0x0107 upgrade cap"],
    3: ["0x0108/0x0401 gestures"], 4: ["0x0109 wear"], 5: ["0x0400 find earbuds"],
    6: ["0x0402 free-music"], 7: ["0x0403 feature switches"],
    8: ["0x010C/0x0404 ANC"], 9: ["0x0405 fit test"],
    10: ["0x0406/0x010F EQ"], 11: ["0x0407 volume enhancer"],
    13: ["0x0408 related devices"], 14: ["0x0409"],
    17: ["0x0114 codec"],
    19: ["0x040E/0x040D/0x0115/0x0116 golden sound"], 20: ["0x040F camera"],
    21: ["0x0410/0x0119 zen"], 22: ["0x0205 subscribe batch"], 23: ["0x0F00 debug"],
    25: ["0x0118/0x0411 restore"], 26: ["0x011A/0x0412 personalised ANC"],
    27: ["0x011C/0x0413 related-device info"],
    29: ["0x0112/0x040B dual connection"],
    30: ["0x011E/0x011F/0x0415 golden sound data"],
    31: ["0x040D"], 33: ["0x0121/0x0417 tones"], 34: ["0x0122/0x0418 custom EQ"],
    35: ["0x0419 host caps"], 36: ["0x011D/0x0414 free dialog"],
    37: ["0x0123/0x041A codecs"], 38: ["0x0124/0x041B BassWave"],
    39: ["0x0125/0x041C/0x0127/0x041D/0x041F account/screen"],
    40: ["0x0421/0x0023/0x0024/0x0022/0x0126/0x0129 spine health"],
    41: ["0xEF01"], 42: ["0xEF02"], 43: ["0xEF03/0x041E 3D source"],
    44: ["0x0420 game EQ"], 45: ["0x001C"],
    47: ["0x0422/0x012A spatial type"], 48: ["0xEF04"],
    49: ["0x0423/0x012B game sound"], 51: ["0x0424 LE audio"],
    52: ["0xEF06"], 54: ["0x012C realme dynamic bands"],
    55: ["0x0425/0x012E/0x0426 AI"], 56: ["0x012F batch query"],
    57: ["0x0427/0x0130 alert volume"], 58: ["0x0131/0x0428 AI translate"],
    59: ["0x0429/0x0132 device manager"], 60: ["0x0014"],
    61: ["0x042D/0x0133 tap sensitivity"], 62: ["0x042E multi-conversation"],
    63: ["0xEF07"], 64: ["0xEF08/0x0136/0x0433 LE-BR"],
    65: ["0xEF09"], 66: ["0x0431/0x0134 head gestures"],
    67: ["0x0432/0x0135/0x0435 voice assistant"], 68: ["0x0117 earbud identity"],
}
ALWAYS_ON = "0x0100-0x0104, 0x0106, 0x010B, 0x010D, 0x0F00, 0x0F03, 0x0F04"

PUSH_EVENTS = {
    0x01: "battery", 0x02: "wear", 0x03: "ANC", 0x04: "fit test",
    0x05: "game mode", 0x06: "dual connection", 0x07: "(no handler)",
    0x08: "hearing test status", 0x09: "hearing-enhancement stream",
    0x0A: "zen mode", 0x0B: "personalised ANC result", 0x0C: "(no handler)",
    0x0D: "related-device info", 0x0E: "ear scan result", 0x0F: "public event",
    0xF1: "gesture fired", 0xF2: "connected-devices info", 0xF3: "unknown",
    0xF4: "diagnostic JSON", 0xF5: "head gesture type", 0xF6: "head-motion result",
    0xF7: "voice-assist control", 0xF8: "LE/BR link state", 0xF9: "AI translation",
}

FN_NAMES = {
    0x00: "none", 0x01: "play/pause", 0x03: "voice assistant", 0x05: "prev",
    0x06: "next", 0x07: "volume-slide", 0x08: "ANC cycle", 0x0A: "device switch",
    0x0B: "vol up", 0x0C: "vol down", 0x0D: "switch devices", 0x11: "game mode",
    0x12: "zen", 0x16: "favourite", 0x19: "AI summary", 0x1C: "decline call",
    0x1D: "answer call",
}
ACT_NAMES = {1: "single", 2: "double", 3: "triple", 4: "hold", 5: "slide", 6: "long-hold"}
SIDE_NAMES = {1: "L", 2: "R", 4: "both"}


class OpoError(Exception):
    pass


class OpoTimeout(OpoError):
    pass


class SafetyRefused(OpoError):
    pass


# ------------------------------------------------------------------ codec

def leb128_encode(n: int) -> bytes:
    out = bytearray()
    while True:
        b = n & 0x7F
        n >>= 7
        if n:
            out.append(b | 0x80)
        else:
            out.append(b)
            return bytes(out)


def leb128_decode(buf: bytes):
    """Return (value, n_bytes) or (None, 0) if incomplete, or raise ValueError."""
    val = 0
    for i, b in enumerate(buf[:3]):
        val |= (b & 0x7F) << (7 * i)
        if not (b & 0x80):
            if val > MAX_FRAME:
                raise ValueError(f"frame length {val} > {MAX_FRAME}")
            return val, i + 1
    if len(buf) >= 3:
        raise ValueError("LEB128 length longer than 3 bytes")
    return None, 0


def build_frame(cmd: int, seq: int, payload: bytes = b"", slice_: int = 0, fsn: int = 0) -> bytes:
    inner = struct.pack("<HBH", cmd, seq, len(payload)) + payload
    if slice_ == 0:
        body = bytes([0, 0]) + inner
    else:
        body = bytes([slice_, 0, fsn]) + inner
    return b"\xaa" + leb128_encode(len(body)) + body


class Framer:
    """Incremental OPOv1 stream decoder (slicing tolerated, whole frames fast path)."""

    def __init__(self):
        self.buf = bytearray()
        self.msg = bytearray()
        self.slicing = False

    def feed(self, data: bytes):
        """Feed bytes; return list of (cmd, seq, payload)."""
        out = []
        self.buf += data
        while True:
            if not self.buf:
                return out
            if self.buf[0] != 0xAA:
                idx = self.buf.find(b"\xaa", 1)
                if idx == -1:
                    # keep a trailing 0xAA if present, else drop everything
                    if b"\xaa" in self.buf:
                        del self.buf[:len(self.buf) - 1]
                    else:
                        self.buf.clear()
                    return out
                del self.buf[:idx]
                continue
            try:
                length, lbytes = leb128_decode(bytes(self.buf[1:]))
            except ValueError:
                del self.buf[0:1]          # bad length: resync after the AA
                continue
            if length is None:
                return out                 # need more bytes
            total = 1 + lbytes + length
            if len(self.buf) < total:
                return out                 # incomplete frame
            frame = bytes(self.buf[1 + lbytes:total])
            del self.buf[:total]
            out.extend(self._frame(frame))
        return out

    def _frame(self, frame: bytes):
        if len(frame) < 2:
            return []
        slice_ = frame[0]
        if frame[1] != 0:
            # not per spec; treat leniently: no zero byte, no fsn
            inner = frame[1:]
        else:
            inner = frame[2:]
            if slice_ != 0:
                inner = frame[3:] if len(frame) >= 3 else b""
        if slice_ == 0:
            p = self._parse_inner(inner)
            return [p] if p else []
        if slice_ == 1:
            self.msg = bytearray(inner)
            self.slicing = True
            return []
        if slice_ in (2, 3):
            if not self.slicing:
                self.msg = bytearray()
            self.msg += inner
            if slice_ == 3:
                self.slicing = False
                p = self._parse_inner(bytes(self.msg))
                self.msg = bytearray()
                return [p] if p else []
        return []

    @staticmethod
    def _parse_inner(inner: bytes):
        if len(inner) < 5:
            return None
        cmd, seq, paylen = struct.unpack("<HBH", inner[:5])
        if len(inner) < 5 + paylen:
            return None
        return cmd, seq, inner[5:5 + paylen]


# ----------------------------------------------------------------- client

class OpoClient:
    def __init__(self, port="COM4", baud=115200, timeout=DEFAULT_TIMEOUT, debug=False):
        self.port = port
        self.baud = baud
        self.timeout = timeout
        self.debug = debug
        self.ser = None
        self._framer = Framer()
        self._lock = threading.Lock()          # serial write lock
        self._stop = threading.Event()
        self._reader = None
        self._seq = 0
        self._pending = {}                     # (cmd&0x7FFF, seq) -> queue.Queue
        self._pending_lock = threading.Lock()
        self.events = []                       # decoded pushes (for monitor)
        self._events_lock = threading.Lock()
        self.rx_log = bytearray()              # last raw RX bytes (diagnostics)
        self.bitmap = None                     # raw bitmap bytes from 0x8100
        self.product_id = None
        self.offered_codes = []
        self.init_done = False
        self.notes = []                        # init quirks (missing replies etc.)

    # -- lifecycle ---------------------------------------------------------

    def open(self):
        try:
            self.ser = serial.Serial(self.port, self.baud, timeout=0.2)
        except serial.SerialException as e:
            raise OpoError(
                f"cannot open {self.port}: {e}\n"
                f"hint: the RFCOMM/SPP link is single-holder — close Realme Link, the "
                f"phone's Bluetooth, or any other app holding the port; also check the "
                f"buds are out of the case and connected (classic audio up)."
            ) from e
        self._stop.clear()
        # fresh per-connection state so a retry starts clean
        self._framer = Framer()
        self._pending.clear()
        self.events.clear()
        self.rx_log.clear()
        self.notes.clear()
        self.init_done = False
        self.bitmap = None
        self.product_id = None
        self.offered_codes = []
        self._reader = threading.Thread(target=self._reader_loop, daemon=True,
                                        name="opo-reader")
        self._reader.start()

    def close(self):
        self._stop.set()
        if self._reader is not None:
            self._reader.join(timeout=1.0)
            self._reader = None
        if self.ser is not None:
            try:
                self.ser.close()
            except Exception:
                pass
            self.ser = None

    def __enter__(self):
        return self

    def __exit__(self, *exc):
        self.close()
        return False

    # -- io ------------------------------------------------------------------

    def _log_rx(self, data: bytes):
        self.rx_log += data
        if len(self.rx_log) > 8192:
            del self.rx_log[:len(self.rx_log) - 8192]
        if self.debug:
            print(f"[rx] {data.hex(' ')}", file=sys.stderr)

    def _reader_loop(self):
        while not self._stop.is_set():
            try:
                data = self.ser.read(512)
            except (serial.SerialException, OSError, ValueError) as e:
                if not self._stop.is_set():
                    self.notes.append(f"link error in reader: {e}")
                return
            if not data:
                continue
            self._log_rx(data)
            try:
                packets = self._framer.feed(data)
            except Exception as e:                      # framer is defensive; stay alive
                self.notes.append(f"framer error: {e}")
                self._framer = Framer()
                continue
            for cmd, seq, payload in packets:
                self._dispatch(cmd, seq, payload)

    def _dispatch(self, cmd: int, seq: int, payload: bytes):
        if cmd & 0x8000:
            key = (cmd & 0x7FFF, seq)
            with self._pending_lock:
                q = self._pending.pop(key, None)
            if q is not None:
                q.put((cmd, payload))
            elif self.debug:
                print(f"[rx-unmatched] {cmd:04x} seq={seq:02x} {payload.hex(' ')}",
                      file=sys.stderr)
            return
        if cmd == 0x0204:
            self._handle_push(seq, payload)
            return
        # bud-originated requests: answer or the link may reset (spec §11)
        if cmd == 0x0500:
            self._send_raw(build_frame(0x8500, seq,
                                       b"\x00" + struct.pack("<I", int(time.time()))))
        elif cmd == 0x051C:
            self._send_raw(build_frame(0x851C, seq, b"\x00\x00\x00"))
        elif cmd == 0x051D:
            self._send_raw(build_frame(0x851D, seq, b"\x01"))
        else:
            # 0x0503/0x0504/0x0510... status pushes and anything unknown: no answer
            with self._events_lock:
                self.events.append((time.time(), cmd, seq, payload))

    def _handle_push(self, seq: int, payload: bytes):
        with self._events_lock:
            self.events.append((time.time(), 0x0204, seq, payload))
        if not payload:
            return
        code = payload[0]
        if code == 0xF2:                              # connected-devices info
            self._send_raw(build_frame(0x8204, seq, b"\x00\xf2"))
        elif code == 0xF4:                            # diagnostic JSON
            body = payload[1:]
            ok = False
            try:
                ok = isinstance(json.loads(body.decode("utf-8", "replace")), dict)
            except Exception:
                ok = False
            reply = b"\x00\xf4" + body if ok else b"\x01\xf4"
            self._send_raw(build_frame(0x8204, seq, reply))

    def _send_raw(self, frame: bytes):
        with self._lock:
            if self.ser is None:
                raise OpoError("port closed")
            self.ser.write(frame)
            self.ser.flush()
        if self.debug:
            print(f"[tx] {frame.hex(' ')}", file=sys.stderr)

    def next_seq(self) -> int:
        self._seq = (self._seq + 1) % 0xFF            # 1..0xFE, never FF (push marker)
        if self._seq == 0:
            self._seq = 1
        return self._seq

    def request(self, cmd: int, payload: bytes = b"", timeout=None, seq=None):
        """Send a request; return (cmd_reply, payload). Raises OpoTimeout/SafetyRefused."""
        if cmd & 0xFF00 == 0x0300:
            raise SafetyRefused(f"OTA group command 0x{cmd:04x} is hard-blocked")
        if self.ser is None:
            raise OpoError("port not open")
        timeout = self.timeout if timeout is None else timeout
        seq = self.next_seq() if seq is None else seq
        q = queue.Queue()
        with self._pending_lock:
            self._pending[(cmd & 0x7FFF, seq)] = q
        self._send_raw(build_frame(cmd, seq, payload))
        try:
            return q.get(timeout=timeout)
        except queue.Empty:
            with self._pending_lock:
                self._pending.pop((cmd & 0x7FFF, seq), None)
            raise OpoTimeout(
                f"no reply to 0x{cmd:04x} seq={seq:02x} within {timeout}s "
                f"(last RX: {bytes(self.rx_log[-64:]).hex(' ') or 'nothing'})"
            )

    def request_status(self, cmd: int, payload: bytes = b"", timeout=None) -> int:
        """Request expecting a status byte; return it (0 = accepted)."""
        _c, p = self.request(cmd, payload, timeout=timeout)
        return p[0] if p else -1

    # -- init ------------------------------------------------------------------

    def bit(self, n: int) -> bool:
        if not self.bitmap:
            return False
        byte, bit = divmod(n, 8)
        return byte < len(self.bitmap) and bool(self.bitmap[byte] & (1 << bit))

    def init(self):
        """Handshake + subscribe + reads, per spec §4/§6. Raises OpoError on failure."""
        time.sleep(0.3)                               # wait 300 ms after connect
        # 1. handshake — mandatory; without it the buds ignore everything
        try:
            _c, p = self.request(0x0100, timeout=HANDSHAKE_TIMEOUT)
        except OpoTimeout:
            raise OpoError(
                "handshake 0x0100 got no reply (buds asleep/in case, wrong port, or "
                f"another holder). RX captured: {bytes(self.rx_log).hex(' ') or 'NOTHING'}"
            )
        if not p or p[0] != 0:
            raise OpoError(f"handshake refused: {p.hex(' ') if p else 'empty'}")
        self.bitmap = p[1:]
        time.sleep(INIT_PACE)
        # 2. product id
        try:
            _c, p = self.request(0x0103, timeout=1.5)
            if p and p[0] == 0 and len(p) >= 4:
                self.product_id = p[1] | (p[2] << 8) | (p[3] << 16)
        except OpoTimeout:
            self.notes.append("0x0103 product id unanswered")
        time.sleep(INIT_PACE)
        # 3. offered event codes
        try:
            _c, p = self.request(0x0200, timeout=1.5)
            if p and p[0] == 0 and len(p) >= 2:
                self.offered_codes = list(p[2:2 + p[1]])
        except OpoTimeout:
            self.notes.append("0x0200 offered-codes unanswered")
        time.sleep(INIT_PACE)
        # 4. subscribe: 0x0205 batch when the bitmap has bit 22, else 0x0201 per code
        desired = [0x01, 0x02, 0x03]                  # battery, wear, ANC
        codes = [c for c in desired if not self.offered_codes or c in self.offered_codes]
        try:
            if self.bit(22):
                body = bytes([len(codes)]) + bytes(codes)
                _c, p = self.request(0x0205, body, timeout=1.5)
                self.notes.append(f"subscribe 0x0205 {codes} -> {p.hex(' ') if p else 'no reply'}")
            else:
                for c in codes:
                    self.request(0x0201, bytes([c]), timeout=1.0)
                self.notes.append(f"subscribe 0x0201 per code {codes}")
        except OpoTimeout:
            self.notes.append(f"subscribe for {codes} unanswered (pushes may still work)")
        time.sleep(INIT_PACE)
        # 5. reads (tolerant: some models leave some unanswered)
        reads = [
            (0x010D, bytes([len(STATUS_QUERY_IDS)]) + bytes(STATUS_QUERY_IDS), "features"),
            (0x010C, bytes([0x01, 0x01]), "anc"),
            (0x0130, b"", "prompt volume"),
            (0x0106, b"", "battery"),
            (0x0109, b"", "wear"),
            (0x0108, b"", "gestures"),
            (0x0105, b"", "firmware"),
        ]
        for cmd, body, name in reads:
            try:
                self.request(cmd, body, timeout=1.5)
            except OpoTimeout:
                self.notes.append(f"init read 0x{cmd:04x} ({name}) unanswered")
            time.sleep(INIT_PACE)
        self.init_done = True

    def ensure_init(self):
        if not self.init_done:
            self.init()

    # -- drains ----------------------------------------------------------------

    def drain_events(self):
        with self._events_lock:
            ev, self.events = self.events, []
        return ev


# ---------------------------------------------------------------- parsers

def parse_battery(payload: bytes):
    """0x8106 payload: [00, count, (part, raw)...] -> list of (part, level, charging)."""
    if not payload or payload[0] != 0:
        return None
    count = payload[1]
    out = []
    off = 2
    for _ in range(count):
        if off + 1 >= len(payload):
            break
        part, raw = payload[off], payload[off + 1]
        out.append((part, raw & 0x7F, bool(raw & 0x80)))
        off += 2
    return out


PART_NAMES = {1: "L", 2: "R", 3: "case"}
WEAR_STATE_NAMES = {
    0: "in case (lid closed)", 1: "out of ear", 3: "in ear",
    4: "in case (lid open)", 5: "out of ear (lid open)", 7: "in ear (lid open)",
}


def parse_wear(payload: bytes):
    """0x8109 payload: maybe [00, count, ...] or [count, ...]; parts must be 1-3."""
    if not payload:
        return None
    for off in (1, 0):                                # status byte present or not
        if off >= len(payload):
            continue
        count = payload[off]
        if count == 0 or off + 1 + 2 * count != len(payload):
            continue
        ok = all(1 <= payload[off + 1 + 2 * i] <= 3 for i in range(count))
        if ok:
            return [(payload[off + 1 + 2 * i], payload[off + 2 + 2 * i])
                    for i in range(count)]
    return None


def parse_firmware(payload: bytes):
    """0x8105 payload: [00, count] + CSV 'type,versionType,version' triples."""
    if not payload or payload[0] != 0 or len(payload) < 2:
        return None
    try:
        csv = payload[2:].decode("utf-8")
    except UnicodeDecodeError:
        return None
    fields = [f for f in csv.split(",") if f != ""]
    triples = []
    for i in range(0, len(fields) - 2, 3):
        try:
            t, vt, v = int(fields[i]), int(fields[i + 1]), fields[i + 2]
        except ValueError:
            continue
        triples.append((t, vt, v))
    return triples


FW_TYPE_NAMES = {1: "L", 2: "R", 3: "case"}


def fmt_firmware(triples):
    best = {}
    for t, vt, v in triples:
        name = FW_TYPE_NAMES.get(t, f"type{t}")
        if name not in best or vt == 2:
            best[name] = v
    order = [n for n in ("L", "R", "case") if n in best]
    return "  ".join(f"{n} {best[n]}" for n in order)


def parse_anc_mask(payload: bytes):
    """0x810C 01 01 reply payload: [00, 01, 01, mask LE 1-4B] -> int or None."""
    if not payload or payload[0] != 0 or len(payload) < 4:
        return None
    if payload[1] != 1 or payload[2] != 1:
        return None
    return int.from_bytes(payload[3:], "little")


def anc_mask_bytes(value: int) -> bytes:
    n = max(1, (value.bit_length() + 7) // 8)
    return value.to_bytes(n, "little")


def anc_name(mask: int):
    if mask in ANC_MODES:
        return ANC_MODES[mask]
    return f"raw 0x{mask:02x}"


# ---------------------------------------------------------------- commands

def cmd_info(client: OpoClient, args):
    client.ensure_init()
    pid = client.product_id
    name = MODELS.get(pid, "unknown model") if pid else "?"
    print(f"Product id : {pid:06X}  ({name})" if pid else "Product id : (unanswered)")
    print(f"Bitmap     : {client.bitmap.hex(' ').upper() if client.bitmap else '(none)'}"
          f"  [{len(client.bitmap) * 8 if client.bitmap else 0} bits, LSB-first]")
    if client.bitmap:
        bits = [i for i in range(len(client.bitmap) * 8) if client.bit(i)]
        print(f"Bits set   : {bits}")
        for i in bits:
            cmds = BITMAP_TABLE.get(i, [])
            print(f"  bit {i:2d}: {' '.join(cmds) if cmds else '-'}")
    print(f"Always on  : {ALWAYS_ON}")
    # firmware
    try:
        _c, p = client.request(0x0105, timeout=1.5)
        tr = parse_firmware(p)
        if tr:
            print(f"Firmware   : {fmt_firmware(tr)}   (raw: {p[2:].decode('utf-8', 'replace')})")
        else:
            print(f"Firmware   : unparsed {p.hex(' ') if p else ''}")
    except OpoTimeout:
        print("Firmware   : 0x0105 unanswered")
    print(f"Offered ev.: {client.offered_codes and [f'{c:02X}' for c in client.offered_codes] or '(none)'}")
    if client.notes:
        print("Notes      : " + "; ".join(client.notes))
    relevant = {
        "battery 0x0106": client.bit(1), "ANC 0x010C/0x0404": client.bit(8),
        "EQ 0x010F/0x0406": client.bit(10), "switches 0x0403": client.bit(7),
        "gestures 0x0108": client.bit(3), "wear 0x0109": client.bit(4),
        "subscribe 0x0205": client.bit(22), "spatial 0x012A/0x0422": client.bit(47),
        "batch 0x012F": client.bit(56),
    }
    print("Tool caps  : " + ", ".join(f"{k}{'+' if v else '-'}" for k, v in relevant.items()))


def cmd_battery(client: OpoClient, args):
    client.ensure_init()
    _c, p = client.request(0x0106)
    parts = parse_battery(p)
    if not parts:
        print(f"battery: unparsed reply {p.hex(' ') if p else '(empty)'}")
        return
    for part, level, charging in parts:
        name = PART_NAMES.get(part, f"part{part}")
        lvl = f"{level}%" if level else "unknown (0)"
        print(f"{name:>4}: {lvl}" + ("  [charging]" if charging else ""))


def cmd_anc(client: OpoClient, args):
    client.ensure_init()
    _c, p = client.request(0x010C, bytes([0x01, 0x01]))
    mask = parse_anc_mask(p)
    if mask is None:
        print(f"anc: unparsed reply {p.hex(' ') if p else '(empty)'}")
        return
    old = anc_name(mask)
    print(f"current ANC: {old}  (mask 0x{mask:02X}, raw {p.hex(' ')})")
    if args.mode is None:
        return
    key = args.mode.lower()
    if key.startswith("0x"):
        try:
            value = int(key, 16)
        except ValueError:
            value = None
        if value not in ANC_MODES:
            print(f"unknown ANC mask '{args.mode}'")
            return
    elif key in ANC_ALIASES:
        value = ANC_ALIASES[key]
    else:
        print(f"unknown mode '{args.mode}'; known: {', '.join(sorted(set(ANC_MODES.values())))} (or 0xNN mask)")
        return
    # mask form (public doc; Air7 Pro tested): 0x0404 01 01 <mask LE>
    st = client.request_status(0x0404, bytes([0x01, 0x01]) + anc_mask_bytes(value))
    if st != 0:
        # per-bud form (realme Link APK): 0x0404 <L> <R> <level>; same wire values.
        print(f"mask form refused (status {st:02X}); trying per-bud form ...")
        st2 = client.request_status(0x0404, bytes([0x01, 0x01, value]))
        if st2 != 0:
            hint = {0x0E: " — put a bud in your ear first",
                    0x01: " — buds lack this id/mode",
                    0x02: " — refused now"}.get(st2, "")
            print(f"set failed: mask status {st:02X}, per-bud status {st2:02X}{hint}")
            return
    # always read back
    time.sleep(0.3)
    _c, p = client.request(0x010C, bytes([0x01, 0x01]))
    new = parse_anc_mask(p)
    print(f"ANC: {old} -> {anc_name(new) if new is not None else '?'} (read back)")


def cmd_eq(client: OpoClient, args):
    client.ensure_init()
    presets = [(0, "Nature Balance"), (1, "Bass Boost"), (2, "Clear Vocals"), (3, "Clear Bass")]
    if args.target in (None, "list"):
        _c, p = client.request(0x010F)
        cur = p[1] if p and p[0] == 0 and len(p) >= 2 else None
        cur_name = next((n for i, n in presets if i == cur), f"id {cur}" if cur is not None else "?")
        print(f"current EQ : {cur_name}  (raw {p.hex(' ') if p else ''})")
        print("presets    : " + ", ".join(f"{i}={n}" for i, n in presets))
        print("set with   : opo_client.py eq <id>")
        return
    try:
        eqid = int(args.target, 0)
    except ValueError:
        print(f"invalid EQ id '{args.target}'")
        return
    known = dict(presets).get(eqid)
    if known is None:
        print(f"warning: id {eqid} is not a known realme built-in (0-3); writing anyway")
    st = client.request_status(0x0406, bytes([eqid]))
    if st != 0:
        print(f"EQ set refused: status {st:02X}")
        return
    time.sleep(0.3)
    _c, p = client.request(0x010F)
    cur = p[1] if p and p[0] == 0 and len(p) >= 2 else None
    print(f"EQ -> {dict(presets).get(cur, f'id {cur}')} (read back)")


def cmd_wear(client: OpoClient, args):
    client.ensure_init()
    _c, p = client.request(0x0109)
    parts = parse_wear(p)
    if not parts:
        print(f"wear: unparsed reply {p.hex(' ') if p else '(empty)'}")
        return
    for part, state in parts:
        name = PART_NAMES.get(part, f"part{part}")
        desc = WEAR_STATE_NAMES.get(state & 0b1011, f"state {state}")
        extra = "  [fell out]" if state & 0x08 else ""
        print(f"{name:>4}: {desc} (raw {state}){extra}")


def cmd_firmware(client: OpoClient, args):
    client.ensure_init()
    _c, p = client.request(0x0105)
    tr = parse_firmware(p)
    if not tr:
        print(f"firmware: unparsed reply {p.hex(' ') if p else '(empty)'}")
        return
    for t, vt, v in tr:
        print(f"{FW_TYPE_NAMES.get(t, f'type{t}')} (versionType {vt}): {v}")


def parse_switch_id(tok: str):
    """Spec notation is hex (0B, 1A, 1B); 0x prefix optional."""
    try:
        v = int(tok, 16)
    except ValueError:
        return None
    return v if 0 <= v <= 0xFF else None


def cmd_switches(client: OpoClient, args):
    client.ensure_init()
    action = args.action.lower()
    if action == "list":
        ids = STATUS_QUERY_IDS
        _c, p = client.request(0x010D, bytes([len(ids)]) + bytes(ids))
        if not p or p[0] != 0 or len(p) < 2:
            print(f"switches: unparsed reply {p.hex(' ') if p else '(empty)'}")
            return
        count = p[1]
        off = 2
        got = {}
        for _ in range(count):
            if off + 1 >= len(p):
                break
            got[p[off]] = p[off + 1]
            off += 2
        for i in ids:
            name = SWITCH_NAMES.get(i, "?")
            val = got.get(i)
            mark = "  <-- DANGEROUS (reboots buds)" if i in DANGEROUS_SWITCHES else ""
            print(f"0x{i:02X} (dec {i:2d}): {val if val is not None else '—':>4}  {name}{mark}")
        missing = [i for i in ids if i not in got]
        if missing:
            print(f"(buds did not answer ids: {', '.join(f'0x{m:02X}' for m in missing)})")
        return
    if args.id is None:
        print("usage: switches get <id> | switches set <id> on|off [--force]")
        return
    sid = parse_switch_id(args.id)
    if sid is None:
        print(f"invalid switch id '{args.id}' (hex per spec, e.g. 0B, 1A, 1B)")
        return
    name = SWITCH_NAMES.get(sid, "?")
    if action == "get":
        _c, p = client.request(0x010D, bytes([0x01, sid]))
        if p and p[0] == 0 and len(p) >= 4 and p[2] == sid:
            print(f"switch 0x{sid:02X} ({name}): {'on' if p[3] else 'off'}")
        else:
            print(f"switch 0x{sid:02X}: no answer / id missing ({p.hex(' ') if p else ''})")
        return
    if action != "set":
        print("usage: switches list | get <id> | set <id> on|off [--force]")
        return
    if args.val is None or args.val.lower() not in ("on", "off"):
        print("usage: switches set <id> on|off")
        return
    val = 1 if args.val.lower() == "on" else 0
    if sid in DANGEROUS_SWITCHES and not args.force:
        raise SafetyRefused(
            f"refusing to write switch 0x{sid:02X} ({name}): power-saving ids reboot "
            f"the buds (~12 s link loss). Re-run with --force if you really mean it."
        )
    # read old state
    _c, p = client.request(0x010D, bytes([0x01, sid]))
    old = p[3] if p and p[0] == 0 and len(p) >= 4 and p[2] == sid else None
    if sid == 0x18:
        print("note: Hi-Res (0x18) usually answers status 02 from a PC — it needs the "
              "phone playing LDAC/LHDC.")
    st = client.request_status(0x0403, bytes([sid, val]))
    if st != 0:
        meaning = {0x01: "buds lack this id", 0x02: "buds refuse it now (condition)"}.get(st, "refused")
        print(f"set 0x{sid:02X} -> status {st:02X} ({meaning})")
        return
    time.sleep(0.4)
    _c, p = client.request(0x010D, bytes([0x01, sid]))
    new = p[3] if p and p[0] == 0 and len(p) >= 4 and p[2] == sid else None
    old_s = {0: "off", 1: "on"}.get(old, "?")
    new_s = {0: "off", 1: "on"}.get(new, "?")
    print(f"switch 0x{sid:02X} ({name}): {old_s} -> {new_s} (read back)")
    if new != val:
        print("warning: read-back differs from the written value — buds dropped it")


def cmd_spatial(client: OpoClient, args):
    client.ensure_init()
    modes = {"off": 0, "fixed": 1, "head": 2}
    if args.mode is None:
        # read current: try 0x012A (may be unanswered on realme), else switch 1B
        try:
            _c, p = client.request(0x012A, timeout=1.2)
            if p and p[0] == 0 and len(p) >= 2:
                print(f"spatial: type {p[1]} (0=off 1=fixed 2=head) via 0x012A")
                return
        except OpoTimeout:
            pass
        _c, p = client.request(0x010D, bytes([0x01, 0x1B]))
        if p and p[0] == 0 and len(p) >= 4 and p[2] == 0x1B:
            print(f"spatial: 3D sound switch 1B = {'on' if p[3] else 'off'}")
        else:
            print("spatial: no answer from 0x012A nor 0x010D[1B]")
        return
    key = args.mode.lower()
    if key not in modes:
        print("usage: spatial off|fixed|head")
        return
    t = modes[key]
    if client.bit(47):
        print(f"bitmap bit 47 set -> writing 0x0422 type {t}")
        st = client.request_status(0x0422, bytes([t]))
        if st != 0:
            print(f"0x0422 status {st:02X}; falling back to feature 1B")
        else:
            try:
                time.sleep(0.3)
                _c, p = client.request(0x012A, timeout=1.2)
                if p and p[0] == 0 and len(p) >= 2:
                    print(f"spatial: read back type {p[1]}")
                    return
                print("0x0422 accepted but 0x012A read unanswered (Air7 Pro quirk)")
            except OpoTimeout:
                print("0x0422 accepted; 0x012A read unanswered (Air7 Pro quirk)")
    # feature 1B path (realme): on/off only; head tracking not separately controllable
    val = 0 if t == 0 else 1
    if t == 2:
        print("note: feature 1B has no head-tracking variant; writing 1B=on (fixed)")
    st = client.request_status(0x0403, bytes([0x1B, val]))
    if st != 0:
        print(f"0x0403 1B set -> status {st:02X}")
        return
    time.sleep(0.4)
    _c, p = client.request(0x010D, bytes([0x01, 0x1B]))
    new = p[3] if p and p[0] == 0 and len(p) >= 4 and p[2] == 0x1B else None
    print(f"spatial: 1B {'on' if val else 'off'} -> read back {new}")


def cmd_monitor(client: OpoClient, args):
    client.ensure_init()
    seconds = args.seconds if args.seconds else 10.0
    print(f"monitoring for {seconds:g}s (Ctrl-C to stop early) ...")
    client.drain_events()                           # drop init-era events
    end = time.monotonic() + seconds
    shown = 0
    try:
        while time.monotonic() < end:
            ev = client.drain_events()
            for ts, cmd, seq, payload in ev:
                t = time.strftime("%H:%M:%S", time.localtime(ts))
                if cmd == 0x0204 and payload:
                    code = payload[0]
                    name = PUSH_EVENTS.get(code, f"code {code:02X}")
                    extra = decode_push(code, payload[1:])
                    print(f"{t}  push 0x{code:02X} {name:<24} {payload[1:].hex(' ')}  {extra}")
                else:
                    print(f"{t}  cmd 0x{cmd:04X} seq={seq:02x}  {payload.hex(' ')}")
                shown += 1
            if shown == 0:
                time.sleep(0.2)
            else:
                time.sleep(0.05)
    except KeyboardInterrupt:
        pass
    print(f"monitor done: {shown} event(s)")


def decode_push(code: int, body: bytes) -> str:
    try:
        if code == 0x01 and body:                    # battery
            n = body[0]
            parts = []
            for i in range(n):
                if 1 + 2 * i + 1 < len(body):
                    part, raw = body[1 + 2 * i], body[2 + 2 * i]
                    parts.append(f"{PART_NAMES.get(part, part)}={raw & 0x7F}%"
                                 + ("+" if raw & 0x80 else ""))
            return " ".join(parts)
        if code == 0x02 and body:                    # wear
            n = body[0]
            parts = []
            for i in range(n):
                if 1 + 2 * i + 1 < len(body):
                    part, st = body[1 + 2 * i], body[2 + 2 * i]
                    parts.append(f"{PART_NAMES.get(part, part)}={WEAR_STATE_NAMES.get(st & 0b1011, st)}")
            return " ".join(parts)
        if code == 0x03 and len(body) >= 4:          # ANC
            if body[0] == 1 and body[1] == 1:
                m = int.from_bytes(body[2:4], "little")
                return f"mode -> {anc_name(m)}"
            if body[0] == 2:
                return f"hold cycle kind={body[1]} mask={body[2:].hex(' ')}"
            if body[0] == 4 and body[1] == 1:
                m = int.from_bytes(body[2:4], "little")
                return f"smart level -> {anc_name(m)}"
        if code == 0xF1 and len(body) >= 5:          # gesture
            side, btn, act, fn, scene = body[0], body[1], body[2], body[3], body[4]
            return (f"{SIDE_NAMES.get(side, side)}/{btn} {ACT_NAMES.get(act, act)} "
                    f"fn={fn:02X}({FN_NAMES.get(fn, '?')}) scene={scene}"
                    + (f" opts={body[5:].hex(' ')}" if len(body) > 5 else ""))
        if code == 0x05 and body:                    # game mode
            return f"state={body[-1]}"
    except Exception:
        pass
    return ""


def cmd_raw(client: OpoClient, args):
    toks = args.bytes
    if not toks:
        print("usage: raw <hex bytes ...>   (full frame starting with aa, or: <cmd> [payload])")
        return
    if toks[0].lower() == "aa":
        try:
            frame = bytes.fromhex("".join(toks))
        except ValueError:
            print("invalid hex")
            return
        # decode cmd for the OTA guard
        try:
            length, lbytes = leb128_decode(frame[1:])
            slice_at = 1 + lbytes
            inner = frame[slice_at + (2 if frame[slice_at] == 0 else 3):]
            cmd = struct.unpack("<H", inner[:2])[0]
        except Exception:
            cmd = None
        if cmd is not None and cmd & 0xFF00 == 0x0300:
            raise SafetyRefused(f"OTA group command 0x{cmd:04x} is hard-blocked")
        client._send_raw(frame)
        print(f"sent raw frame: {frame.hex(' ')}")
    else:
        try:
            cmd = int(toks[0], 16)
            payload = bytes.fromhex("".join(toks[1:])) if len(toks) > 1 else b""
        except ValueError:
            print("invalid hex (raw takes hex bytes, e.g.: raw 0106  or  raw aa 07 00 00 ...)")
            return
        if cmd & 0xFF00 == 0x0300:
            raise SafetyRefused(f"OTA group command 0x{cmd:04x} is hard-blocked")
        try:
            c, p = client.request(cmd, payload, timeout=2.0)
            print(f"reply 0x{c:04X}: {p.hex(' ') if p else '(empty)'}")
        except OpoTimeout as e:
            print(f"{e}")
    time.sleep(0.3)
    ev = client.drain_events()
    for ts, cmd, seq, payload in ev:
        print(f"(push during raw: 0x{cmd:04X} {payload.hex(' ')})")


# ------------------------------------------------------------------- main

def build_parser():
    ap = argparse.ArgumentParser(
        prog="opo_client.py",
        description="OPOv1 earbud control CLI (realme Buds Air8 Pro over SPP/COM4).",
        epilog="Safety: OTA (0x03xx) hard-blocked; every write is read back; "
               "switches 0x05/0x17 (power saving) need --force.")
    ap.add_argument("--port", default="COM4", help="serial port (default COM4)")
    ap.add_argument("--baud", type=int, default=115200, help="baud (irrelevant for SPP)")
    ap.add_argument("--timeout", type=float, default=DEFAULT_TIMEOUT,
                    help="per-request timeout seconds (default 2)")
    ap.add_argument("--debug", action="store_true", help="trace frames on stderr")
    sub = ap.add_subparsers(dest="command", required=True)
    sub.add_parser("info", help="handshake bitmap, product id, firmware")
    sub.add_parser("battery", help="L/R/case battery levels")
    p = sub.add_parser("anc", help="read ANC; with MODE set it (off|transparency|light|deep|medium|smart)")
    p.add_argument("mode", nargs="?", help="off|transparency|light|deep|medium|smart")
    p = sub.add_parser("eq", help="read EQ, or set preset id (0 nature,1 bass,2 vocals,3 clear-bass)")
    p.add_argument("target", nargs="?", help="'list' or preset id")
    sub.add_parser("wear", help="wear detection state")
    sub.add_parser("firmware", help="firmware versions")
    p = sub.add_parser("switches", help="list | get <id> | set <id> on|off (ids hex: 0B, 1A, 1B ...)")
    p.add_argument("action")
    p.add_argument("id", nargs="?")
    p.add_argument("val", nargs="?")
    p.add_argument("--force", action="store_true",
                   help="allow dangerous switches (0x05/0x17 power saving: reboots buds)")
    p = sub.add_parser("spatial", help="read spatial; with MODE set it (off|fixed|head)")
    p.add_argument("mode", nargs="?")
    p = sub.add_parser("monitor", help="print bud pushes for N seconds (default 10)")
    p.add_argument("seconds", nargs="?", type=float)
    p = sub.add_parser("raw", help="debug: send hex bytes (full frame from aa, or <cmd> [payload])")
    p.add_argument("bytes", nargs="*")
    return ap


def extract_raw_cmd(toks):
    """Best-effort cmd from raw tokens (full frame from aa, or leading cmd). None if unclear."""
    if not toks:
        return None
    try:
        if toks[0].lower() == "aa":
            frame = bytes.fromhex("".join(toks))
            _length, lbytes = leb128_decode(frame[1:])
            slice_at = 1 + lbytes
            inner = frame[slice_at + (2 if frame[slice_at] == 0 else 3):]
            return struct.unpack("<H", inner[:2])[0]
        return int(toks[0], 16)
    except Exception:
        return None


def early_safety_check(args):
    """Refuse dangerous operations before touching the device (fail fast)."""
    if args.command == "switches" and str(args.action).lower() == "set":
        sid = parse_switch_id(args.id) if args.id else None
        if sid in DANGEROUS_SWITCHES and not args.force:
            raise SafetyRefused(
                f"refusing to write switch 0x{sid:02X} "
                f"({SWITCH_NAMES.get(sid, '?')}): power-saving ids reboot the buds "
                f"(~12 s link loss). Re-run with --force if you really mean it.")
    if args.command == "raw":
        cmd = extract_raw_cmd(args.bytes)
        if cmd is not None and cmd & 0xFF00 == 0x0300:
            raise SafetyRefused(f"OTA group command 0x{cmd:04x} is hard-blocked")


def main(argv=None):
    args = build_parser().parse_args(argv)
    try:
        early_safety_check(args)
    except SafetyRefused as e:
        print(f"REFUSED: {e}", file=sys.stderr)
        return 2
    client = OpoClient(port=args.port, baud=args.baud, timeout=args.timeout, debug=args.debug)
    try:
        # open + handshake: retry once after 2 s per the brief
        last_err = None
        for attempt in (1, 2):
            try:
                client.open()
                client.init()
                last_err = None
                break
            except OpoError as e:
                if isinstance(e, SafetyRefused):
                    raise
                last_err = e
                client.close()
                if attempt == 1:
                    print(f"attempt 1 failed: {e}", file=sys.stderr)
                    print("retrying in 2 s ...", file=sys.stderr)
                    time.sleep(2)
        if last_err is not None:
            raise last_err
        handler = {
            "info": cmd_info, "battery": cmd_battery, "anc": cmd_anc, "eq": cmd_eq,
            "wear": cmd_wear, "firmware": cmd_firmware, "switches": cmd_switches,
            "spatial": cmd_spatial, "monitor": cmd_monitor, "raw": cmd_raw,
        }[args.command]
        handler(client, args)
    except SafetyRefused as e:
        print(f"REFUSED: {e}", file=sys.stderr)
        return 2
    except OpoError as e:
        print(f"error: {e}", file=sys.stderr)
        return 1
    except serial.SerialException as e:
        print(f"serial error: {e}", file=sys.stderr)
        return 1
    finally:
        client.close()
    return 0


if __name__ == "__main__":
    sys.exit(main())