//! AccessKit can call back into Phoenix. Never wait for it in a plugin callback.
use super::*;
use crate::host::HostCtx;
use evi_plugin::extensions::{Action, Error, Voice};
use std::collections::HashMap;
use std::sync::{atomic::{AtomicBool, Ordering}, Arc, LazyLock};
use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

static BUSY: AtomicBool = AtomicBool::new(false);
static LAST: LazyLock<Mutex<HashMap<String, Instant>>> = LazyLock::new(Default::default);

#[derive(Debug, PartialEq)]
pub(crate) enum Control {
    Draft(String, bool),
    Mute(Option<bool>),
    Deafen,
    Leave,
    SharePicker,
    ChannelActions,
}

impl Control {
    pub(crate) fn extension(action: Action) -> Result<Self, Error> {
        match action {
            Action::InsertComposer(s) => Ok(Self::Draft(s, false)),
            Action::Voice(Voice::ToggleMute) => Ok(Self::Mute(None)),
            Action::Voice(Voice::ToggleDeafen) => Ok(Self::Deafen),
            Action::Voice(Voice::Leave) => Ok(Self::Leave),
            Action::OpenSharePicker => Ok(Self::SharePicker),
            _ => Err(Error::Unsupported),
        }
    }

    pub(crate) fn voice(line: &str) -> Option<Self> {
        match line.split_once(evi_plugin::LABEL_SEP)? {
            ("mute", "1") => Some(Self::Mute(Some(true))),
            ("mute", "0") => Some(Self::Mute(Some(false))),
            _ => None,
        }
    }

    fn id(&self) -> &'static str {
        match self {
            Self::Draft(..) => "chat-composer",
            Self::Mute(_) => "user-panel-mute",
            Self::Deafen => "user-panel-deafen",
            Self::Leave => "rtc-disconnect",
            Self::SharePicker => "rtc-stream",
            Self::ChannelActions => "channel-attach",
        }
    }
}

struct Permit;
impl Drop for Permit { fn drop(&mut self) { BUSY.store(false, Ordering::Release); } }

fn foreground() -> Option<isize> {
    let h = (*MAIN.lock().ok()?)?;
    (h != 0 && unsafe { GetForegroundWindow() }.0 as isize == h).then_some(h)
}

const MAX_DRAFT_UTF16: usize = 4000;
const MAX_PREVIEW_BYTES: usize = 1500;

fn valid_draft(text: &str, all: bool) -> bool {
    !(!all && text.is_empty())
        && text.encode_utf16().count() <= MAX_DRAFT_UTF16
        && crate::plugins::services::review::plain(text)
}

fn draft_preview(op: &str, text: &str) -> String {
    let header = format!("{op} in this chat? Nothing will be sent.\n\n");
    if text.len() <= MAX_PREVIEW_BYTES {
        return format!("{header}{text}");
    }
    let mut cut = MAX_PREVIEW_BYTES;
    while cut > 0 && !text.is_char_boundary(cut) {
        cut -= 1;
    }
    let units = text.encode_utf16().count();
    format!("{header}{}\u{2026}\n({units} UTF-16 units total)", &text[..cut])
}

pub(crate) fn request(ctx: &Arc<HostCtx>, tag: Option<u32>, control: Control) -> Result<(), Error> {
    if let Control::Draft(text, all) = &control {
        if !valid_draft(text, *all) {
            return Err(Error::Refused);
        }
    }
    let window = foreground().ok_or(Error::Refused)?;
    let ticket = crate::plugins::services::Ticket::capture(ctx)?;
    let account = crate::discord::confirmed().ok_or(Error::Refused)?;
    let channel = match control { Control::Draft(..) => Some(here().ok_or(Error::Refused)?.0), _ => None };
    if BUSY.swap(true, Ordering::AcqRel) { return Err(Error::Refused); }
    let permit = Permit;
    {
        let mut last = LAST.lock().map_err(|_| Error::Refused)?;
        if last.get(&ctx.id).is_some_and(|t| t.elapsed() < Duration::from_secs(5)) { return Err(Error::Refused); }
        if last.len() >= 64 { last.retain(|_, t| t.elapsed() < Duration::from_secs(5)); }
        last.insert(ctx.id.clone(), Instant::now());
    }
    let ctx = ctx.clone();
    std::thread::Builder::new().name("evi controls".into()).spawn(move || {
        let valid = || {
            foreground() == Some(window) && crate::discord::confirmed() == Some(account)
                && ticket.valid(&ctx) && ctx.alive.read().is_ok_and(|alive| *alive)
        };
        let result = unsafe {
            let initialized = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
            let result = run(HWND(window as _), &ctx, &control, channel.as_deref(), valid);
            if initialized { windows::Win32::System::Com::CoUninitialize(); }
            result
        };
        drop(permit);
        if let Some(tag) = tag {
            crate::plugins::services::complete(&ctx, ticket, tag, result.map(|_| serde_json::Value::Null));
        } else if result.is_err() {
            crate::notices::plugin(&ctx.id, "Discord control request cancelled", "", "info", false);
        }
    }).map_err(|_| Error::Failed("Couldn't start the control worker".into()))?;
    Ok(())
}

