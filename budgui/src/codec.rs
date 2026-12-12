//! OPOv1 wire codec: LEB128 lengths, frame builder, incremental framer, reply
//! parsers. Faithful port of the codec + parsers sections of `opo_client.py`.
//!
//! Wire format (whole frames only; the GUI never sends slices):
//! `AA <TotalLen LEB128 1-3B> <Slice=00> <00> <Cmd u16 LE> <Seq u8> <PayLen u16 LE> <payload>`
//! TotalLen counts everything after itself; whole frame: TotalLen = 7 + PayLen.
//! No checksum anywhere. Replies: `cmd | 0x8000`, echo Seq. Bud pushes: Seq `FF`.

/// Max total frame length (from heymelody-windows Packets.cs).
pub const MAX_FRAME: usize = 12_388;

/// Lowercase-with-space hex, like Python's `bytes.hex(' ')`.
pub fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 3);
    for (i, b) in bytes.iter().enumerate() {
        if i > 0 {
            s.push(' ');
        }
        s.push_str(&format!("{b:02x}"));
    }
    s
}

/// Uppercase-with-space hex (for the Info tab / bitmap dumps).
pub fn hex_up(bytes: &[u8]) -> String {
    hex(bytes).to_uppercase()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LebErr {
    /// Need more bytes to finish the length.
    Incomplete,
    /// Continuation bit set on the 3rd byte — invalid per spec.
    TooLong,
    /// Decoded value exceeds MAX_FRAME.
    TooBig,
}

/// LEB128 encode: 7 bits per byte, low first, bit7 = "more bytes follow".
pub fn leb128_encode(mut n: usize) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let mut b = (n & 0x7F) as u8;
        n >>= 7;
        if n != 0 {
            b |= 0x80;
            out.push(b);
        } else {
            out.push(b);
            return out;
        }
    }
}

/// LEB128 decode from the front of `buf` (max 3 bytes).
/// Ok(value, n_bytes) | Err(Incomplete) when more bytes are needed.
pub fn leb128_decode(buf: &[u8]) -> Result<(usize, usize), LebErr> {
    let mut val: usize = 0;
    let n = buf.len().min(3);
    for i in 0..n {
        let b = buf[i];
        val |= ((b & 0x7F) as usize) << (7 * i);
        if b & 0x80 == 0 {
            if val > MAX_FRAME {
                return Err(LebErr::TooBig);
            }
            return Ok((val, i + 1));
        }
    }
    if buf.len() >= 3 {
        return Err(LebErr::TooLong);
    }
    Err(LebErr::Incomplete)
}

