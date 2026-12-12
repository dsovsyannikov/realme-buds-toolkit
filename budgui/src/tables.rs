//! Human-readable protocol tables (RU). Ported from the tables in opo_client.py.

use crate::codec::hex;

/// realme ANC wire table (write table == report table, QuickBuds §14 [VENDOR],
/// Air7 Pro owner [TESTED]; Air8 Pro models.json ancModes slots agree).
pub const ANC_MODES: [(u8, &str); 6] = [
    (0x01, "Выключено"),
    (0x02, "Прозрачность"),
    (0x04, "Лёгкий"),
    (0x08, "Глубокий"),
    (0x10, "Средний"),
    (0x20, "Умный"),
];

pub fn anc_name(mask: u32) -> String {
    ANC_MODES
        .iter()
        .find(|(m, _)| *m as u32 == mask)
        .map(|(_, n)| n.to_string())
        .unwrap_or_else(|| format!("маска 0x{mask:02X}"))
}

/// Feature switch ids to poll at init (Air8 Pro models.json statusQuery).
pub const STATUS_QUERY_IDS: [u8; 14] = [
    0x05, 0x04, 0x06, 0x09, 0x0B, 0x11, 0x18, 0x1B, // Air8 Pro statusQuery (init order)
    0x07, 0x0C, 0x1A, 0x26, 0x3B, // appended: party, pers-ANC, wind, phone-find, head-gestures
    0x1D, // appended: bass / dynamic sound (band levels via 0x041B sliders)
];

/// Power-saving candidates: these reboot the buds (~12 s link loss).
pub const DANGEROUS_SWITCHES: [u8; 2] = [0x05, 0x17];

pub fn switch_name(id: u8) -> &'static str {
    match id {
        0x04 => "Автопауза",
        0x05 => "Энергосбережение",
        0x06 => "Игровой режим",
        0x07 => "Вечеринка",
        0x08 => "Автоответ на вызов",
        0x09 => "Усиление голоса",
        0x0B => "Профиль слуха",
        0x0C => "Персональный ANC",
        0x0F => "Дзен-режим",
        0x11 => "Двойное подключение",
        0x13 => "Запись звука",
        0x16 => "Напоминалка о потере / детект падения",
        0x17 => "Энергосбережение",
        0x18 => "Hi-Res звук",
        0x1A => "Подавление шума ветра",
        0x1B => "Пространственный звук",
        0x1C => "Умная громкость",
        0x1D => "Бас / Динамический звук",
        0x1E => "Сбор логов",
        0x21 => "Игровой эквалайзер",
        0x26 => "Поиск телефона",
        0x27 => "Игровой звук",
        0x28 => "Главный тумблер игрового режима",
        0x30 => "Адаптивная громкость",
        0x31 => "Адаптивное ухо",
        0x32 => "Распознавание собеседника",
        0x35 => "Удержание громкости",
        0x36 => "Виртуальные басы",
        0x3A => "Быстрое сопряжение",
        0x3B => "Жесты головой",
        _ => "?",
    }
}

/// Dev-facing protocol annotations behind the shortened switch names — shown
/// as hover tooltips on pills instead of cluttering the label (design review #9).
pub fn switch_note(id: u8) -> Option<&'static str> {
    match id {
        0x05 => Some("realme Link показывает его здесь; APK: setPowerSavingMode"),
        0x17 => Some("публ. док; перезагружает наушники ~12 с"),
        0x18 => Some("с ПК без LDAC/LHDC вероятен статус 02"),
        0x1D => Some("уровни полос — команда 0x041B (см. слайдеры)"),
        _ => None,
    }
}