#[derive(Debug, PartialEq)]
enum Snapshot {
    Invoke { id: &'static str, name: String },
    Draft { before: String, after: String, start: usize, end: usize },
    Toggle { before: bool, after: bool },
}

// AccessKit's selection endpoints are text positions, not Rust byte offsets.
fn edit(value: String, parts: (&str, &str, &str), insert: &str) -> Option<Snapshot> {
    let (left, selected, right) = parts;
    if [left, selected, right].concat() != value { return None; }
    let after = [left, insert, right].concat();
    (after.encode_utf16().count() <= MAX_DRAFT_UTF16).then_some(Snapshot::Draft { before: value, after, start: left.len(), end: left.len() + selected.len() })
}

unsafe fn draft(e: &IUIAutomationElement, insert: &str, all: bool) -> Option<Snapshot> {
    let v: IUIAutomationValuePattern = e.GetCurrentPatternAs(UIA_ValuePatternId).ok()?;
    if v.CurrentIsReadOnly().ok()?.as_bool() { return None; }
    let value = String::from_utf16(v.CurrentValue().ok()?.as_wide()).ok()?;
    if all || value.is_empty() { return edit(value.clone(), ("", &value, ""), insert); }
    let t: IUIAutomationTextPattern = e.GetCurrentPatternAs(UIA_TextPatternId).ok()?;
    let ranges = t.GetSelection().ok()?;
    if ranges.Length().ok()? != 1 { return None; }
    let range = ranges.GetElement(0).ok()?;
    let prefix = t.DocumentRange().ok()?;
    let suffix = prefix.Clone().ok()?;
    prefix.MoveEndpointByRange(TextPatternRangeEndpoint_End, &range, TextPatternRangeEndpoint_Start).ok()?;
    suffix.MoveEndpointByRange(TextPatternRangeEndpoint_Start, &range, TextPatternRangeEndpoint_End).ok()?;
    let text = |r: &IUIAutomationTextRange| String::from_utf16(r.GetText(-1).ok()?.as_wide()).ok();
    edit(value, (&text(&prefix)?, &text(&range)?, &text(&suffix)?), insert)
}

unsafe fn toggle(e: &IUIAutomationElement) -> Option<bool> {
    let state = e.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId).ok()?.CurrentToggleState().ok()?;
    if state == ToggleState_On { Some(true) } else if state == ToggleState_Off { Some(false) } else { None }
}

fn target(control: &Control, before: bool) -> Snapshot {
    let after = match control { Control::Mute(Some(on)) => *on, _ => !before };
    Snapshot::Toggle { before, after }
}

unsafe fn read(uia: &Uia, window: HWND, control: &Control, channel: Option<&str>) -> Option<(IUIAutomationElement, Snapshot)> {
    let root = uia.a.ElementFromHandle(window).ok()?;
    let id = uia.a.CreatePropertyCondition(UIA_AutomationIdPropertyId, &VARIANT::from(BSTR::from(control.id()))).ok()?;
    let matches = root.FindAll(TreeScope_Descendants, &id).ok()?;
    if matches.Length().ok()? != 1 { return None; }
    let e = matches.GetElement(0).ok()?;
    if !e.CurrentIsEnabled().ok()?.as_bool() || e.CurrentIsOffscreen().ok()?.as_bool() || e.CurrentIsPassword().ok()?.as_bool() {
        return None;
    }
    let snapshot = match control {
        Control::Draft(text, all) => {
            let groups = uia.a.CreatePropertyCondition(UIA_ControlTypePropertyId, &VARIANT::from(UIA_GroupControlTypeId.0)).ok()?;
            let req = uia.a.CreateCacheRequest().ok()?;
            req.AddProperty(UIA_AutomationIdPropertyId).ok()?;
            let rows = root.FindAllBuildCache(TreeScope_Descendants, &groups, &req).ok()?;
            let mut found = false;
            for i in 0..rows.Length().ok()? {
                let id = rows.GetElement(i).ok()?.CachedAutomationId().ok()?.to_string();
                if let Some(rest) = id.strip_prefix("chat-messages-") {
                    if rest.split_once('-')?.0 != channel? { return None; }
                    found = true;
                }
            }
            if !found { return None; }
            draft(&e, text, *all)?
        }
        Control::Leave | Control::SharePicker | Control::ChannelActions => {
            if matches!(control, Control::ChannelActions) && e.CurrentControlType().ok()? != UIA_ButtonControlTypeId { return None; }
            let name = e.CurrentName().ok()?.to_string();
            let _: IUIAutomationInvokePattern = e.GetCurrentPatternAs(UIA_InvokePatternId).ok()?;
            if matches!(control, Control::SharePicker) && !crate::native_ui::voice::can_open(&name) { return None; }
            Snapshot::Invoke { id: control.id(), name }
        }
        _ => target(control, toggle(&e)?),
    };
    Some((e, snapshot))
}