/// Build a whole (unsliced) frame. `slice=0`, zero byte, cmd/seq/paylen LE.
pub fn build_frame(cmd: u16, seq: u8, payload: &[u8]) -> Vec<u8> {
    let body_len = 2 + 5 + payload.len(); // [slice, zero] + cmd/seq/paylen + payload
    let mut out = Vec::with_capacity(1 + 3 + body_len);
    out.push(0xAA);
    out.extend(leb128_encode(body_len));
    out.push(0); // slice: whole message
    out.push(0); // zero byte after slice
    out.extend_from_slice(&cmd.to_le_bytes());
    out.push(seq);
    out.extend_from_slice(&(payload.len() as u16).to_le_bytes());
    out.extend_from_slice(payload);
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Packet {
    pub cmd: u16,
    pub seq: u8,
    pub payload: Vec<u8>,
}

/// Incremental OPOv1 stream decoder (slicing tolerated, whole frames fast path).
/// Port of `Framer` from opo_client.py.
pub struct Framer {
    buf: Vec<u8>,
    msg: Vec<u8>,
    slicing: bool,
}

impl Default for Framer {
    fn default() -> Self {
        Self::new()
    }
}

impl Framer {
    pub fn new() -> Self {
        Framer {
            buf: Vec::new(),
            msg: Vec::new(),
            slicing: false,
        }
    }

    /// Feed raw bytes; return all complete packets found so far.
    pub fn feed(&mut self, data: &[u8]) -> Vec<Packet> {
        let mut out = Vec::new();
        self.buf.extend_from_slice(data);
        loop {
            if self.buf.is_empty() {
                return out;
            }
            if self.buf[0] != 0xAA {
                // resync: drop everything before the next 0xAA (or all if none)
                match self.buf[1..].iter().position(|&b| b == 0xAA) {
                    Some(rel) => {
                        self.buf.drain(..rel + 1);
                        continue;
                    }
                    None => {
                        self.buf.clear();
                        return out;
                    }
                }
            }
            let (length, lbytes) = match leb128_decode(&self.buf[1..]) {
                Ok(v) => v,
                Err(_) => {
                    // bad length: resync after the AA
                    self.buf.remove(0);
                    continue;
                }
            };
            let total = 1 + lbytes + length;
            if self.buf.len() < total {
                return out; // incomplete frame
            }
            let frame: Vec<u8> = self.buf[1 + lbytes..total].to_vec();
            self.buf.drain(..total);
            out.extend(self.frame(&frame));
        }
    }

    fn frame(&mut self, frame: &[u8]) -> Vec<Packet> {
        if frame.len() < 2 {
            return Vec::new();
        }
        let slice = frame[0];
        let inner: &[u8] = if frame[1] != 0 {
            // not per spec; treat leniently: no zero byte, no fsn
            &frame[1..]
        } else if slice != 0 {
            if frame.len() >= 3 {
                &frame[3..]
            } else {
                &[]
            }
        } else {
            &frame[2..]
        };
        if slice == 0 {
            return Self::parse_inner(inner).into_iter().collect();
        }
        if slice == 1 {
            self.msg.clear();
            self.msg.extend_from_slice(inner);
            self.slicing = true;
            return Vec::new();
        }
        if slice == 2 || slice == 3 {
            if !self.slicing {
                self.msg.clear();
            }
            self.msg.extend_from_slice(inner);
            if slice == 3 {
                self.slicing = false;
                let p = Self::parse_inner(&self.msg);
                self.msg.clear();
                return p.into_iter().collect();
            }
        }
        Vec::new()
    }

    fn parse_inner(inner: &[u8]) -> Option<Packet> {
        if inner.len() < 5 {
            return None;
        }
        let cmd = u16::from_le_bytes([inner[0], inner[1]]);
        let seq = inner[2];
        let paylen = u16::from_le_bytes([inner[3], inner[4]]) as usize;
        if inner.len() < 5 + paylen {
            return None;
        }
        Some(Packet {
            cmd,
            seq,
            payload: inner[5..5 + paylen].to_vec(),
        })
    }
}

// ---------------------------------------------------------------- parsers

/// 0x8106 payload: `[00, count, (part, raw)...]` -> `(part, level, charging)`.
/// level = raw & 0x7F, charging = raw & 0x80; level 0 = unknown.
pub fn parse_battery(payload: &[u8]) -> Option<Vec<(u8, u8, bool)>> {
    if payload.len() < 2 || payload[0] != 0 {
        return None;
    }
    Some(parse_battery_body(&payload[1..]))
}

/// Battery body without the leading status byte (0x0204 push event 01 form).
pub fn parse_battery_body(body: &[u8]) -> Vec<(u8, u8, bool)> {
    let mut out = Vec::new();
    if body.is_empty() {
        return out;
    }
    let count = body[0];
    let mut off = 1;
    for _ in 0..count {
        if off + 1 >= body.len() {
            break;
        }
        let part = body[off];
        let raw = body[off + 1];
        out.push((part, raw & 0x7F, raw & 0x80 != 0));
        off += 2;
    }
    out
}

/// 0x8109 payload: maybe `[00, count, ...]` or `[count, ...]`; parts must be 1-3.
pub fn parse_wear(payload: &[u8]) -> Option<Vec<(u8, u8)>> {
    if payload.is_empty() {
        return None;
    }
    for &off in &[1usize, 0usize] {
        // status byte present or not
        if off >= payload.len() {
            continue;
        }
        let count = payload[off];
        if count == 0 || off + 1 + 2 * count as usize != payload.len() {
            continue;
        }
        let ok = (0..count as usize).all(|i| (1..=3).contains(&payload[off + 1 + 2 * i]));
        if ok {
            return Some(
                (0..count as usize)
                    .map(|i| (payload[off + 1 + 2 * i], payload[off + 2 + 2 * i]))
                    .collect(),
            );
        }
    }
    None
}

/// 0x050E use-time push: records `[devType, time u32 LE]` (5 bytes each,
/// devType 1=L / 2=R / 3=case, §8 UseTimeInfo). Tolerates an optional
/// leading count or status byte (0x0503 family) and a flat record list.
pub fn parse_use_time(payload: &[u8]) -> Vec<(u8, u32)> {
    fn recs(body: &[u8], count: usize) -> Vec<(u8, u32)> {
        (0..count)
            .map(|i| {
                let b = &body[i * 5..][..5];
                (b[0], u32::from_le_bytes([b[1], b[2], b[3], b[4]]))
            })
            .collect()
    }
    for &off in &[0usize, 1] {
        if off >= payload.len() {
            continue;
        }
        let count = payload[off] as usize;
        if count == 0 || off + 1 + 5 * count != payload.len() {
            continue;
        }
        let out = recs(&payload[off + 1..], count);
        if out.iter().all(|(d, _)| (1..=3).contains(d)) {
            return out;
        }
    }
    if !payload.is_empty() && payload.len() % 5 == 0 {
        let out = recs(payload, payload.len() / 5);
        if out.iter().all(|(d, _)| (1..=3).contains(d)) {
            return out;
        }
    }
    Vec::new()
}

/// 0x041B QuickBuds bass-band payload: `FB 05 <level s8> <band 01 L/02 M/03 H>`.
/// (APK docs show a different [min,max,cur,type?] form; the QuickBuds form
/// wins — exact limits undocumented, TX logged to stderr, device check pending.)
pub fn bass_band_payload(level: i8, band: u8) -> Vec<u8> {
    vec![0xFB, 0x05, level as u8, band]
}

/// `[status, value u8]` reply: 0x0110 high-volume flag, 0x0111 auto-off minutes.
pub fn parse_flag_u8(payload: &[u8]) -> Option<u8> {
    if payload.len() >= 2 && payload[0] == 0 {
        Some(payload[1])
    } else {
        None
    }
}

/// Bass engine status (0x0124/0x012C reply, 0x0508 push). Device-confirmed
/// 0x012C record (live capture 2026-12-12): `[0xFB, 0x05, level i8, band u8]` —
/// e.g. `00 03 fb 05 00 01 fb 05 00 02 fb 05 00 03` (three flat bands).
/// A tolerant fallback keeps the older pair form `[band u8, level i8]` for
/// records without the fb 05 prefix. A missing status byte is tolerated
/// (push form). Returns (band, level) pairs.
pub fn parse_bass_status(payload: &[u8]) -> Option<Vec<(u8, i8)>> {
    if payload.is_empty() {
        return None;
    }
    let body = if payload[0] == 0 { &payload[1..] } else { payload };
    if body.is_empty() {
        return None;
    }
    let count = body[0] as usize;
    if count < 1 || count > 8 {
        return None;
    }
    let mut out = Vec::with_capacity(count);
    let mut i = 1;
    while i < body.len() && out.len() < count {
        if body[i] == 0xFB && i + 3 < body.len() && body[i + 1] == 0x05 {
            // confirmed form: [fb 05, level i8, band u8]
            let level = body[i + 2] as i8;
            let band = body[i + 3];
            if !(1..=3).contains(&band) {
                return None;
            }
            out.push((band, level));
            i += 4;
        } else if i + 1 < body.len() {
            // tolerant fallback: pair form [band u8, level i8]
            let band = body[i];
            let level = body[i + 1] as i8;
            if !(1..=3).contains(&band) {
                return None;
            }
            out.push((band, level));
            i += 2;
        } else {
            return None;
        }
    }
    if out.len() == count {
        Some(out)
    } else {
        None
    }
}

/// 0x8108 gesture table: `[status, count, count×(devType, button, action, function)]`.
/// Exact-length check rejects truncated tables; returns (dev, btn, act, fn) records.
pub fn parse_gestures(payload: &[u8]) -> Option<Vec<(u8, u8, u8, u8)>> {
    if payload.len() < 2 || payload[0] != 0 {
        return None;
    }
    let count = payload[1] as usize;
    if 2 + 4 * count != payload.len() {
        return None;
    }
    Some(
        (0..count)
            .map(|i| {
                (
                    payload[2 + 4 * i],
                    payload[3 + 4 * i],
                    payload[4 + 4 * i],
                    payload[5 + 4 * i],
                )
            })
            .collect(),
    )
}

/// 0x0401 setKeyFunction payload: `[count, count×(devType, button, action, function)]`
/// — the whole table. Inverse of `parse_gestures` without the status byte.
pub fn gestures_write_payload(table: &[(u8, u8, u8, u8)]) -> Vec<u8> {
    let mut p = vec![table.len() as u8];
    for &(dev, btn, act, f) in table {
        p.extend_from_slice(&[dev, btn, act, f]);
    }
    p
}

/// 0x8122 custom-EQ record (APK `CommandUtil.b()`): `[isSelect u8, min i8, max i8,
/// eqId u8, nameLen u8, name, freqNum u8, freqNum×(freq u16 LE, gain i8)]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomEq {
    pub is_select: bool,
    pub min: i8,
    pub max: i8,
    pub eq_id: u8,
    pub name: String,
    pub bands: Vec<(u16, i8)>, // (freq Hz, gain dB)
}

