//! Small helpers the pages, notices and plugins share: decoding images with WIC, and saying when
//! something was.

// ---- images (WIC) ------------------------------------------------------------------------------------

/// PNG, JPEG, GIF (first frame) or WebP to premultiplied BGRA, at most 1600 px on either side
pub(crate) fn wic_decode(bytes: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    wic_decode_bounded(bytes, 64 * 1024 * 1024, 1600)
}

/// The same, at most `edge` px on either side; None for one of more than `max_pixels`
pub(crate) use crate::sys::decode_image as wic_decode_bounded;

// ---- time -------------------------------------------------------------------------------------------

pub(crate) fn now_ms() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_millis() as f64)
}

/// "3 hours ago", "yesterday", "just now" (Intl.RelativeTimeFormat, numeric: auto)
pub(crate) fn time_ago(at: f64) -> String {
    let seconds = ((at - now_ms()) / 1000.0).round();
    for (unit, size) in [("day", 86400.0), ("hour", 3600.0), ("minute", 60.0)] {
        if seconds.abs() >= size {
            let n = (seconds / size).round() as i64;
            if unit == "day" && n == -1 {
                return "yesterday".into();
            }
            if unit == "day" && n == 1 {
                return "tomorrow".into();
            }
            let k = n.unsigned_abs();
            let u = if k == 1 { unit.to_string() } else { format!("{unit}s") };
            return if n < 0 { format!("{k} {u} ago") } else { format!("in {k} {u}") };
        }
    }
    "just now".into()
}

pub(crate) const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/// 2026-11-14 as "Nov 14, 2026" (dateStyle: medium)
pub(crate) fn format_ymd(date: &str) -> String {
    let p: Vec<u32> = date.split('-').filter_map(|x| x.parse().ok()).collect();
    match p.as_slice() {
        [y, m, d] if (1..=12).contains(m) => format!("{} {d}, {y}", MONTHS[*m as usize - 1]),
        _ => date.to_string(),
    }
}

pub(crate) use crate::sys::local_day;

pub(crate) fn format_day(day: (i32, u32, u32)) -> String {
    format!("{} {}, {}", MONTHS[(day.1.clamp(1, 12) - 1) as usize], day.2, day.0)
}

pub(crate) fn base64(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_in_words() {
        assert_eq!(format_ymd("2026-11-14"), "Nov 14, 2026");
        assert_eq!(format_ymd("2026-13-14"), "2026-13-14");
        assert_eq!(format_day((2026, 1, 2)), "Jan 2, 2026");
    }

    #[test]
    fn how_long_ago() {
        let ago = |s: f64| time_ago(now_ms() - s * 1000.0);
        assert_eq!(ago(5.0), "just now");
        assert_eq!(ago(60.0), "1 minute ago");
        assert_eq!(ago(3.0 * 3600.0), "3 hours ago");
        assert_eq!(ago(86400.0), "yesterday");
        assert_eq!(ago(-2.0 * 86400.0 - 60.0), "in 2 days");
    }
}