unsafe fn apply(e: &IUIAutomationElement, snapshot: &Snapshot) -> Option<()> {
    match snapshot {
        Snapshot::Invoke { id, name } => {
            let invoke: IUIAutomationInvokePattern = e.GetCurrentPatternAs(UIA_InvokePatternId).ok()?;
            if e.CurrentAutomationId().ok()?.to_string() != *id || e.CurrentName().ok()?.to_string() != *name
                || !e.CurrentIsEnabled().ok()?.as_bool() || e.CurrentIsOffscreen().ok()?.as_bool()
                || (*id == "rtc-stream" && !crate::native_ui::voice::can_open(name))
            {
                return None;
            }
            invoke.Invoke().ok()
        }
        Snapshot::Draft { before, after, .. } => {
            let v: IUIAutomationValuePattern = e.GetCurrentPatternAs(UIA_ValuePatternId).ok()?;
            if v.CurrentValue().ok()?.as_wide().iter().copied().ne(before.encode_utf16()) { return None; }
            v.SetValue(&BSTR::from(after.as_str())).ok()?;
            (v.CurrentValue().ok()?.to_string() == *after).then_some(())
        }
        Snapshot::Toggle { before, after } => {
            if toggle(e)? != *before { return None; }
            if before != after {
                e.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId).ok()?.Toggle().ok()?;
            }
            (toggle(e)? == *after).then_some(())
        }
    }
}

/// Is `b` on the command bar's row: level with its title and within the message box's width?
fn on_bar(title: RECT, composer: RECT, b: RECT) -> bool {
    let mid = (title.top + title.bottom) / 2;
    let reach = composer.bottom - composer.top;
    b.top <= mid && b.bottom >= mid && b.left >= title.right && b.right <= composer.right + reach
}

/// Is `title` the text right above the message box?
fn above(title: RECT, composer: RECT) -> bool {
    let reach = composer.bottom - composer.top;
    title.bottom <= composer.top + reach / 8 && title.bottom > composer.top - reach && title.left < composer.right && title.right > composer.left - reach
}

/// Empties the message box after a plugin's command was taken from it, as Phoenix does for its own.
/// Only while it still holds exactly `line`. With option boxes in it Phoenix ignores a new value, so
/// this presses the Close button of the bar titled `/name`. Call it from a thread of its own.
pub(crate) fn clear_command(name: &str, line: &str) -> bool {
    let Some(window) = foreground() else { return false };
    unsafe {
        let initialized = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        let done = clear(HWND(window as _), name, line).is_some();
        if initialized { windows::Win32::System::Com::CoUninitialize(); }
        done
    }
}

unsafe fn clear(window: HWND, name: &str, line: &str) -> Option<()> {
    let uia = Uia::new().ok()?;
    let root = uia.a.ElementFromHandle(window).ok()?;
    let find = |property, value: VARIANT| {
        let found = root.FindAll(TreeScope_Descendants, &uia.a.CreatePropertyCondition(property, &value).ok()?).ok()?;
        Some((0..found.Length().ok()?).filter_map(|i| found.GetElement(i).ok()).collect::<Vec<_>>())
    };
    let composers = find(UIA_AutomationIdPropertyId, VARIANT::from(BSTR::from("chat-composer")))?;
    let [composer] = composers.as_slice() else { return None };
    let value: IUIAutomationValuePattern = composer.GetCurrentPatternAs(UIA_ValuePatternId).ok()?;
    let holds = || value.CurrentValue().ok().is_some_and(|v| v.to_string().trim() == line.trim());
    if !holds() { return None; }
    let at = composer.CurrentBoundingRectangle().ok()?;
    let title = find(UIA_NamePropertyId, VARIANT::from(BSTR::from(format!("/{name}"))))?
        .iter()
        .filter_map(|e| e.CurrentBoundingRectangle().ok())
        .find(|r| above(*r, at));
    if let Some(title) = title {
        let close = find(UIA_ControlTypePropertyId, VARIANT::from(UIA_ButtonControlTypeId.0))?
            .into_iter()
            .find(|e| e.CurrentBoundingRectangle().is_ok_and(|r| on_bar(title, at, r)))?;
        let press: IUIAutomationInvokePattern = close.GetCurrentPatternAs(UIA_InvokePatternId).ok()?;
        if !holds() { return None; }
        press.Invoke().ok()?;
    } else {
        value.SetValue(&BSTR::new()).ok()?;
    }
    // Phoenix takes the press on its next frame
    for _ in 0..20 {
        if !holds() { return Some(()); }
        std::thread::sleep(Duration::from_millis(10));
    }
    None
}

