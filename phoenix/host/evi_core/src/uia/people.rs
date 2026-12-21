//! Phoenix lays out these rows. Paint only in the space its children left empty.
use super::*;
use crate::{
    discord::people as ids,
    plugins::people::{self, Mark},
};
use evi_plugin::{Place, Slot};
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc,
};
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::UI::WindowsAndMessaging::{IsIconic, IsWindowVisible};

#[derive(Debug, PartialEq)]
struct Anchor {
    place: Place,
    user: u64,
    space: RECT,
}

struct Lookup<'a> {
    avatar: fn(&str) -> Option<u64>,
    author: &'a dyn Fn((u64, u64)) -> Option<u64>,
}
// Friends and DMs are native-only. They still have anchors in measured previews.
fn overlay(place: Place) -> bool {
    !matches!(place, Place::DmList | Place::FriendsList) && !crate::native_rows::owns(place)
}

const SURFACES: &[Place] = &[
    Place::MemberList,
    Place::DmList,
    Place::FriendsList,
    Place::ChatHeader,
    Place::ProfilePopout,
];

struct Node {
    kind: UIA_CONTROLTYPE_ID,
    id: String,
    rect: RECT,
    avatar: Option<u64>,
    list: Option<IUIAutomationElement>,
    children: Vec<Node>,
}

fn snowflake(id: &str) -> Option<u64> {
    id.parse().ok().filter(|n| *n != 0)
}
fn message(id: &str) -> Option<(u64, u64)> {
    let (channel, msg) = id.strip_prefix("chat-messages-")?.split_once('-')?;
    Some((snowflake(channel)?, snowflake(msg)?))
}
fn inside(r: RECT, clip: RECT) -> bool {
    r.left >= clip.left
        && r.top >= clip.top
        && r.right <= clip.right
        && r.bottom <= clip.bottom
        && r.left < r.right
        && r.top < r.bottom
}
fn overlaps(r: RECT, b: RECT) -> bool {
    r.left < b.right && b.left < r.right && r.top < b.bottom && b.top < r.bottom
}

#[derive(Clone, Copy, Default)]
struct View {
    friends: bool,
    dms: bool,
}

impl Node {
    // Never request Name for an entire subtree: that would include chat content.
    unsafe fn read(
        e: &IUIAutomationElement,
        origin: POINT,
        parent: UIA_CONTROLTYPE_ID,
        budget: &mut usize,
        depth: usize,
        lookup: &Lookup,
    ) -> windows::core::Result<Self> {
        if *budget == 0 || depth > 48 {
            return Err(windows::Win32::Foundation::E_FAIL.into());
        }
        *budget -= 1;
        let kind = e.CachedControlType()?;
        let id = e.CachedAutomationId()?.to_string();
        let b = e.CachedBoundingRectangle()?;
        let rect = RECT {
            left: b.left.saturating_sub(origin.x),
            top: b.top.saturating_sub(origin.y),
            right: b.right.saturating_sub(origin.x),
            bottom: b.bottom.saturating_sub(origin.y),
        };
        let mut children = Vec::new();
        if let Ok(kids) = e.GetCachedChildren() {
            for i in 0..kids.Length()? {
                children.push(Self::read(
                    &kids.GetElement(i)?,
                    origin,
                    kind,
                    budget,
                    depth + 1,
                    lookup,
                )?);
            }
        }
        let avatar = if kind == UIA_ImageControlTypeId
            && [
                UIA_ListItemControlTypeId,
                UIA_HyperlinkControlTypeId,
                UIA_ButtonControlTypeId,
            ]
            .contains(&parent)
            && b.right - b.left >= 20
        {
            e.CurrentName()
                .ok()
                .and_then(|s| (lookup.avatar)(&s.to_string()))
                .filter(|_| e.CurrentBoundingRectangle().ok() == Some(b))
        } else {
            None
        };
        Ok(Self {
            kind,
            id,
            rect,
            children,
            avatar,
            list: (kind == UIA_ListControlTypeId).then(|| e.clone()),
        })
    }

