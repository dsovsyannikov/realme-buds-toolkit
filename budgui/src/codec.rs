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