/// One-line human description for the settings list (mobile-app style).
pub fn switch_desc(id: u8) -> &'static str {
    match id {
        0x04 => "Ставит музыку на паузу, когда вынимаете наушник",
        0x05 | 0x17 => "Экономит заряд ценой части функций (наушники перезагрузятся)",
        0x06 => "Меньше задержка звука в играх",
        0x07 => "Объединяет наушники для общей музыки",
        0x09 => "Голос собеседника чётче в звонках",
        0x0B => "Индивидуальная настройка звука под особенности слуха",
        0x0C => "Индивидуальная калибровка шумоподавления",
        0x11 => "Одновременно телефон и ПК",
        0x18 => "Высокобитрейтный кодек (LDAC); на ПК может отклоняться",
        0x1A => "Меньше шума ветра в микрофоне",
        0x1B => "Объёмное звучание",
        0x26 => "Искать телефон кнопкой на наушниках",
        0x3B => "Кивки и повороты головы для управления звонками",
        0x1D => "Басы глубже и мощнее",
        _ => "Настройка наушников",
    }
}

/// Dev-facing tooltip for a switch row: write command + feature id (+ note).
/// Keeps hex codes out of the visible labels.
pub fn switch_tooltip(id: u8) -> String {
    let mut s = format!("Запись: команда 0x0403, id 0x{id:02X}");
    if let Some(note) = switch_note(id) {
        s.push_str(&format!("; {note}"));
    }
    s
}

/// realme built-in EQ presets (0x0406 ids).
pub const EQ_PRESETS: [(u8, &str); 4] = [
    (0, "Природа"),
    (1, "Бас"),
    (2, "Вокал"),
    (3, "Чистый бас"),
];

pub fn eq_name(id: u8) -> String {
    EQ_PRESETS
        .iter()
        .find(|(i, _)| *i == id)
        .map(|(_, n)| n.to_string())
        .unwrap_or_else(|| format!("id {id}"))
}

pub fn model_name(pid: u32) -> Option<&'static str> {
    match pid {
        0x066C12 => Some("realme Buds Air8 Pro"),
        0x066812 => Some("realme Buds Air8"),
        0x064C12 => Some("realme Buds Air7 Pro"),
        0x064812 => Some("realme Buds Air7"),
        0x063012 => Some("realme Buds Air6 Pro"),
        0x061C12 => Some("realme Buds Air5 Pro"),
        0x062012 => Some("realme Buds Air5"),
        0x063C12 => Some("realme Buds T310"),
        0x066452 => Some("realme Buds T500 Pro"),
        0x065414 => Some("OnePlus Buds 4"),
        0x064414 => Some("OnePlus Nord Buds 3 Pro"),
        0x060C14 => Some("OnePlus Buds Pro"),
        _ => None,
    }
}