    fn list_at(&mut self, p: POINT) -> Option<&mut Node> {
        if self.children.iter().any(|n| {
            [
                UIA_WindowControlTypeId,
                UIA_ToolTipControlTypeId,
                UIA_MenuControlTypeId,
            ]
            .contains(&n.kind)
        }) {
            return None;
        }
        if self.list.is_some()
            && self.rect.left <= p.x
            && p.x < self.rect.right
            && self.rect.top <= p.y
            && p.y < self.rect.bottom
        {
            return Some(self);
        }
        self.children.iter_mut().find_map(|kid| kid.list_at(p))
    }

    fn line(&self, name: &Node, clip: RECT) -> Option<RECT> {
        let r = name.rect;
        if !inside(r, clip) || !inside(r, self.rect) {
            return None;
        }
        let middle = r.top + (r.bottom - r.top) / 2;
        let mut left = r.right;
        let mut right = self.rect.right.min(clip.right);
        for kid in &self.children {
            let k = kid.rect;
            // The first button in a Friends row is its hit area, not a visible control.
            if kid.kind == UIA_ButtonControlTypeId
                && k == self.rect
                && self.kind == UIA_ListItemControlTypeId
                && std::ptr::eq(kid, &self.children[0])
            {
                continue;
            }
            if k.right <= r.left || k.bottom <= middle || k.top > middle || k.right - k.left < 2 {
                continue;
            }
            if k.left > left + (r.bottom - r.top) {
                right = right.min(k.left);
            } else {
                left = left.max(k.right);
            }
        }
        (right > left).then_some(RECT { left, right, ..r })
    }

    fn header(&self, clip: RECT, lookup: &Lookup) -> Option<Anchor> {
        let key = message(&self.id)?;
        let header = self.children.iter().find(|n| {
            n.kind == UIA_TextControlTypeId
                && n.children
                    .first()
                    .is_some_and(|b| b.kind == UIA_ButtonControlTypeId)
        })?;
        let name = header.children.first()?;
        // Grouped follow-ups have no time, and reply buttons aren't inside the header.
        if !header
            .children
            .iter()
            .skip(1)
            .any(|n| n.kind == UIA_TextControlTypeId && n.rect.right - n.rect.left > 2)
        {
            return None;
        }
        let mut space = header.line(name, clip)?;
        for kid in &self.children {
            if !std::ptr::eq(kid, header) && overlaps(kid.rect, space) {
                space.right = space.right.min(kid.rect.left);
            }
        }
        Some(Anchor {
            place: Place::ChatHeader,
            user: (lookup.author)(key)?,
            space,
        })
    }

    fn profile(&self, clip: RECT) -> Option<Anchor> {
        let pos = self
            .children
            .iter()
            .position(|n| n.id.starts_with("profile-open-username-"))?;
        let user = snowflake(
            self.children[pos]
                .id
                .strip_prefix("profile-open-username-")?,
        )?;
        let name = self.children[..pos].iter().rev().find(|k| {
            k.kind == UIA_ButtonControlTypeId
                && k.children.iter().any(|n| n.kind == UIA_TextControlTypeId)
        })?;
        if (name.rect.bottom - self.children[pos].rect.top).abs() > 3 {
            return None;
        }
        Some(Anchor {
            place: Place::ProfilePopout,
            user,
            space: self.line(name, clip)?,
        })
    }

    fn list_person(&self, clip: RECT, area: RECT, view: View) -> Option<Anchor> {
        let first = self.children.first()?;
        let hit_area = first.kind == UIA_ButtonControlTypeId && first.rect == self.rect;
        let i = usize::from(hit_area);
        let avatar = self.children.get(i)?;
        let name = self.children.get(i + 1)?;
        if avatar.kind != UIA_ImageControlTypeId
            || name.kind != UIA_TextControlTypeId
            || name.rect.left < avatar.rect.right
            || name.rect.bottom <= avatar.rect.top
            || name.rect.top >= avatar.rect.bottom
        {
            return None;
        }
        let user = avatar.avatar?;
        let w = area.right - area.left;
        let place = if view.dms && self.kind == UIA_HyperlinkControlTypeId {
            // Some DMs expose only a guild tag or the activity line. Neither is a name.
            if name.rect.top >= (avatar.rect.top + avatar.rect.bottom) / 2
                || name
                    .children
                    .iter()
                    .any(|c| c.kind == UIA_ImageControlTypeId)
            {
                return None;
            }
            Place::DmList
        } else if view.friends && self.kind == UIA_ListItemControlTypeId && hit_area {
            Place::FriendsList
        } else if !view.friends
            && !view.dms
            && !hit_area
            && self.kind == UIA_ListItemControlTypeId
            && self.rect.left > area.left + w / 2
            && self.rect.right - self.rect.left < w / 2
        {
            Place::MemberList
        } else {
            return None;
        };
        Some(Anchor {
            place,
            user,
            space: self.line(name, clip)?,
        })
    }

