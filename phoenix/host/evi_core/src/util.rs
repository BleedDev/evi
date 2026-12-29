//! Small helpers the pages, notices and plugins share: decoding images with WIC, and saying when
//! something was.

// ---- images (WIC) ------------------------------------------------------------------------------------

/// PNG, JPEG, GIF (first frame) or WebP to premultiplied BGRA, at most 1600 px on either side
pub(crate) fn wic_decode(bytes: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    wic_decode_bounded(bytes, 64 * 1024 * 1024, 1600)
}

/// The same, at most `edge` px on either side; None for one of more than `max_pixels`
pub(crate) fn wic_decode_bounded(bytes: &[u8], max_pixels: u64, edge: u32) -> Option<(u32, u32, Vec<u8>)> {
    use windows::Win32::Graphics::Imaging::*;
    use windows::Win32::System::Com::*;
    struct ComGuard(bool);
    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.0 {
                unsafe { CoUninitialize() };
            }
        }
    }
    unsafe {
        let _com = ComGuard(CoInitializeEx(None, COINIT_MULTITHREADED).is_ok());
        let f: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let stream = f.CreateStream().ok()?;
        stream.InitializeFromMemory(bytes).ok()?;
        let dec = f.CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand).ok()?;
        let frame = dec.GetFrame(0).ok()?;
        let (mut w, mut h) = (0u32, 0u32);
        frame.GetSize(&mut w, &mut h).ok()?;
        if w == 0 || h == 0 || u64::from(w) * u64::from(h) > max_pixels {
            return None;
        }
        let source: IWICBitmapSource = if w.max(h) > edge {
            let scaler = f.CreateBitmapScaler().ok()?;
            let scale = edge as f64 / w.max(h) as f64;
            w = (w as f64 * scale).round().max(1.) as u32;
            h = (h as f64 * scale).round().max(1.) as u32;
            scaler.Initialize(&frame, w, h, WICBitmapInterpolationModeFant).ok()?;
            windows::core::Interface::cast(&scaler).ok()?
        } else {
            windows::core::Interface::cast(&frame).ok()?
        };
        let conv = f.CreateFormatConverter().ok()?;
        conv.Initialize(&source, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeMedianCut).ok()?;
        let mut buf = vec![0u8; (w * h * 4) as usize];
        conv.CopyPixels(std::ptr::null(), w * 4, &mut buf).ok()?;
        Some((w, h, buf))
    }
}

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

const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/// 2026-11-14 as "Nov 14, 2026" (dateStyle: medium)
pub(crate) fn format_ymd(date: &str) -> String {
    let p: Vec<u32> = date.split('-').filter_map(|x| x.parse().ok()).collect();
    match p.as_slice() {
        [y, m, d] if (1..=12).contains(m) => format!("{} {d}, {y}", MONTHS[*m as usize - 1]),
        _ => date.to_string(),
    }
}

/// The local calendar day of an epoch time: (year, month, day)
pub(crate) fn local_day(ms: f64) -> (i32, u32, u32) {
    use windows::Win32::Foundation::SYSTEMTIME;
    use windows::Win32::System::Time::SystemTimeToTzSpecificLocalTime;
    let days = (ms / 86_400_000.0).floor() as i64;
    let secs = (ms / 1000.0).floor() as i64 - days * 86400;
    // civil from days (Howard Hinnant)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u16;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u16;
    let y = (yoe + era * 400 + (m <= 2) as i64) as u16;
    let utc = SYSTEMTIME { wYear: y, wMonth: m, wDayOfWeek: 0, wDay: d, wHour: (secs / 3600) as u16, wMinute: ((secs % 3600) / 60) as u16, wSecond: (secs % 60) as u16, wMilliseconds: 0 };
    let mut local = SYSTEMTIME::default();
    unsafe {
        if SystemTimeToTzSpecificLocalTime(None, &utc, &mut local).is_ok() {
            return (local.wYear as i32, local.wMonth as u32, local.wDay as u32);
        }
    }
    (y as i32, m as u32, d as u32)
}

pub(crate) fn format_day(day: (i32, u32, u32)) -> String {
    format!("{} {}, {}", MONTHS[(day.1.clamp(1, 12) - 1) as usize], day.2, day.0)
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
