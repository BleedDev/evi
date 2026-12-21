//! Stand-in rows for the offscreen preview. Only the sample DLL gets these capabilities.
use crate::host::HostCtx;
use crate::paint::{Rect, Tokens};
use crate::plugins;
use crate::ui::{ts, Ui};
use evi_plugin::extensions::ui::Person;
use evi_plugin::Place;
use std::path::Path;
pub(super) struct Sample {
    provider: bool,
}
const PROVIDER: &str = "presence-preview";
pub(super) const ID: &str = "people-preview";

impl Sample {
    pub(super) fn load(tokens: &Tokens, page: &str) -> Result<Self, String> {
        let dll = std::env::var_os("EVI_PLUGIN").ok_or("Set EVI_PLUGIN to the sample DLL")?;
        let rows = matches!(page, "people" | "measured");
        plugins::people::set_theme(tokens);
        plugins::load_with(ID, Path::new(&dll), HostCtx::with_rows(ID, rows))?;
        plugins::sync_preview(ID, "{}");
        let mut sample = Self { provider: false };
        if page == "row" {
            let provider =
                std::env::var_os("EVI_PROVIDER").ok_or("Set EVI_PROVIDER to people.dll")?;
            plugins::load(PROVIDER, Path::new(&provider))?;
            sample.provider = true;
            plugins::sync_preview(PROVIDER, "{}");
        }
        if rows || sample.provider {
            crate::plugins::people::sample_presence();
        }
        Ok(sample)
    }
}

impl Drop for Sample {
    fn drop(&mut self) {
        plugins::unload(ID);
        if self.provider {
            plugins::unload(PROVIDER);
        }
    }
}

pub(super) fn draw(ui: &Ui, win: Rect, mouse: Option<(f32, f32)>) -> Result<(), String> {
    let p = &ui.p;
    p.fill(win, 0.0, ui.c.pane);
    let label = ts(14.0, 500, ui.c.subtle, 24.0);
    p.text(
        "Plugin preview",
        28.0,
        22.0,
        260.0,
        &ts(21.0, 700, ui.c.strong, 28.0),
        false,
    );
    p.text("User 42", 202.0, 25.0, 180.0, &label, false);
    let mut tooltip = None;
    for (i, (place, title)) in Place::ALL
        .into_iter()
        .zip([
            "Direct messages",
            "Members",
            "Voice",
            "Friends",
            "Active Now",
            "Chat header",
            "Profile",
            "Profile popout",
        ])
        .enumerate()
    {
        let y = 79.0 + 53.0 * i as f32;
        p.text(title, 28.0, y, 156.0, &label, false);
        p.fill(
            Rect::new(20.0, y - 14.0, win.w - 40.0, 1.0),
            0.0,
            ui.c.divider,
        );
        let chat = place == Place::ChatHeader;
        let narrow = place == Place::MemberList;
        let tagged = narrow || chat || place == Place::FriendsList;
        let who = if narrow {
            "Someone with a very long name"
        } else {
            "Quila"
        };
        let width = if narrow { 218.0 } else { 480.0 };
        let person = Person {
            place,
            user: 42,
            name: who.into(),
            badge: tagged.then(|| "LOG".into()),
            timestamp: chat.then(|| "21:28".into()),
        };
        let (count, hover) = ui
            .person(&person, Rect::new(202., y, width, 24.), mouse)
            .map_err(|e| e.to_string())?;
        if count != 2 {
            return Err(format!("{title}: expected two device icons, got {count}"));
        }
        tooltip = hover.or(tooltip);
    }
    if let Some((r, tip)) = tooltip {
        ui.mark_tooltip(win, r, &tip);
    }
    Ok(())
}

// Check the actual Direct2D readback, not just the slot arithmetic. No Discord pixels are copied.
pub(super) fn check_pixels(
    icons: &[crate::uia::people::Icon],
    rgba: &[u8],
    width: u32,
) -> Result<(), String> {
    let mut painted = vec![false; icons.len()];
    for (i, pixel) in rgba.chunks_exact(4).enumerate() {
        if pixel[3] == 0 {
            continue;
        }
        let x = (i % width as usize) as i32;
        let y = (i / width as usize) as i32;
        let slot = icons
            .iter()
            .position(|icon| {
                let r = icon.rect;
                x >= r.left && x < r.right && y >= r.top && y < r.bottom
            })
            .ok_or_else(|| format!("Unexpected pixel at {x},{y}"))?;
        painted[slot] = true;
    }
    if painted.contains(&false) {
        return Err("An icon drew no pixels".into());
    }
    crate::log(&format!("preview: {} icons painted within bounds", icons.len()));
    Ok(())
}