/// Bitmap bit -> commands enabled (QuickBuds OPPO-PROTOCOL.md §5, 69 bits), RU.
pub fn bitmap_label(bit: usize) -> Option<&'static str> {
    match bit {
        0 => Some("0x0105 прошивка"),
        1 => Some("0x0106 батарея"),
        2 => Some("0x0107 возможность обновления"),
        3 => Some("0x0108/0x0401 жесты"),
        4 => Some("0x0109 ношение"),
        5 => Some("0x0400 поиск наушников"),
        6 => Some("0x0402 free-music"),
        7 => Some("0x0403 тумблеры"),
        8 => Some("0x010C/0x0404 ANC"),
        9 => Some("0x0405 тест посадки"),
        10 => Some("0x0406/0x010F эквалайзер"),
        11 => Some("0x0407 усиление громкости"),
        13 => Some("0x0408 связанные устройства"),
        14 => Some("0x0409"),
        17 => Some("0x0114 кодек"),
        19 => Some("0x040E/0x040D/0x0115/0x0116 golden sound"),
        20 => Some("0x040F камера"),
        21 => Some("0x0410/0x0119 дзен"),
        22 => Some("0x0205 пакетная подписка"),
        23 => Some("0x0F00 отладка"),
        25 => Some("0x0118/0x0411 восстановление"),
        26 => Some("0x011A/0x0412 персональный ANC"),
        27 => Some("0x011C/0x0413 инфо о связанных устройствах"),
        29 => Some("0x0112/0x040B два подключения"),
        30 => Some("0x011E/0x011F/0x0415 данные golden sound"),
        31 => Some("0x040D"),
        33 => Some("0x0121/0x0417 тоны"),
        34 => Some("0x0122/0x0418 свой эквалайзер"),
        35 => Some("0x0419 возможности хоста"),
        36 => Some("0x011D/0x0414 свободный диалог"),
        37 => Some("0x0123/0x041A кодеки"),
        38 => Some("0x0124/0x041B BassWave"),
        39 => Some("0x0125/0x041C/0x0127/0x041D/0x041F аккаунт/экран"),
        40 => Some("0x0421/0x0023/0x0024/0x0022/0x0126/0x0129 здоровье позвоночника"),
        41 => Some("0xEF01"),
        42 => Some("0xEF02"),
        43 => Some("0xEF03/0x041E источник 3D"),
        44 => Some("0x0420 игровой эквалайзер"),
        45 => Some("0x001C"),
        47 => Some("0x0422/0x012A тип пространственного звука"),
        48 => Some("0xEF04"),
        49 => Some("0x0423/0x012B игровой звук"),
        51 => Some("0x0424 LE audio"),
        52 => Some("0xEF06"),
        54 => Some("0x012C полосы realme dynamic"),
        55 => Some("0x0425/0x012E/0x0426 ИИ"),
        56 => Some("0x012F пакетный запрос"),
        57 => Some("0x0427/0x0130 громкость оповещений"),
        58 => Some("0x0131/0x0428 ИИ-перевод"),
        59 => Some("0x0429/0x0132 менеджер устройств"),
        60 => Some("0x0014"),
        61 => Some("0x042D/0x0133 чувствительность касаний"),
        62 => Some("0x042E мульти-диалог"),
        63 => Some("0xEF07"),
        64 => Some("0xEF08/0x0136/0x0433 LE-BR"),
        65 => Some("0xEF09"),
        66 => Some("0x0431/0x0134 жесты головой"),
        67 => Some("0x0432/0x0135/0x0435 голосовой ассистент"),
        68 => Some("0x0117 идентичность наушника"),
        _ => None,
    }
}

pub const ALWAYS_ON: &str = "0x0100-0x0104, 0x0106, 0x010B, 0x010D, 0x0F00, 0x0F03, 0x0F04";

pub fn push_event_name(code: u8) -> &'static str {
    match code {
        0x01 => "батарея",
        0x02 => "надевание",
        0x03 => "ANC",
        0x04 => "тест посадки",
        0x05 => "игровой режим",
        0x06 => "два подключения",
        0x07 => "(без обработчика)",
        0x08 => "статус теста слуха",
        0x09 => "поток усиления слуха",
        0x0A => "дзен-режим",
        0x0B => "результат персонального ANC",
        0x0C => "(без обработчика)",
        0x0D => "инфо о связанных устройствах",
        0x0E => "результат скана уха",
        0x0F => "публичное событие",
        0xF1 => "жест сработал",
        0xF2 => "инфо о подключённых устройствах",
        0xF3 => "неизвестно",
        0xF4 => "диагностический JSON",
        0xF5 => "тип жеста головой",
        0xF6 => "результат движения головой",
        0xF7 => "управление голосовым ассистентом",
        0xF8 => "состояние связи LE/BR",
        0xF9 => "ИИ-перевод",
        _ => "?",
    }
}

pub fn fn_name(f: u8) -> &'static str {
    match f {
        0x00 => "нет",
        0x01 => "плей/пауза",
        0x03 => "голосовой ассистент",
        0x05 => "назад",
        0x06 => "вперёд",
        0x07 => "громкость слайдом",
        0x08 => "цикл ANC",
        0x0A => "смена устройства",
        0x0B => "громкость +",
        0x0C => "громкость -",
        0x0D => "смена устройств",
        0x11 => "игровой режим",
        0x12 => "дзен",
        0x16 => "избранное",
        0x19 => "ИИ-саммари",
        0x1C => "отклонить вызов",
        0x1D => "ответить на вызов",
        _ => "?",
    }
}

pub fn act_name(a: u8) -> &'static str {
    match a {
        1 => "одиночное",
        2 => "двойное",
        3 => "тройное",
        4 => "удержание",
        5 => "слайд",
        6 => "долгое удержание",
        _ => "?",
    }
}