/// Runs only on the UIA thread, after releasing plugin locks.
pub(super) unsafe fn channel_actions(uia: &Uia, window: HWND, account: u64, channel: &str) -> bool {
    let valid = || foreground() == Some(window.0 as isize) && crate::discord::confirmed() == Some(account) && here().is_some_and(|h| h.0 == channel);
    if !valid() { return false; }
    let Some((button, action)) = read(uia, window, &Control::ChannelActions, None) else { return false };
    valid() && apply(&button, &action).is_some()
}

unsafe fn run(window: HWND, ctx: &Arc<HostCtx>, control: &Control, channel: Option<&str>, valid: impl Fn() -> bool) -> Result<(), Error> {
    if !valid() { return Err(Error::Refused); }
    let uia = Uia::new().map_err(|_| Error::Unsupported)?;
    let (first, snapshot) = read(&uia, window, control, channel).ok_or(Error::Refused)?;
    let (title, body, label, danger): (&str, String, &str, bool) = match (control, &snapshot) {
        (Control::Leave, Snapshot::Invoke { .. }) => (
            "Disconnect from voice?",
            "Disconnect from your current voice channel?".into(),
            "Disconnect",
            true,
        ),
        (Control::SharePicker, Snapshot::Invoke { .. }) => (
            "Open screen picker?",
            "Open Discord’s screen picker? You choose what to share in Discord.".into(),
            "Open picker",
            false,
        ),
        (Control::Draft(text, all), _) => {
            let op = if *all { "Replace the entire draft" } else { "Insert at the caret or replace the selection" };
            (
                if *all { "Replace draft?" } else { "Insert into draft?" },
                draft_preview(op, text),
                if *all { "Replace draft" } else { "Insert text" },
                false,
            )
        }
        (_, Snapshot::Toggle { before, after }) if before == after => return Ok(()),
        (Control::Deafen, Snapshot::Toggle { after, .. }) => if *after {
            ("Deafen yourself?", "Deafen and mute yourself?".into(), "Deafen", false)
        } else {
            ("Undeafen yourself?", "Undeafen? This may turn on your microphone.".into(), "Undeafen", true)
        },
        (_, Snapshot::Toggle { after, .. }) => if *after {
            ("Mute microphone?", "Mute your microphone?".into(), "Mute", false)
        } else {
            ("Unmute microphone?", "Turn on your microphone?".into(), "Unmute", true)
        },
        _ => return Err(Error::Unsupported),
    };
    let guard = crate::plugins::services::review::confirm(ctx, title.into(), body, label, danger)?;
    let approved = guard.wait(Duration::from_secs(60), &valid);
    drop(guard);
    if !approved || !valid() {
        return Err(Error::Refused);
    }
    let (e, current) = read(&uia, window, control, channel).ok_or(Error::Refused)?;
    if current != snapshot || !uia.a.CompareElements(&first, &e).is_ok_and(|same| same.as_bool()) || !valid() {
        return Err(Error::Refused);
    }
    apply(&e, &snapshot).ok_or_else(|| Error::Failed("Discord didn't confirm the change".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_must_still_match() {
        let original = "🙂 café!";
        let s = edit(original.into(), ("🙂 ", "café", "!"), "茶").unwrap();
        assert!(matches!(&s, Snapshot::Draft { after, .. } if after == "🙂 茶!"));
        assert!(edit(original.into(), ("🙂 ", "", "!"), "茶").is_none());
        assert_ne!(s, edit(original.into(), ("🙂 café", "", "!"), "茶").unwrap());
        assert!(edit("".into(), ("", "", ""), &"🙂".repeat(2000)).is_some());
        assert!(edit("".into(), ("", "", ""), &"🙂".repeat(2001)).is_none());
    }

    #[test]
    fn draft_limit_matches_4000_utf16_and_preview_fits_review() {
        assert!(!valid_draft("", false));
        assert!(valid_draft("", true));
        assert!(valid_draft(&"a".repeat(513), false));
        assert!(valid_draft(&"a".repeat(4000), false));
        assert!(!valid_draft(&"a".repeat(4001), false));
        assert!(valid_draft(&"🙂".repeat(2000), false));
        assert!(!valid_draft(&"🙂".repeat(2001), false));
        assert!(!valid_draft("bad\x07control", false));
        assert!(!valid_draft("bidi\u{202e}spoof", false));

        for sample in ["🙂".repeat(2000), "茶".repeat(4000), "a".repeat(4000)] {
            let body = draft_preview("Insert at the caret or replace the selection", &sample);
            assert!(body.len() <= 2048, "preview exceeded review limit: {}", body.len());
            assert!(crate::plugins::services::review::plain(&body));
            assert!(body.contains("4000 UTF-16 units total"));
        }
        let short = draft_preview("Replace the entire draft", "hello");
        assert!(short.ends_with("hello"));
    }

    #[test]
    fn the_command_bars_close_button_is_told_from_its_neighbours() {
        let r = |left, top, w, h| RECT { left, top, right: left + w, bottom: top + h };
        // Measured on 2.0.101989 with `/exportmessages count:25 clipboard:False` typed
        let (composer, title) = (r(-1362, 938, 1005, 70), r(-1420, 902, 150, 25));
        assert!(above(title, composer));
        assert!(on_bar(title, composer, r(-392, 896, 50, 40)));
        assert!(!above(r(-1420, 700, 150, 25), composer), "a message with the same text");
        assert!(!above(r(-1420, 958, 150, 25), composer), "text in the box itself");
        assert!(!on_bar(title, composer, r(-310, 896, 50, 40)), "the member list");
        assert!(!on_bar(title, composer, r(-392, 960, 50, 40)), "the box's own buttons");
    }

    #[test]
    fn mute_is_not_a_toggle() {
        let c = Control::voice("mute\x1f1").unwrap();
        for before in [true, false] { assert_eq!(target(&c, before), Snapshot::Toggle { before, after: true }); }
        assert_eq!(target(&Control::Deafen, true), Snapshot::Toggle { before: true, after: false });
        assert!(Control::voice("mute\x1f1\x1f0").is_none());
        assert_eq!(Control::extension(Action::Voice(Voice::Leave)), Ok(Control::Leave));
        assert_eq!(Control::extension(Action::OpenSharePicker), Ok(Control::SharePicker));
    }

    #[test]
    #[ignore = "opens the disposable WPF fixture in controls.ps1"]
    fn controls_on_desktop() {
        use std::io::{BufRead, BufReader};
        use std::process::{Command, Stdio};
        let mut child = Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", include_str!("controls.ps1")])
            .stdout(Stdio::piped()).spawn().unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).unwrap();
        let w = HWND(line.trim().parse::<isize>().unwrap() as _);
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok().unwrap();
            let uia = Uia::new().unwrap();
            let draft = Control::Draft("test 茶".into(), false);
            assert!(read(&uia, w, &draft, Some("2")).is_none());
            let (e, s) = read(&uia, w, &draft, Some("1")).unwrap();
            apply(&e, &s).unwrap();
            assert!(apply(&e, &s).is_none(), "stale draft was accepted");
            let (e, s) = read(&uia, w, &Control::Draft(String::new(), true), Some("1")).unwrap();
            assert!(matches!(&s, Snapshot::Draft { before, .. } if before == "test 茶"));
            apply(&e, &s).unwrap();
            for on in [true, true, false] {
                let (e, s) = read(&uia, w, &Control::Mute(Some(on)), None).unwrap();
                apply(&e, &s).unwrap();
                assert_eq!(toggle(&e), Some(on));
            }
            for control in [Control::Leave, Control::SharePicker, Control::ChannelActions] {
                let (e, s) = read(&uia, w, &control, None).unwrap();
                apply(&e, &s).unwrap();
                for _ in 0..40 {
                    if !e.CurrentIsEnabled().unwrap().as_bool() { break; }
                    std::thread::sleep(Duration::from_millis(10));
                }
                assert!(apply(&e, &s).is_none() && read(&uia, w, &control, None).is_none());
            }
            drop(uia);
            windows::Win32::System::Com::CoUninitialize();
        }
        child.kill().unwrap();
        child.wait().unwrap();
    }
}
