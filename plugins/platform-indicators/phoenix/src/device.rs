//! The one device someone is on, its icon and its words.

use serde::Deserialize;

use crate::strings::{t, tv};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Desktop,
    Mobile,
    Web,
    Console,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Online,
    Idle,
    Dnd,
}

impl Status {
    pub fn parse(s: &str) -> Option<Status> {
        match s {
            "online" => Some(Status::Online),
            "idle" => Some(Status::Idle),
            "dnd" => Some(Status::Dnd),
            _ => None,
        }
    }

    /// How present it says someone is there: an idle device is one they walked away from
    fn presence(self) -> u8 {
        if self == Status::Idle { 1 } else { 2 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Device {
    pub kind: Kind,
    pub status: Status,
}

/// Discord's status per device
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct ClientStatus {
    pub desktop: Option<String>,
    pub mobile: Option<String>,
    pub web: Option<String>,
    pub embedded: Option<String>,
}

/// Discord keeps a status per signed-in device, and a web tab left open reads as online next to the
/// app they're really using. So one icon: the most present device, and between equals desktop, then
/// mobile, web and consoles
pub fn device_of(s: &ClientStatus) -> Option<Device> {
    let all = [(Kind::Desktop, &s.desktop), (Kind::Mobile, &s.mobile), (Kind::Web, &s.web), (Kind::Console, &s.embedded)];
    let mut best: Option<Device> = None;
    for (kind, status) in all {
        let Some(status) = status.as_deref().and_then(Status::parse) else { continue };
        if best.is_none_or(|b| status.presence() > b.status.presence()) {
            best = Some(Device { kind, status });
        }
    }
    best
}

/// Outline glyphs on a 24px grid, 2px strokes
const GLYPH_DESKTOP: &str = r#"<rect x="2.5" y="3.5" width="19" height="12.5" rx="2.5"/><path d="M12 16v4.5M8 20.5h8"/>"#;
const GLYPH_MOBILE: &str = r#"<rect x="6" y="2" width="12" height="20" rx="3"/><path d="M10.5 18.5h3"/>"#;
const GLYPH_WEB: &str = r#"<circle cx="12" cy="12" r="9.5"/><path d="M2.5 12h19"/><path d="M12 2.5c2.6 2.7 3.9 5.9 3.9 9.5s-1.3 6.8-3.9 9.5c-2.6-2.7-3.9-5.9-3.9-9.5S9.4 5.2 12 2.5Z"/>"#;
const GLYPH_CONSOLE: &str = r#"<path d="M7.5 6.5h9a5 5 0 0 1 4.9 4l.9 4.6a3.2 3.2 0 0 1-5.6 2.6L15 15.5H9l-1.7 2.2a3.2 3.2 0 0 1-5.6-2.6l.9-4.6a5 5 0 0 1 4.9-4Z"/><path d="M7.5 10v3M6 11.5h3"/><path d="M15.5 11h.01M17.5 13h.01"/>"#;

impl Device {
    /// "Online on mobile"
    pub fn words(self) -> String {
        let status = match self.status {
            Status::Online => "status.online",
            Status::Idle => "status.idle",
            Status::Dnd => "status.dnd",
        };
        let device = match self.kind {
            Kind::Desktop => "device.desktop",
            Kind::Mobile => "device.mobile",
            Kind::Web => "device.web",
            Kind::Console => "device.embedded",
        };
        tv("tooltip", &[("status", t(status)), ("device", t(device))])
    }

    /// The outline in this colour, cut away around the status dot, so the dot reads on any background
    pub fn svg(self, colour: &str) -> String {
        let glyph = match self.kind {
            Kind::Desktop => GLYPH_DESKTOP,
            Kind::Mobile => GLYPH_MOBILE,
            Kind::Web => GLYPH_WEB,
            Kind::Console => GLYPH_CONSOLE,
        };
        let dot = match self.status {
            Status::Online => "#23a55a",
            Status::Idle => "#f0b232",
            Status::Dnd => "#f23f43",
        };
        format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 24 24"><mask id="m"><rect width="24" height="24" fill="white"/><circle cx="19.5" cy="19.5" r="6" fill="black"/></mask><g mask="url(#m)" fill="none" stroke="{colour}" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">{glyph}</g><circle cx="19.5" cy="19.5" r="4" fill="{dot}"/></svg>"##
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(json: &str) -> Option<(Kind, Status)> {
        device_of(&serde_json::from_str(json).unwrap()).map(|d| (d.kind, d.status))
    }

    #[test]
    fn one_device_the_most_present() {
        assert_eq!(of("{}"), None);
        assert_eq!(of(r#"{"desktop":"offline"}"#), None);
        assert_eq!(of(r#"{"desktop":"idle","mobile":"online"}"#), Some((Kind::Mobile, Status::Online)));
        assert_eq!(of(r#"{"web":"online","desktop":"dnd"}"#), Some((Kind::Desktop, Status::Dnd)), "equals: desktop first");
        assert_eq!(of(r#"{"embedded":"idle","vr":"online"}"#), Some((Kind::Console, Status::Idle)));
    }
}