pub fn side_name(side: u8) -> String {
    match side {
        1 => "L".into(),
        2 => "R".into(),
        4 => "оба".into(),
        _ => format!("{side}"),
    }
}

pub fn btn_name(b: u8) -> String {
    match b {
        1 => "осн".into(),
        6 => "звонок".into(),
        _ => format!("{b:02X}"),
    }
}

pub fn part_name(part: u8) -> &'static str {
    match part {
        1 => "L",
        2 => "R",
        3 => "Кейс",
        _ => "?",
    }
}

pub fn wear_state_name(state: u8) -> Option<&'static str> {
    match state & 0b1011 {
        0 => Some("в кейсе (крышка закрыта)"),
        1 => Some("вне уха"),
        3 => Some("в ухе"),
        4 => Some("в кейсе (крышка открыта)"),
        5 => Some("вне уха (крышка открыта)"),
        7 => Some("в ухе (крышка открыта)"),
        _ => None,
    }
}

/// Human-readable firmware line: "L 1.1.0.64  R 1.1.0.64  Кейс 0.3.2".
/// vt == 2 (current) wins over other version types; only L/R/case are shown.
pub fn fmt_firmware(triples: &[(u8, u8, String)]) -> String {
    let mut best: Vec<(u8, String)> = Vec::new();
    for &(t, vt, ref v) in triples {
        match best.iter_mut().find(|(bt, _)| *bt == t) {
            Some(slot) => {
                if vt == 2 {
                    slot.1 = v.clone();
                }
            }
            None => best.push((t, v.clone())),
        }
    }
    let mut out = Vec::new();
    for t in [1u8, 2, 3] {
        if let Some((_, v)) = best.iter().find(|(bt, _)| *bt == t) {
            out.push(format!("{} {}", part_name(t), v));
        }
    }
    out.join("  ")
}

/// Use-time raw value -> "H:MM". Presumed seconds; a value above 10^7 is
/// treated as minutes (sanity: 10^7 s ≈ 116 days, implausible for buds).
pub fn fmt_use_time(v: u32) -> String {
    let secs = if v > 10_000_000 {
        (v as u64) * 60
    } else {
        v as u64
    };
    format!("{}:{:02}", secs / 3600, (secs % 3600) / 60)
}