    fn visible(&self, area: RECT, lookup: &Lookup) -> Vec<Anchor> {
        let mut rows = Vec::new();
        self.collect(area, area, &mut rows, lookup, View::default());
        rows
    }

    fn collect(
        &self,
        area: RECT,
        mut clip: RECT,
        out: &mut Vec<Anchor>,
        lookup: &Lookup,
        mut view: View,
    ) {
        // The root is a Window too. Only a nested window covers the rows below it.
        if let Some(popup) = self.children.iter().rev().find(|n| {
            [UIA_WindowControlTypeId, UIA_MenuControlTypeId].contains(&n.kind)
                && overlaps(n.rect, area)
        }) {
            if popup.kind == UIA_WindowControlTypeId {
                popup.collect(area, clip, out, lookup, View::default());
            }
            return;
        }
        for child in &self.children {
            match child.id.as_str() {
                "friends-header" => view.friends = true,
                "find-conversation" => view.dms = true,
                _ => (),
            }
        }
        if self.kind == UIA_ListControlTypeId {
            clip = RECT {
                left: clip.left.max(self.rect.left),
                top: clip.top.max(self.rect.top),
                right: clip.right.min(self.rect.right),
                bottom: clip.bottom.min(self.rect.bottom),
            };
        }
        if let Some(a) = self
            .header(clip, lookup)
            .or_else(|| self.profile(clip))
            .or_else(|| self.list_person(clip, area, view))
        {
            if inside(a.space, clip) {
                out.push(a);
            }
        }
        for kid in &self.children {
            if kid.kind != UIA_ToolTipControlTypeId {
                kid.collect(area, clip, out, lookup, view);
            }
        }
        for tip in self
            .children
            .iter()
            .filter(|n| n.kind == UIA_ToolTipControlTypeId)
        {
            out.retain(|a| !overlaps(a.space, tip.rect));
        }
    }
}

pub(crate) struct Icon {
    pub rect: RECT,
    pub mark: Mark,
}
pub(crate) struct Frame {
    pub hwnd: isize,
    pub icons: Vec<Icon>,
    epoch: u64,
    at: Instant,
}
const LIFETIME: Duration = Duration::from_millis(500);
static FRAME: Mutex<Option<Arc<Frame>>> = Mutex::new(None);
static EPOCH: AtomicU64 = AtomicU64::new(0);
static READER: std::sync::OnceLock<std::thread::Thread> = std::sync::OnceLock::new();
static WATCHING: AtomicBool = AtomicBool::new(false);
static FOLLOW_UNTIL: AtomicU64 = AtomicU64::new(0);

static WHEEL: Mutex<Option<POINT>> = Mutex::new(None);

pub(crate) fn wheel(at: POINT) {
    follow(Some(at));
}

pub(crate) fn follow_layout() {
    follow(None);
}

// A wheel turn keeps moving the list after the input. It's not a reason to
// clear every row while the next frame is being measured.
fn follow(at: Option<POINT>) {
    if WATCHING.load(Ordering::Relaxed) {
        if let Ok(mut wheel) = WHEEL.try_lock() {
            *wheel = at;
        }
        FOLLOW_UNTIL.store(unsafe { GetTickCount64() } + 250, Ordering::Release);
        laid_out();
    }
}

pub(super) fn tracking() -> bool {
    let until = FOLLOW_UNTIL.load(Ordering::Acquire);
    until != 0 && unsafe { GetTickCount64() } < until
}

pub(super) fn laid_out() {
    if tracking() {
        if let Some(reader) = READER.get() {
            reader.unpark();
        }
    }
}