/// Parses one 0x8122 EqInfo record at position `i`; returns the record and the
/// index after it, or `None` when the record does not fit the payload.
fn parse_eq_info_at(payload: &[u8], i: usize) -> Option<(CustomEq, usize)> {
    // Fixed part is isSelect..freqNum = 6 bytes (name may be empty).
    if i + 6 > payload.len() {
        return None;
    }
    let name_len = payload[i + 4] as usize;
    if i + 6 + name_len > payload.len() {
        return None;
    }
    let name = String::from_utf8_lossy(&payload[i + 5..i + 5 + name_len]).into_owned();
    let freq_num = payload[i + 5 + name_len] as usize;
    let mut j = i + 6 + name_len;
    if j + 3 * freq_num > payload.len() {
        return None;
    }
    let mut bands = Vec::with_capacity(freq_num);
    for _ in 0..freq_num {
        bands.push((
            u16::from_le_bytes([payload[j], payload[j + 1]]),
            payload[j + 2] as i8,
        ));
        j += 3;
    }
    Some((
        CustomEq {
            is_select: payload[i] != 0,
            min: payload[i + 1] as i8,
            max: payload[i + 2] as i8,
            eq_id: payload[i + 3],
            name,
            bands,
        },
        j,
    ))
}

/// 0x8122 reply: `[status, count, count×EqInfo]` — device-confirmed layout
/// (live capture 2026-12-12: `00 01 01 fa 06 04 08 <name> 06 <bands>`). Records
/// that do not fit stop the loop (the parsed prefix is still returned).
/// `[status, count=0]` → `Some(vec![])` (empty list).
pub fn parse_custom_eq_list(payload: &[u8]) -> Option<Vec<CustomEq>> {
    if payload.len() < 2 || payload[0] != 0 {
        return None;
    }
    let count = payload[1] as usize;
    let mut out = Vec::new();
    let mut i = 2;
    for _ in 0..count {
        match parse_eq_info_at(payload, i) {
            Some((rec, next)) => {
                out.push(rec);
                i = next;
            }
            None => break,
        }
    }
    Some(out)
}