/// Decode a push event body (0x0204 payload[1..]) into a readable string.
/// Port of decode_push from opo_client.py.
pub fn decode_push(code: u8, body: &[u8]) -> String {
    match code {
        0x01 => {
            // battery: [count, (part, raw)...]
            let mut parts = Vec::new();
            if !body.is_empty() {
                let n = body[0];
                for i in 0..n as usize {
                    if 1 + 2 * i + 1 < body.len() {
                        let part = body[1 + 2 * i];
                        let raw = body[2 + 2 * i];
                        let ch = if raw & 0x80 != 0 { "+" } else { "" };
                        parts.push(format!("{} {}%{}", part_name(part), raw & 0x7F, ch));
                    }
                }
            }
            parts.join(" ")
        }
        0x02 => {
            // wear: [count, (part, state)...] — StatusInfo flags (§8):
            // inBox=(f&1)==0, inEar=(f&2)!=0, caseLid=(f&4)==0 (wear_state_name).
            let mut parts = Vec::new();
            if !body.is_empty() {
                let n = body[0];
                for i in 0..n as usize {
                    if 1 + 2 * i + 1 < body.len() {
                        let part = body[1 + 2 * i];
                        let st = body[2 + 2 * i];
                        let name = wear_state_name(st).unwrap_or("?");
                        parts.push(format!("{} {}", part_name(part), name));
                    }
                }
            }
            parts.join(" · ")
        }
        0x03 => {
            // ANC: [action, type, value...]
            if body.len() >= 4 {
                if body[0] == 1 && body[1] == 1 {
                    let m = u16::from_le_bytes([body[2], body[3]]) as u32;
                    format!("режим → {}", anc_name(m))
                } else if body[0] == 2 {
                    format!("цикл удержания kind={} маска {}", body[1], hex(&body[2..]))
                } else if body[0] == 4 && body[1] == 1 {
                    let m = u16::from_le_bytes([body[2], body[3]]) as u32;
                    format!("уровень → {}", anc_name(m))
                } else {
                    String::new()
                }
            } else {
                String::new()
            }
        }
        0x08 => {
            // hearing protect: [kind(2/4), value] (§6, n() 244-262)
            if body.len() >= 2 {
                format!("Защита слуха: тип {}, значение {}", body[0], body[1])
            } else {
                String::new()
            }
        }
        0xF1 => {
            // gesture: [side, btn, act, fn, scene, opts...] — human line
            // «Касание: L, двойное → игровой режим»; unknown fn -> hex.
            if body.len() >= 5 {
                let (side, btn, act, f) = (body[0], body[1], body[2], body[3]);
                let mut s = format!("Касание: {}", side_name(side));
                if btn == 0x06 {
                    s.push_str(", звонок");
                }
                let fname = fn_name(f);
                let fname = if fname == "?" {
                    format!("0x{f:02X}")
                } else {
                    fname.to_string()
                };
                s.push_str(&format!(", {} → {}", act_name(act), fname));
                s
            } else {
                String::new()
            }
        }
        0x05 => {
            // game mode
            if !body.is_empty() {
                format!("состояние={}", body[body.len() - 1])
            } else {
                String::new()
            }
        }
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_push_battery() {
        let s = decode_push(0x01, &[0x02, 0x01, 0xC6, 0x02, 0x46]);
        assert_eq!(s, "L 70%+ R 70%");
    }

    #[test]
    fn decode_push_anc_mode() {
        // ANC push capture body: [01 01 08 00] -> deep
        assert_eq!(decode_push(0x03, &[0x01, 0x01, 0x08, 0x00]), "режим → Глубокий");
        assert_eq!(decode_push(0x03, &[0x01, 0x01, 0x02, 0x00]), "режим → Прозрачность");
    }

    #[test]
    fn decode_push_wear() {
        assert_eq!(decode_push(0x02, &[0x01, 0x01, 0x03]), "L в ухе");
        // two devices joined with ·
        assert_eq!(
            decode_push(0x02, &[0x02, 0x01, 0x03, 0x02, 0x00]),
            "L в ухе · R в кейсе (крышка закрыта)"
        );
    }

    #[test]
    fn decode_push_gesture() {
        // F1: side L, btn main, act double, fn game mode, scene 1
        assert_eq!(
            decode_push(0xF1, &[0x01, 0x01, 0x02, 0x11, 0x01]),
            "Касание: L, двойное → игровой режим"
        );
        // call-button marker; unknown fn -> hex
        let s = decode_push(0xF1, &[0x02, 0x06, 0x01, 0x7F, 0x01]);
        assert!(s.contains("R, звонок, одиночное"), "{s}");
        assert!(s.contains("0x7F"), "{s}");
    }

    #[test]
    fn decode_push_hearing_protect() {
        assert_eq!(decode_push(0x08, &[0x02, 0x05]), "Защита слуха: тип 2, значение 5");
        assert_eq!(decode_push(0x08, &[0x02]), "");
    }

    #[test]
    fn fmt_use_time_forms() {
        assert_eq!(fmt_use_time(4980), "1:23");
        assert_eq!(fmt_use_time(3599), "0:59");
        assert_eq!(fmt_use_time(7385), "2:03");
        // 0x0128 минуты → ×60 при приёме (map хранит секунды): «64:12»/«59:17»
        assert_eq!(fmt_use_time(3852 * 60), "64:12");
        assert_eq!(fmt_use_time(3557 * 60), "59:17");
        // > 10^7 → treated as minutes
        assert!(fmt_use_time(10_000_001).starts_with("1666"));
    }

    #[test]
    fn anc_and_eq_names() {
        assert_eq!(anc_name(0x01), "Выключено");
        assert_eq!(anc_name(0x20), "Умный");
        assert_eq!(anc_name(0x77), "маска 0x77");
        assert_eq!(eq_name(0), "Природа");
        assert_eq!(eq_name(3), "Чистый бас");
        assert_eq!(eq_name(9), "id 9");
    }
}