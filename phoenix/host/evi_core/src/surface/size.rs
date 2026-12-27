//! The window's size, kept between starts

/// CSS pixels: the smallest the window can be made, and what it opens with the first time
pub(super) const LEAST: (f32, f32) = (900.0, 600.0);
const FIRST: (f32, f32) = (1100.0, 760.0);

/// In CSS pixels
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(super) struct Size {
    pub width: f32,
    pub height: f32,
    #[serde(default)]
    pub maximized: bool,
}

impl Size {
    fn file() -> Option<std::path::PathBuf> {
        Some(crate::sys::evi_local()?.join("window.json"))
    }

    pub fn read() -> Size {
        let first = Size { width: FIRST.0, height: FIRST.1, maximized: false };
        Size::file().and_then(|f| std::fs::read(f).ok()).and_then(|t| serde_json::from_slice::<Size>(&t).ok()).filter(|s| s.width.is_finite() && s.height.is_finite()).unwrap_or(first)
    }

    pub fn write(&self) {
        if let (Some(file), Ok(text)) = (Size::file(), serde_json::to_vec(self)) {
            let _ = std::fs::write(file, text);
        }
    }

    #[cfg(target_os = "linux")]
    /// In pixels, no smaller than the smallest and no larger than the screen
    pub fn pixels(&self, scale: f32, screen: (u16, u16)) -> (u16, u16) {
        let one = |css: f32, least: f32, screen: u16| ((css.max(least) * scale).round() as u16).min(screen).max(1);
        (one(self.width, LEAST.0, screen.0), one(self.height, LEAST.1, screen.1))
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn keeps_to_the_screen_and_the_smallest() {
        let size = |width, height| Size { width, height, maximized: false };
        assert_eq!(size(1100.0, 760.0).pixels(1.0, (1920, 1080)), (1100, 760));
        assert_eq!(size(1100.0, 760.0).pixels(2.0, (1920, 1080)), (1920, 1080));
        assert_eq!(size(-5.0, 1e30).pixels(1.25, (3840, 2160)), (1125, 2160));
    }
}