/// 0x0506 custom-EQ push: `[count, EqInfo×]` — push form without the status
/// byte (live capture 2026-12-12: `01 01 fa 06 04 08 <name+bands>` = count 1
/// plus one record). `None` when nothing parses.
pub fn parse_custom_eq_push(payload: &[u8]) -> Option<Vec<CustomEq>> {
    if payload.is_empty() {
        return None;
    }
    let count = payload[0] as usize;
    let mut out = Vec::new();
    let mut i = 1;
    for _ in 0..count {
        match parse_eq_info_at(payload, i) {
            Some((rec, next)) => {
                out.push(rec);
                i = next;
            }
            None => break,
        }
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

/// 0x0418 setEqInfo payload: `[act, min, max, eqId, nameLen, name, freqNum,
/// freqNum×(freq u16 LE, gain i8)]`. act: 01=add / 02=save / 03=delete (QuickBuds
/// form; the APK doc questions `05=delete?` — unverified). Delete is sent with an
/// empty name/bands — same shape, the device ignores the rest.
pub fn custom_eq_write_payload(
    act: u8,
    min: i8,
    max: i8,
    eq_id: u8,
    name: &str,
    bands: &[(u16, i8)],
) -> Vec<u8> {
    let mut p = vec![act, min as u8, max as u8, eq_id, name.len() as u8];
    p.extend_from_slice(name.as_bytes());
    p.push(bands.len() as u8);
    for &(freq, gain) in bands {
        p.extend_from_slice(&freq.to_le_bytes());
        p.push(gain as u8);
    }
    p
}

/// Default custom-EQ bands for Air8 Pro (BudsLink reference): 62/250/1k/4k/8k/16k Hz.
pub const CUSTOM_EQ_FREQS: [u16; 6] = [62, 250, 1000, 4000, 8000, 16000];
/// The 0x0418 min/max bytes are undocumented — the ±6 dB band range is sent instead
/// (logged to stderr by the task).
pub const CUSTOM_EQ_MIN_GAIN: i8 = -6;
pub const CUSTOM_EQ_MAX_GAIN: i8 = 6;

/// 0x8105 payload: `[00, count]` + CSV `'type,versionType,version'` triples.
/// Returns the triples plus the raw CSV string.
pub fn parse_firmware(payload: &[u8]) -> Option<(Vec<(u8, u8, String)>, String)> {
    if payload.len() < 2 || payload[0] != 0 {
        return None;
    }
    let csv = std::str::from_utf8(&payload[2..]).ok()?;
    let fields: Vec<&str> = csv.split(',').filter(|f| !f.is_empty()).collect();
    let mut triples = Vec::new();
    let mut i = 0;
    while i + 2 < fields.len() {
        if let (Ok(t), Ok(vt)) = (fields[i].parse::<u16>(), fields[i + 1].parse::<u16>()) {
            triples.push((t as u8, vt as u8, fields[i + 2].to_string()));
        }
        i += 3;
    }
    Some((triples, csv.to_string()))
}

/// 0x810C `01 01` reply payload: `[00, 01, 01, mask LE 1-4B]` -> int or None.
pub fn parse_anc_mask(payload: &[u8]) -> Option<u32> {
    if payload.len() < 4 || payload[0] != 0 || payload[1] != 1 || payload[2] != 1 {
        return None;
    }
    let mut val: u32 = 0;
    for (i, &b) in payload[3..].iter().enumerate().take(4) {
        val |= (b as u32) << (8 * i);
    }
    Some(val)
}

/// ANC mask -> minimal LE byte form for `0x0404 01 01 <mask>`.
pub fn anc_mask_bytes(value: u32) -> Vec<u8> {
    let bit_length = 32 - value.leading_zeros();
    let n = (((bit_length as usize) + 7) / 8).max(1);
    value.to_le_bytes()[..n].to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(cmd: u16, seq: u8, payload: &[u8]) -> Packet {
        Packet {
            cmd,
            seq,
            payload: payload.to_vec(),
        }
    }

    // ---- LEB128 ----

    #[test]
    fn leb128_roundtrip() {
        for n in [0usize, 1, 7, 127, 128, 131, 255, 12388] {
            let enc = leb128_encode(n);
            let (val, nb) = leb128_decode(&enc).unwrap();
            assert_eq!(val, n, "roundtrip {n}");
            assert_eq!(nb, enc.len());
        }
    }

    #[test]
    fn leb128_known_encodings() {
        assert_eq!(leb128_encode(0), vec![0x00]);
        assert_eq!(leb128_encode(127), vec![0x7F]);
        assert_eq!(leb128_encode(128), vec![0x80, 0x01]);
        // frames >= 128 bytes need 2-byte length: AA 83 01 = 131
        assert_eq!(leb128_encode(131), vec![0x83, 0x01]);
        assert_eq!(leb128_encode(12388), vec![0xE4, 0x60]);
    }

    #[test]
    fn leb128_incomplete_and_errors() {
        // continuation bit set, but no more bytes yet
        assert_eq!(leb128_decode(&[0x83]), Err(LebErr::Incomplete));
        assert_eq!(leb128_decode(&[0x83, 0x80]), Err(LebErr::Incomplete));
        // 3 bytes all with continuation -> invalid
        assert_eq!(leb128_decode(&[0x83, 0x80, 0x80]), Err(LebErr::TooLong));
        // value > MAX_FRAME
        assert_eq!(leb128_decode(&[0xFF, 0xFF, 0x01]), Err(LebErr::TooBig));
    }

    // ---- build_frame against documented captures ----

    #[test]
    fn build_frame_handshake_capture() {
        // handshake: AA 07 00 00 00 01 01 00 00
        assert_eq!(build_frame(0x0100, 0x01, &[]), vec![0xAA, 0x07, 0, 0, 0x00, 0x01, 0x01, 0, 0]);
    }

    #[test]
    fn build_frame_battery_query_capture() {
        // battery query: AA 07 00 00 06 01 F0 00 00
        assert_eq!(build_frame(0x0106, 0xF0, &[]), vec![0xAA, 0x07, 0, 0, 0x06, 0x01, 0xF0, 0, 0]);
    }

    #[test]
    fn build_frame_anc_set_capture() {
        // set ANC off (per-bud form): AA 0A 00 00 04 04 06 03 00 01 01 01
        assert_eq!(
            build_frame(0x0404, 0x06, &[0x01, 0x01, 0x01]),
            vec![0xAA, 0x0A, 0, 0, 0x04, 0x04, 0x06, 0x03, 0, 0x01, 0x01, 0x01]
        );
    }

    #[test]
    fn build_frame_multibyte_length() {
        // 200-byte payload -> TotalLen = 207 -> LEB128 [0xCF, 0x01]
        let payload = vec![0x42; 200];
        let f = build_frame(0x0106, 0x01, &payload);
        assert_eq!(f[0], 0xAA);
        assert_eq!(&f[1..3], &[0xCF, 0x01]);
        assert_eq!(f.len(), 3 + 207);
        // and it round-trips through the framer
        let pkts = Framer::new().feed(&f);
        assert_eq!(pkts.len(), 1);
        assert_eq!(pkts[0].cmd, 0x0106);
        assert_eq!(pkts[0].payload, payload);
    }

    // ---- Framer against documented captures ----

    #[test]
    fn framer_handshake_capture() {
        let cap = vec![0xAA, 0x07, 0x00, 0x00, 0x00, 0x01, 0x01, 0x00, 0x00];
        let pkts = Framer::new().feed(&cap);
        assert_eq!(pkts, vec![p(0x0100, 0x01, &[])]);
    }

    #[test]
    fn framer_battery_query_and_reply_captures() {
        let query = vec![0xAA, 0x07, 0x00, 0x00, 0x06, 0x01, 0xF0, 0x00, 0x00];
        let pkts = Framer::new().feed(&query);
        assert_eq!(pkts, vec![p(0x0106, 0xF0, &[])]);

        // AA 0F 00 00 06 81 F0 08 00 00 03 01 C6 02 C6 03 46
        // -> reply 0x8106 seq F0, payload [00 03 01 C6 02 C6 03 46]
        let reply = vec![
            0xAA, 0x0F, 0x00, 0x00, 0x06, 0x81, 0xF0, 0x08, 0x00, 0x00, 0x03, 0x01, 0xC6, 0x02,
            0xC6, 0x03, 0x46,
        ];
        let pkts = Framer::new().feed(&reply);
        assert_eq!(pkts, vec![p(0x8106, 0xF0, &[0x00, 0x03, 0x01, 0xC6, 0x02, 0xC6, 0x03, 0x46])]);
    }

    #[test]
    fn framer_anc_push_capture() {
        // AA 0C 00 00 04 02 FF 05 00 03 01 01 08 00
        // -> push 0x0204 seq FF, payload [03 01 01 08 00] (ANC mode -> 0x08 deep)
        let cap = vec![
            0xAA, 0x0C, 0x00, 0x00, 0x04, 0x02, 0xFF, 0x05, 0x00, 0x03, 0x01, 0x01, 0x08, 0x00,
        ];
        let pkts = Framer::new().feed(&cap);
        assert_eq!(pkts, vec![p(0x0204, 0xFF, &[0x03, 0x01, 0x01, 0x08, 0x00])]);
    }

    #[test]
    fn framer_split_across_feeds() {
        let cap = build_frame(0x0106, 0x05, &[0x00, 0x01, 0x02, 0x64]);
        let mut fr = Framer::new();
        let mid = cap.len() / 2;
        assert!(fr.feed(&cap[..mid]).is_empty(), "incomplete frame must yield nothing");
        let pkts = fr.feed(&cap[mid..]);
        assert_eq!(pkts, vec![p(0x0106, 0x05, &[0x00, 0x01, 0x02, 0x64])]);
    }

    #[test]
    fn framer_resyncs_on_garbage() {
        let mut fr = Framer::new();
        let mut data = vec![0x00, 0x11, 0x22]; // garbage without AA
        data.extend(build_frame(0x0100, 0x01, &[]));
        let pkts = fr.feed(&data);
        assert_eq!(pkts, vec![p(0x0100, 0x01, &[])]);
        // trailing partial AA is kept for the next feed
        let pkts2 = fr.feed(&[0xAA]);
        assert!(pkts2.is_empty());
        let mut tail = vec![0xAA];
        tail.extend_from_slice(&build_frame(0x0106, 0x02, &[])[1..]); // rest of the frame
        let pkts3 = fr.feed(&tail);
        assert_eq!(pkts3, vec![p(0x0106, 0x02, &[])]);
    }

    #[test]
    fn framer_sliced_message() {
        // whole inner message: cmd 0x0106 seq 01 paylen 0 -> [06 01 01 00 00]
        // split across slice frames 01/02/03: [06 01] [01] [00 00]
        let mut fr = Framer::new();
        let mk = |slice: u8, fsn: u8, inner: &[u8]| -> Vec<u8> {
            let body_len = 3 + inner.len(); // [slice, 0, fsn] + inner
            let mut f = vec![0xAA];
            f.extend(leb128_encode(body_len));
            f.push(slice);
            f.push(0);
            f.push(fsn);
            f.extend_from_slice(inner);
            f
        };
        assert!(fr.feed(&mk(1, 0, &[0x06, 0x01])).is_empty());
        assert!(fr.feed(&mk(2, 1, &[0x01])).is_empty());
        let pkts = fr.feed(&mk(3, 2, &[0x00, 0x00]));
        assert_eq!(pkts, vec![p(0x0106, 0x01, &[])]);
    }

    #[test]
    fn framer_bad_length_resyncs() {
        // AA followed by 3 continuation bytes -> TooLong -> drop the AA, resync
        let mut fr = Framer::new();
        let mut data = vec![0xAA, 0x83, 0x80, 0x80];
        data.extend(build_frame(0x0100, 0x02, &[]));
        let pkts = fr.feed(&data);
        assert_eq!(pkts, vec![p(0x0100, 0x02, &[])]);
    }

    // ---- parsers ----

    #[test]
    fn parse_battery_capture() {
        // payload [00 03 01 C6 02 C6 03 46]: L 70% charging, R 70% charging, case 70%
        let payload = vec![0x00, 0x03, 0x01, 0xC6, 0x02, 0xC6, 0x03, 0x46];
        assert_eq!(
            parse_battery(&payload),
            Some(vec![(1, 70, true), (2, 70, true), (3, 70, false)])
        );
        // level 0 = unknown
        assert_eq!(parse_battery(&[0x00, 0x01, 0x01, 0x00]), Some(vec![(1, 0, false)]));
        assert_eq!(parse_battery(&[0x01]), None);
        assert_eq!(parse_battery(&[]), None);
    }

    #[test]
    fn parse_battery_body_push_form() {
        // 0x0204 push event 01 body (no status byte): [count, (part, raw)...]
        assert_eq!(
            parse_battery_body(&[0x02, 0x01, 0x80, 0x02, 0x2A]),
            vec![(1, 0, true), (2, 42, false)]
        );
    }

    #[test]
    fn parse_wear_forms() {
        // with status byte: [00, count, (part, state)...]
        assert_eq!(
            parse_wear(&[0x00, 0x02, 0x01, 0x03, 0x02, 0x03]),
            Some(vec![(1, 3), (2, 3)])
        );
        // without status byte (push form): [count, (part, state)...]
        assert_eq!(parse_wear(&[0x02, 0x01, 0x00, 0x02, 0x01]), Some(vec![(1, 0), (2, 1)]));
        // invalid: parts must be 1-3
        assert_eq!(parse_wear(&[0x01, 0x07, 0x03]), None);
        assert_eq!(parse_wear(&[]), None);
    }

    #[test]
    fn parse_use_time_forms() {
        // push form: [count, (dev, time u32 LE)...]
        let mut p = vec![0x02u8];
        p.push(0x01);
        p.extend_from_slice(&4980u32.to_le_bytes());
        p.push(0x02);
        p.extend_from_slice(&4860u32.to_le_bytes());
        assert_eq!(parse_use_time(&p), vec![(1, 4980), (2, 4860)]);
        // with leading status byte: [00, count, ...]
        let mut q = vec![0x00u8, 0x01];
        q.push(0x03);
        q.extend_from_slice(&750u32.to_le_bytes());
        assert_eq!(parse_use_time(&q), vec![(3, 750)]);
        // flat records (no count byte)
        let mut f = Vec::new();
        f.push(0x01);
        f.extend_from_slice(&60u32.to_le_bytes());
        f.push(0x02);
        f.extend_from_slice(&120u32.to_le_bytes());
        assert_eq!(parse_use_time(&f), vec![(1, 60), (2, 120)]);
        // 0x8128 query reply (live capture 2026-12-12): [status, count, records],
        // time в МИНУТАХ: 3852 (L), 3557 (R), 0 (case).
        let qr = [
            0x00, 0x03,
            0x01, 0x0C, 0x0F, 0x00, 0x00,
            0x02, 0xE5, 0x0D, 0x00, 0x00,
            0x03, 0x00, 0x00, 0x00, 0x00,
        ];
        assert_eq!(parse_use_time(&qr), vec![(1, 3852), (2, 3557), (3, 0)]);
        // garbage: bad devType / short / empty
        assert!(parse_use_time(&[0x01, 0x07, 0, 0, 0, 0]).is_empty());
        assert!(parse_use_time(&[0x01, 0x02]).is_empty());
        assert!(parse_use_time(&[]).is_empty());
    }

    #[test]
    fn bass_band_payload_quickbuds() {
        // FB 05 <level s8> <band>: band 1=L, 2=M, 3=H; level is signed
        assert_eq!(bass_band_payload(-3, 1), vec![0xFB, 0x05, 0xFD, 0x01]);
        assert_eq!(bass_band_payload(5, 3), vec![0xFB, 0x05, 0x05, 0x03]);
        assert_eq!(bass_band_payload(0, 2), vec![0xFB, 0x05, 0x00, 0x02]);
        assert_eq!(bass_band_payload(-6, 3), vec![0xFB, 0x05, 0xFA, 0x03]);
    }

    #[test]
    fn parse_flag_u8_forms() {
        assert_eq!(parse_flag_u8(&[0x00, 0x1E]), Some(30));
        assert_eq!(parse_flag_u8(&[0x00, 0x00]), Some(0));
        assert_eq!(parse_flag_u8(&[0x01, 0x1E]), None); // status != 0
        assert_eq!(parse_flag_u8(&[0x00]), None); // short
        assert_eq!(parse_flag_u8(&[]), None);
    }

    #[test]
    fn parse_bass_status_forms() {
        // [status, count, (band, level s8)...]
        assert_eq!(
            parse_bass_status(&[0x00, 0x03, 0x01, 0x02, 0x02, 0xFD, 0x03, 0xF9]),
            Some(vec![(1, 2), (2, -3), (3, -7)])
        );
        // single band
        assert_eq!(parse_bass_status(&[0x00, 0x01, 0x02, 0xFB]), Some(vec![(2, -5)]));
        // without status byte (push form)
        assert_eq!(
            parse_bass_status(&[0x02, 0x01, 0x05, 0x02, 0xFB]),
            Some(vec![(1, 5), (2, -5)])
        );
        // device-confirmed 0x012C capture (live, 2026-12-12): [status, count,
        // (fb 05, level s8, band u8)×] — three flat bands
        assert_eq!(
            parse_bass_status(&[
                0x00, 0x03, 0xFB, 0x05, 0x00, 0x01, 0xFB, 0x05, 0x00, 0x02, 0xFB, 0x05, 0x00, 0x03
            ]),
            Some(vec![(1, 0), (2, 0), (3, 0)])
        );
        // confirmed form with non-zero levels
        assert_eq!(
            parse_bass_status(&[0x00, 0x02, 0xFB, 0x05, 0xFD, 0x01, 0xFB, 0x05, 0x03, 0x02]),
            Some(vec![(1, -3), (2, 3)])
        );
        // garbage: bad band / count mismatch / too short / empty
        assert_eq!(parse_bass_status(&[0x00, 0x01, 0x07, 0x02]), None);
        assert_eq!(parse_bass_status(&[0x00, 0x02, 0x01, 0x02]), None);
        assert_eq!(parse_bass_status(&[0x00]), None);
        assert_eq!(parse_bass_status(&[]), None);
    }

    #[test]
    fn gestures_table_byte_exact() {
        // 0x8108 reply: [status, count, count×4] — exact length required.
        let p = [0x00, 0x02, 0x01, 0x01, 0x02, 0x01, 0x02, 0x06, 0x04, 0x11];
        assert_eq!(
            parse_gestures(&p),
            Some(vec![(1, 1, 2, 1), (2, 6, 4, 0x11)])
        );
        assert_eq!(parse_gestures(&[0x00]), None); // too short
        assert_eq!(parse_gestures(&[0x01, 0x00]), None); // non-zero status
        assert_eq!(parse_gestures(&[0x00, 0x02, 0x01, 0x01, 0x02, 0x01]), None); // truncated
        assert_eq!(parse_gestures(&[0x00, 0x00]), Some(vec![])); // empty table
        // 0x0401 write payload: [count, records...] — inverse of the parse.
        let table = vec![(1u8, 1u8, 2u8, 1u8), (2, 6, 4, 0x11)];
        assert_eq!(
            gestures_write_payload(&table),
            vec![0x02, 0x01, 0x01, 0x02, 0x01, 0x02, 0x06, 0x04, 0x11]
        );
        assert_eq!(gestures_write_payload(&[]), vec![0x00]);
        // Round trip: parse(status ++ write(table)) == table.
        let mut wire = vec![0x00];
        wire.extend_from_slice(&gestures_write_payload(&table));
        assert_eq!(parse_gestures(&wire), Some(table));
    }

    #[test]
    fn custom_eq_byte_exact() {
        // 0x0418 add: [01, min=-6(0xFA), max=6, eqId 4, nameLen 2, "EQ",
        // freqNum 2, (62 LE, 0), (16000 LE, -3=0xFD)]
        let bands = [(62u16, 0i8), (16000, -3)];
        assert_eq!(
            custom_eq_write_payload(0x01, -6, 6, 4, "EQ", &bands),
            vec![
                0x01, 0xFA, 0x06, 0x04, 0x02, b'E', b'Q',
                0x02, 0x3E, 0x00, 0x00, 0x80, 0x3E, 0xFD,
            ]
        );
        // Delete shape: act 03, empty name/bands.
        assert_eq!(
            custom_eq_write_payload(0x03, -6, 6, 4, "", &[]),
            vec![0x03, 0xFA, 0x06, 0x04, 0x00, 0x00]
        );
        // 0x8122 list: [status, count, rec1, rec2] (second record: empty bands).
        let list = [
            0x00,
            0x02,
            0x01, 0xFA, 0x06, 0x04, 0x02, b'E', b'Q', 0x02, 0x3E, 0x00, 0x00, 0x80, 0x3E, 0xFD,
            0x00, 0xFA, 0x06, 0x05, 0x04, b'a', b'b', b'c', b'd', 0x00,
        ];
        assert_eq!(
            parse_custom_eq_list(&list),
            Some(vec![
                CustomEq {
                    is_select: true,
                    min: -6,
                    max: 6,
                    eq_id: 4,
                    name: "EQ".into(),
                    bands: vec![(62, 0), (16000, -3)],
                },
                CustomEq {
                    is_select: false,
                    min: -6,
                    max: 6,
                    eq_id: 5,
                    name: "abcd".into(),
                    bands: vec![],
                },
            ])
        );
        assert_eq!(parse_custom_eq_list(&[0x00]), None); // no count byte
        assert_eq!(parse_custom_eq_list(&[]), None); // no status byte
        assert_eq!(parse_custom_eq_list(&[0x01]), None); // non-zero status
        // Truncated record → parsed prefix, no panic.
        assert_eq!(parse_custom_eq_list(&[0x00, 0x01, 0xFA, 0x06, 0x04]), Some(vec![]));
        // Device-confirmed 0x0122 capture (live, 2026-12-12): [status, count,
        // record: isSelect, min=fa(-6), max=06, eqId 4, nameLen 8, «Тест» UTF-8,
        // freqNum 6, 6×(freq u16 LE, gain i8)] — all gains 0.
        let real = [
            0x00, 0x01,
            0x01, 0xFA, 0x06, 0x04, 0x08,
            0xD0, 0xA2, 0xD0, 0xB5, 0xD1, 0x81, 0xD1, 0x82,
            0x06,
            0x3E, 0x00, 0x00, 0xFA, 0x00, 0x00, 0xE8, 0x03, 0x00,
            0xA0, 0x0F, 0x00, 0x40, 0x1F, 0x00, 0x80, 0x3E, 0x00,
        ];
        let test_eq = CustomEq {
            is_select: true,
            min: -6,
            max: 6,
            eq_id: 4,
            name: "Тест".into(),
            bands: vec![(62, 0), (250, 0), (1000, 0), (4000, 0), (8000, 0), (16000, 0)],
        };
        assert_eq!(parse_custom_eq_list(&real), Some(vec![test_eq.clone()]));
        // 0x0506 push: same record without the status byte (leading 01 = count).
        let push: Vec<u8> = real[1..].to_vec();
        assert_eq!(parse_custom_eq_push(&push), Some(vec![test_eq]));
        assert_eq!(parse_custom_eq_push(&[]), None);
        assert_eq!(parse_custom_eq_list(&[0x00, 0x00]), Some(vec![])); // empty list
    }

    #[test]
    fn parse_firmware_csv() {
        let payload = b"\x00\x031,2,1.1.0.64,2,2,1.1.0.64,3,3,0.3.2".to_vec();
        let (triples, raw) = parse_firmware(&payload).unwrap();
        assert_eq!(raw, "1,2,1.1.0.64,2,2,1.1.0.64,3,3,0.3.2");
        assert_eq!(
            triples,
            vec![
                (1u8, 2u8, "1.1.0.64".to_string()),
                (2, 2, "1.1.0.64".to_string()),
                (3, 3, "0.3.2".to_string()),
            ]
        );
        assert!(parse_firmware(&[0x01]).is_none());
        assert!(parse_firmware(&[]).is_none());
    }

    #[test]
    fn fmt_firmware_picks_vt2() {
        let triples = vec![
            (1u8, 3u8, "1.0.0.1".to_string()),
            (1, 2, "1.1.0.64".to_string()),
            (2, 2, "1.1.0.64".to_string()),
            (3, 3, "0.3.2".to_string()),
        ];
        // order L, R, Кейс; vt==2 wins over vt==3
        assert_eq!(crate::tables::fmt_firmware(&triples), "L 1.1.0.64  R 1.1.0.64  Кейс 0.3.2");
    }

    #[test]
    fn parses_anc_mask() {
        // [00, 01, 01, mask LE]
        assert_eq!(parse_anc_mask(&[0x00, 0x01, 0x01, 0x01]), Some(0x01));
        assert_eq!(parse_anc_mask(&[0x00, 0x01, 0x01, 0x10, 0x00]), Some(0x10));
        assert_eq!(parse_anc_mask(&[0x00, 0x01, 0x02, 0x01]), None); // wrong type byte
        assert_eq!(parse_anc_mask(&[0x00, 0x01]), None); // too short
        assert_eq!(parse_anc_mask(&[0x01, 0x01, 0x01, 0x01]), None); // status != 0
    }

    #[test]
    fn anc_mask_bytes_minimal_le() {
        assert_eq!(anc_mask_bytes(0x01), vec![0x01]);
        assert_eq!(anc_mask_bytes(0x20), vec![0x20]);
        assert_eq!(anc_mask_bytes(0), vec![0x00]);
        assert_eq!(anc_mask_bytes(0x0100), vec![0x00, 0x01]);
    }

    #[test]
    fn switches_reply_parse() {
        // 0x810D [00, count, (id, val)...] — parse like cmd_switches does
        let p = vec![0x00, 0x03, 0x04, 0x01, 0x06, 0x00, 0x1B, 0x01];
        let mut map = std::collections::HashMap::new();
        assert_eq!(p[0], 0);
        let count = p[1] as usize;
        let mut off = 2;
        for _ in 0..count {
            map.insert(p[off], p[off + 1]);
            off += 2;
        }
        assert_eq!(map.get(&0x04), Some(&1));
        assert_eq!(map.get(&0x06), Some(&0));
        assert_eq!(map.get(&0x1B), Some(&1));
    }
}