pub(crate) fn invalidate() {
    EPOCH.fetch_add(1, Ordering::Release);
    follow_layout();
    if !FRAME.try_lock().is_ok_and(|f| f.is_none()) {
        crate::render::wake();
    }
}
impl Frame {
    pub(crate) fn deadline(&self) -> Instant {
        self.at + LIFETIME
    }
    fn current(&self, epoch: u64, now: Instant) -> bool {
        self.epoch == epoch && now < self.deadline()
    }
}
pub(crate) fn frame() -> Option<Arc<Frame>> {
    let f = FRAME.lock().ok()?.clone()?;
    f.current(EPOCH.load(Ordering::Acquire), Instant::now())
        .then_some(f)
}

fn publish(next: Option<Frame>) {
    let mut saved = FRAME.lock().unwrap();
    let changed = match (&*saved, &next) {
        (Some(a), Some(b)) => {
            a.hwnd != b.hwnd
                || a.at.elapsed() >= LIFETIME
                || a.epoch != b.epoch
                || a.icons.len() != b.icons.len()
                || a.icons.iter().zip(&b.icons).any(|(a, b)| {
                    a.rect != b.rect
                        || !Arc::ptr_eq(&a.mark.pixels, &b.mark.pixels)
                        || a.mark.tip != b.mark.tip
                })
        }
        (None, None) => false,
        _ => true,
    };
    *saved = next.map(Arc::new);
    drop(saved);
    if changed {
        crate::render::wake();
    }
}

fn layout(anchor: &Anchor, scale: f32, row: &evi_plugin::InlineRow<Mark>, out: &mut Vec<Icon>) {
    let r = anchor.space;
    let size = (16. * scale).round() as i32;
    let gap = (4. * scale).round() as i32;
    if r.bottom - r.top < size || size < 1 {
        return;
    }
    let top = r.top + (r.bottom - r.top - size) / 2;
    let mut x = r.left;
    let mut room = (r.right - r.left - gap) as f32;
    for slot in [
        Slot::AfterName,
        Slot::AfterBadges,
        Slot::BeforeTimestamp,
        Slot::AfterTimestamp,
        Slot::ProfileBadges,
    ] {
        row.insert(slot, &mut room, size as f32, gap as f32, |m| {
            x += gap;
            let rect = RECT {
                left: x,
                top,
                right: x + size,
                bottom: top + size,
            };
            x += size;
            if !out.iter().any(|icon| overlaps(icon.rect, rect)) {
                out.push(Icon {
                    rect,
                    mark: Mark {
                        pixels: m.pixels.clone(),
                        tip: m.tip.clone(),
                    },
                });
            }
        });
    }
}

// During a wheel gesture refresh the list under the pointer, not the sidebar,
// chat and guild rail too. Only the reader thread holds UI Automation objects.
struct Snapshot {
    tree: Node,
    hwnd: HWND,
    epoch: u64,
    at: Instant,
}

impl Snapshot {
    unsafe fn refresh_list(
        &mut self,
        request: &IUIAutomationCacheRequest,
        origin: POINT,
        at: POINT,
        lookup: &Lookup,
    ) -> Option<()> {
        let list = self.tree.list_at(at)?;
        let updated = list.list.as_ref()?.BuildUpdatedCache(request).ok()?;
        let next = Node::read(
            &updated,
            origin,
            UIA_CONTROLTYPE_ID(0),
            &mut 4096,
            0,
            lookup,
        )
        .ok()?;
        if next.list.is_none() || next.rect != list.rect || next.id != list.id {
            return None;
        }
        *list = next;
        Some(())
    }
}

unsafe fn anchors(
    u: &Uia,
    hwnd: HWND,
    lookup: &Lookup,
    snapshot: &mut Option<Snapshot>,
    epoch: u64,
) -> windows::core::Result<Vec<Anchor>> {
    let request = u.a.CreateCacheRequest()?;
    request.SetTreeScope(TreeScope_Subtree)?;
    for p in [
        UIA_ControlTypePropertyId,
        UIA_AutomationIdPropertyId,
        UIA_BoundingRectanglePropertyId,
    ] {
        request.AddProperty(p)?;
    }
    let mut origin = POINT::default();
    windows::Win32::Graphics::Gdi::ClientToScreen(hwnd, &mut origin).ok()?;
    let point = tracking().then(|| *WHEEL.lock().unwrap()).flatten();
    let refreshed = snapshot.as_mut().is_some_and(|s| {
        s.hwnd == hwnd
            && s.epoch == epoch
            && s.at.elapsed() < Duration::from_millis(150)
            && point.is_some_and(|p| s.refresh_list(&request, origin, p, lookup).is_some())
    });
    if !refreshed {
        let at = Instant::now();
        let root = u.a.ElementFromHandleBuildCache(hwnd, &request)?;
        let tree = Node::read(&root, origin, UIA_CONTROLTYPE_ID(0), &mut 4096, 0, lookup)?;
        *snapshot = Some(Snapshot {
            tree,
            hwnd,
            epoch,
            at,
        });
    }
    let (right, bottom) = client_size(hwnd);
    let area = RECT {
        right,
        bottom,
        ..Default::default()
    };
    Ok(snapshot.as_ref().unwrap().tree.visible(area, lookup))
}

// The preview process has no gateway session. Use a single sample identity for geometry tests.
pub(crate) unsafe fn measured_icons(hwnd: HWND, scale: f32) -> Result<Vec<Icon>, String> {
    let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    let sample = Lookup {
        avatar: |label| label.split_once(", ").map(|_| 42),
        author: &|_| Some(42),
    };
    let mut icons = Vec::new();
    let u = Uia::new().map_err(|e| e.to_string())?;
    for a in anchors(&u, hwnd, &sample, &mut None, 0).map_err(|e| e.to_string())? {
        let old = icons.len();
        layout(&a, scale, &people::row(42, a.place), &mut icons);
        eprintln!(
            "{:?}: {} px -> {} icons",
            a.place,
            a.space.right - a.space.left,
            icons.len() - old
        );
        if icons[old..].iter().any(|icon| !inside(icon.rect, a.space)) {
            return Err("Icon outside the available space".into());
        }
    }
    if icons.is_empty() {
        return Err("No visible rows with room for icons".into());
    }
    Ok(icons)
}

pub(super) fn start() {
    std::thread::spawn(|| unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let Ok(u) = Uia::new() else { return };
        let mut history = ids::history::History::default();
        let mut snapshot = None;
        let _ = READER.set(std::thread::current());
        for place in SURFACES.iter().copied().filter(|p| overlay(*p)) {
            crate::host::able(place.feature().name(), true);
        }
        let zoom = crate::paint::appearance().1;
        loop {
            let at = Instant::now();
            let epoch = EPOCH.load(Ordering::Acquire);
            let Some(watched) = people::watched_rows() else {
                // A plugin is updating its registrations. That's not an empty list.
                std::thread::park_timeout(Duration::from_millis(8));
                continue;
            };
            // Native row builders already own these marks. The offscreen preview
            // still measures them through measured_icons, not this reader.
            let watched: Vec<_> = watched.into_iter().filter(|p| overlay(*p)).collect();
            let watching = SURFACES.iter().any(|p| watched.contains(p));
            WATCHING.store(watching, Ordering::Relaxed);
            let mut retry = false;
            let window = *MAIN.lock().unwrap();
            let next = window.filter(|_| watching).and_then(|hwnd| {
                let h = HWND(hwnd as _);
                if !IsWindowVisible(h).as_bool() || IsIconic(h).as_bool() || open().is_some() {
                    return None;
                }
                let scale =
                    windows::Win32::UI::HiDpi::GetDpiForWindow(h).max(96) as f32 / 96. * zoom;
                let mut icons = Vec::new();
                let account = crate::discord::panel_account()?;
                let reader = std::cell::RefCell::new(history.reader(Some(account)));
                let lookup = Lookup {
                    avatar: ids::avatar,
                    author: &|key| {
                        if !watched.contains(&Place::ChatHeader) {
                            return None;
                        }
                        ids::author(key).or_else(|| reader.borrow_mut()(key))
                    },
                };
                retry = true;
                for a in anchors(&u, h, &lookup, &mut snapshot, epoch)
                    .ok()?
                    .iter()
                    .filter(|a| watched.contains(&a.place))
                    .take(96)
                {
                    let row = people::try_row(a.user, a.place)?;
                    layout(a, scale, &row, &mut icons);
                }
                retry = false;
                (!icons.is_empty()
                    && at.elapsed() < LIFETIME
                    && epoch == EPOCH.load(Ordering::Acquire)
                    && crate::discord::panel_account() == Some(account))
                .then_some(Frame {
                    hwnd,
                    icons,
                    epoch,
                    at,
                })
            });
            if retry {
                // A stale element can fail mid-read. The last good frame still has
                // its original deadline; only a successful read can extend it.
                snapshot = None;
                std::thread::park_timeout(Duration::from_millis(8));
                continue;
            }
            if next.is_none() {
                snapshot = None;
            }
            publish(next);
            if tracking() {
                // Present wakes this early. A second sleep here delayed every update.
                std::thread::park_timeout(Duration::from_millis(16));
            } else {
                std::thread::park_timeout(
                    Duration::from_millis(120)
                        .max(at.elapsed() * 2)
                        .min(LIFETIME),
                );
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(kind: UIA_CONTROLTYPE_ID, left: i32, top: i32, width: i32, height: i32) -> Node {
        Node {
            kind,
            id: String::new(),
            rect: RECT {
                left,
                top,
                right: left + width,
                bottom: top + height,
            },
            avatar: None,
            list: None,
            children: vec![],
        }
    }

    #[test]
    fn unsupported_lists_never_fall_back_to_overlays() {
        assert!(!overlay(Place::FriendsList));
        assert!(!overlay(Place::DmList));
        assert!(overlay(Place::ProfilePopout));
    }

    #[test]
    fn popup_masks_the_header_and_a_menu_masks_both() {
        let lookup = Lookup {
            avatar: |_| None,
            author: &|_| Some(7),
        };
        let mut pane = node(UIA_PaneControlTypeId, 0, 0, 800, 600);
        let mut msg = node(UIA_ListItemControlTypeId, 0, 100, 600, 100);
        msg.id = "chat-messages-100-200".into();
        let mut header = node(UIA_TextControlTypeId, 50, 100, 550, 24);
        header
            .children
            .push(node(UIA_ButtonControlTypeId, 50, 100, 80, 24));
        header
            .children
            .push(node(UIA_TextControlTypeId, 140, 100, 40, 24));
        msg.children.push(header);
        pane.children.push(msg);
        let area = pane.rect;
        let rows = pane.visible(area, &lookup);
        assert_eq!(rows.len(), 1);
        assert_eq!((rows[0].user, rows[0].space.left), (7, 180));
        pane.children
            .push(node(UIA_ToolTipControlTypeId, 20, 200, 80, 24));
        assert_eq!(pane.visible(area, &lookup), rows);
        pane.children.last_mut().unwrap().rect.top = 100;
        pane.children.last_mut().unwrap().rect.right = 210;
        assert!(pane.visible(area, &lookup).is_empty());
        pane.children.pop();
        let mut popup = node(UIA_WindowControlTypeId, 0, 0, 300, 300);
        let mut name = node(UIA_ButtonControlTypeId, 12, 70, 50, 30);
        name.children
            .push(node(UIA_TextControlTypeId, 12, 70, 50, 30));
        let mut handle = node(UIA_ButtonControlTypeId, 12, 100, 80, 30);
        handle.id = "profile-open-username-8".into();
        popup.children.extend([name, handle]);
        pane.children.push(popup);
        let rows = pane.visible(area, &lookup);
        assert_eq!(rows.len(), 1);
        assert_eq!((rows[0].user, rows[0].place), (8, Place::ProfilePopout));
        pane.children
            .push(node(UIA_MenuControlTypeId, 180, 100, 100, 100));
        assert!(pane.visible(area, &lookup).is_empty());
    }

    #[test]
    fn friend_badges_and_actions_leave_a_gap() {
        let mut item = node(UIA_ListItemControlTypeId, 493, 249, 954, 76);
        let mut avatar = node(UIA_ImageControlTypeId, 506, 267, 39, 40);
        avatar.avatar = Some(23);
        item.children = vec![
            node(UIA_ButtonControlTypeId, 493, 249, 954, 76),
            avatar,
            node(UIA_TextControlTypeId, 560, 263, 57, 25),
            node(UIA_TextControlTypeId, 622, 266, 58, 20),
            node(UIA_TextControlTypeId, 560, 288, 300, 23),
            node(UIA_ButtonControlTypeId, 1333, 264, 45, 45),
        ];
        let area = node(UIA_PaneControlTypeId, 0, 0, 1920, 1020).rect;
        let view = View {
            friends: true,
            dms: false,
        };
        let row = item.list_person(area, area, view).unwrap();
        assert_eq!(
            (row.user, row.place, row.space.left, row.space.right),
            (23, Place::FriendsList, 680, 1333)
        );
        assert!(item
            .list_person(RECT { top: 265, ..area }, area, view)
            .is_none());
        assert!(item.list_person(area, area, View::default()).is_none());
        item.children[1].avatar = None;
        assert!(item.list_person(area, area, view).is_none());
    }

    #[test]
    fn dm_requires_a_name_not_just_an_activity() {
        let mut dm = node(UIA_HyperlinkControlTypeId, 110, 482, 355, 52);
        let mut avatar = node(UIA_ImageControlTypeId, 120, 489, 40, 40);
        avatar.avatar = Some(42);
        dm.children = vec![
            avatar,
            node(UIA_TextControlTypeId, 175, 487, 128, 25),
            node(UIA_GroupControlTypeId, 175, 512, 15, 15),
        ];
        let view = View {
            friends: false,
            dms: true,
        };
        let row = dm.list_person(dm.rect, dm.rect, view).unwrap();
        assert_eq!((row.place, row.space.left), (Place::DmList, 303));
        dm.children[1] = node(UIA_TextControlTypeId, 175, 512, 70, 20);
        assert!(dm.list_person(dm.rect, dm.rect, view).is_none());
        dm.children.truncate(1);
        assert!(dm.list_person(dm.rect, dm.rect, view).is_none());
    }

    #[test]
    fn background_rows_survive_until_the_layout_changes() {
        let _guard = crate::data::TEST_APPDATA.lock().unwrap();
        publish(Some(Frame {
            hwnd: 1,
            icons: vec![],
            epoch: EPOCH.load(Ordering::Acquire),
            at: Instant::now(),
        }));
        WATCHING.store(true, Ordering::Relaxed);
        for _ in 0..10 {
            wheel(POINT { x: 700, y: 450 });
            assert!(tracking());
            assert!(frame().is_some());
        }
        follow_layout();
        assert!(frame().is_some());
        invalidate();
        assert!(frame().is_none());
        WATCHING.store(false, Ordering::Relaxed);
        FOLLOW_UNTIL.store(0, Ordering::Release);
        publish(None);
    }

    #[test]
    fn invalidation_and_timeout_retire_a_painted_frame() {
        let f = Frame {
            hwnd: 1,
            icons: vec![],
            epoch: 4,
            at: Instant::now(),
        };
        assert!(f.current(4, f.at));
        assert!(!f.current(5, f.at));
        assert!(!f.current(4, f.at + LIFETIME));
        assert_eq!(
            f.deadline().saturating_duration_since(f.at + LIFETIME * 2),
            Duration::ZERO
        );
    }

    #[test]
    #[ignore = "needs EVI_PLUGIN set to the people example"]
    fn identified_rows_through_sample_dll() {
        let _guard = crate::data::TEST_APPDATA.lock().unwrap();
        let dll = std::env::var_os("EVI_PLUGIN").unwrap();
        for (id, name) in [("101", "first"), ("102", "second")] {
            let ready = serde_json::json!({"t":"READY", "d":{"user":{"id":id, "username":name}}});
            crate::discord::seen("READY", ready.to_string().as_bytes());
        }
        update_account(vec!["first".into()]);
        let start = Instant::now();
        while crate::discord::ready_seq_of("102").is_none() {
            assert!(
                start.elapsed() < Duration::from_secs(2),
                "READY not indexed"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(crate::discord::panel_account(), Some(101));
        crate::plugins::load("devices", std::path::Path::new(&dll)).unwrap();
        let mut batch = br#"{"t":"GUILD_MEMBER_LIST_UPDATE","d":{"ops":[{"items":[
            {"member":{"user":{"id":"70","username":"alice"},"presence":{"client_status":{"mobile":"idle"}}}},
            {"member":{"user":{"id":"71","username":"bob"},"presence":{"client_status":{"desktop":"online","web":"dnd"}}}}
        ]}]}}"#.to_vec();
        crate::plugins::gateway(&mut batch);
        let start = Instant::now();
        while ids::avatar("bob, Online") != Some(71) {
            assert!(
                start.elapsed() < Duration::from_secs(2),
                "member batch never indexed"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        let mut pane = node(UIA_PaneControlTypeId, 0, 0, 1000, 600);
        for (y, label) in [
            (50, "alice, Idle"),
            (110, "bob, Online"),
            (170, "nobody, Online"),
        ] {
            let mut member = node(UIA_ListItemControlTypeId, 750, y, 240, 52);
            let mut avatar = node(UIA_ImageControlTypeId, 760, y + 6, 40, 40);
            avatar.avatar = ids::avatar(label);
            member.children = vec![avatar, node(UIA_TextControlTypeId, 810, y + 5, 90, 25)];
            pane.children.push(member);
        }
        let lookup = Lookup {
            avatar: ids::avatar,
            author: &ids::author,
        };
        let draw = || {
            let mut icons = vec![];
            for row in pane.visible(pane.rect, &lookup) {
                layout(&row, 1.25, &people::row(row.user, row.place), &mut icons);
            }
            icons
                .into_iter()
                .map(|i| (i.rect.top, i.mark.tip))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            draw(),
            [
                (57, "Mobile".into()),
                (117, "Desktop".into()),
                (117, "Web".into())
            ]
        );
        let mut offline =
            br#"{"t":"PRESENCE_UPDATE","d":{"user":{"id":"71"},"status":"offline"}}"#.to_vec();
        crate::plugins::gateway(&mut offline);
        assert_eq!(draw(), [(57, "Mobile".into())]);
        // A background READY used to clear both the avatar index and the sample's devices.
        let mut background = br#"{"t":"READY","d":{"user":{"id":"102","username":"second"},
            "users":[{"id":"72","username":"carol"}]}}"#
            .to_vec();
        crate::plugins::gateway(&mut background);
        let start = Instant::now();
        while ids::avatar("carol, Online") != Some(72) {
            assert!(start.elapsed() < Duration::from_secs(2));
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(ids::avatar("alice, Idle"), Some(70));
        assert_eq!(draw(), [(57, "Mobile".into())]);
        // Switching accounts doesn't have to produce a gateway event.
        let epoch = EPOCH.load(Ordering::Acquire);
        update_account(vec![]);
        update_account(vec!["first".into()]);
        assert_eq!(EPOCH.load(Ordering::Acquire), epoch);
        update_account(vec!["second".into()]);
        assert_ne!(EPOCH.load(Ordering::Acquire), epoch);
        assert_eq!(crate::discord::panel_account(), Some(102));
        assert!(draw().is_empty(), "the previous account's icons survived");
        crate::plugins::gateway(&mut batch);
        assert_eq!(draw().len(), 3);
        crate::plugins::gateway(&mut background);
        assert!(draw().is_empty(), "a reconnect should clear stale devices");
        crate::plugins::gateway(&mut batch);
        assert_eq!(draw().len(), 3);
        crate::plugins::unload("devices");
        assert!(draw().is_empty());
    }

    #[test]
    #[ignore = "needs EVI_ROW_HWND and the people example; only reads visible row geometry"]
    fn desktop_geometry() {
        let _guard = crate::data::TEST_APPDATA.lock().unwrap();
        unsafe {
            use windows::Win32::UI::HiDpi::{
                SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
            };
            let _ = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        }
        let hwnd = std::env::var("EVI_ROW_HWND")
            .unwrap()
            .parse::<isize>()
            .unwrap();
        let dll = std::env::var_os("EVI_PLUGIN").unwrap();
        let hwnd = HWND(hwnd as _);
        let scale = unsafe { windows::Win32::UI::HiDpi::GetDpiForWindow(hwnd) } as f32 / 96.;
        crate::plugins::load("people-example", std::path::Path::new(&dll)).unwrap();
        people::sample_presence();
        assert!(people::watched_rows().unwrap().contains(&Place::ChatHeader));
        let icons = unsafe { measured_icons(hwnd, scale) }.unwrap();
        let f = Frame {
            hwnd: hwnd.0 as isize,
            icons,
            epoch: EPOCH.load(Ordering::Acquire),
            at: Instant::now(),
        };
        publish(Some(f));
        let saved = FRAME.lock().unwrap().clone().unwrap();
        assert!(saved.current(EPOCH.load(Ordering::Acquire), Instant::now()));
        assert!(frame().is_some());
        crate::plugins::unload("people-example");
        assert!(frame().is_none());
        assert!(!saved.current(EPOCH.load(Ordering::Acquire), saved.at));
        publish(None);
    }
}
