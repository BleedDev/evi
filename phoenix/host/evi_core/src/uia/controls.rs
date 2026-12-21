//! AccessKit can call back into Phoenix. Never wait for it in a plugin callback.
use super::*;
use crate::host::HostCtx;
use evi_plugin::extensions::{Action, Error, Voice};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use windows::core::HSTRING;
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, MessageBoxW, IDYES, MB_DEFBUTTON2, MB_ICONQUESTION, MB_YESNO,
};

static BUSY: AtomicBool = AtomicBool::new(false);
static LAST: Mutex<Option<Instant>> = Mutex::new(None);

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
impl Drop for Permit {
    fn drop(&mut self) {
        BUSY.store(false, Ordering::Release);
    }
}

fn foreground() -> Option<isize> {
    let h = (*MAIN.lock().ok()?)?;
    (h != 0 && unsafe { GetForegroundWindow() }.0 as isize == h).then_some(h)
}

pub(crate) fn request(ctx: &Arc<HostCtx>, tag: Option<u32>, control: Control) -> Result<(), Error> {
    if let Control::Draft(text, all) = &control {
        if (!all && text.is_empty())
            || text.encode_utf16().count() > 512
            || !crate::plugins::services::review::plain(text)
        {
            return Err(Error::Refused);
        }
    }
    let window = foreground().ok_or(Error::Refused)?;
    let ticket = crate::plugins::services::Ticket::capture(ctx)?;
    let account = crate::discord::confirmed().ok_or(Error::Refused)?;
    let channel = match control {
        Control::Draft(..) => Some(here().ok_or(Error::Refused)?.0),
        _ => None,
    };
    if BUSY.swap(true, Ordering::AcqRel) {
        return Err(Error::Refused);
    }
    let permit = Permit;
    let mut last = LAST.lock().map_err(|_| Error::Refused)?;
    if last.is_some_and(|t| t.elapsed() < Duration::from_secs(5)) {
        return Err(Error::Refused);
    }
    *last = Some(Instant::now());
    drop(last);
    let ctx = ctx.clone();
    std::thread::Builder::new()
        .name("evi controls".into())
        .spawn(move || {
            let valid = || {
                foreground() == Some(window)
                    && crate::discord::confirmed() == Some(account)
                    && ticket.valid(&ctx)
                    && ctx.alive.read().is_ok_and(|alive| *alive)
            };
            let result = unsafe {
                let initialized = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
                let result = run(
                    HWND(window as _),
                    &ctx.id,
                    &control,
                    channel.as_deref(),
                    valid,
                );
                if initialized {
                    windows::Win32::System::Com::CoUninitialize();
                }
                result
            };
            drop(permit);
            if let Some(tag) = tag {
                crate::plugins::services::complete(
                    &ctx,
                    ticket,
                    tag,
                    result.map(|_| serde_json::Value::Null),
                );
            } else if result.is_err() {
                crate::notices::plugin(
                    &ctx.id,
                    "Discord control request cancelled",
                    "",
                    "info",
                    false,
                );
            }
        })
        .map_err(|_| Error::Failed("Couldn't start the control worker".into()))?;
    Ok(())
}

#[derive(Debug, PartialEq)]
enum Snapshot {
    Invoke { id: &'static str, name: String },
    Draft {
        before: String,
        after: String,
        start: usize,
        end: usize,
    },
    Toggle {
        before: bool,
        after: bool,
    },
}

// AccessKit's selection endpoints are text positions, not Rust byte offsets.
fn edit(value: String, parts: (&str, &str, &str), insert: &str) -> Option<Snapshot> {
    let (left, selected, right) = parts;
    if [left, selected, right].concat() != value {
        return None;
    }
    let after = [left, insert, right].concat();
    (after.encode_utf16().count() <= 4000).then_some(Snapshot::Draft {
        before: value,
        after,
        start: left.len(),
        end: left.len() + selected.len(),
    })
}

unsafe fn draft(e: &IUIAutomationElement, insert: &str, all: bool) -> Option<Snapshot> {
    let v: IUIAutomationValuePattern = e.GetCurrentPatternAs(UIA_ValuePatternId).ok()?;
    if v.CurrentIsReadOnly().ok()?.as_bool() {
        return None;
    }
    let value = String::from_utf16(v.CurrentValue().ok()?.as_wide()).ok()?;
    if all || value.is_empty() {
        return edit(value.clone(), ("", &value, ""), insert);
    }
    let t: IUIAutomationTextPattern = e.GetCurrentPatternAs(UIA_TextPatternId).ok()?;
    let ranges = t.GetSelection().ok()?;
    if ranges.Length().ok()? != 1 {
        return None;
    }
    let range = ranges.GetElement(0).ok()?;
    let prefix = t.DocumentRange().ok()?;
    let suffix = prefix.Clone().ok()?;
    prefix
        .MoveEndpointByRange(
            TextPatternRangeEndpoint_End,
            &range,
            TextPatternRangeEndpoint_Start,
        )
        .ok()?;
    suffix
        .MoveEndpointByRange(
            TextPatternRangeEndpoint_Start,
            &range,
            TextPatternRangeEndpoint_End,
        )
        .ok()?;
    let text = |r: &IUIAutomationTextRange| String::from_utf16(r.GetText(-1).ok()?.as_wide()).ok();
    edit(
        value,
        (&text(&prefix)?, &text(&range)?, &text(&suffix)?),
        insert,
    )
}

unsafe fn toggle(e: &IUIAutomationElement) -> Option<bool> {
    let button: IUIAutomationTogglePattern = e.GetCurrentPatternAs(UIA_TogglePatternId).ok()?;
    let state = button.CurrentToggleState().ok()?;
    if state == ToggleState_On {
        Some(true)
    } else if state == ToggleState_Off {
        Some(false)
    } else {
        None
    }
}

fn target(control: &Control, before: bool) -> Snapshot {
    let after = match control {
        Control::Mute(Some(on)) => *on,
        _ => !before,
    };
    Snapshot::Toggle { before, after }
}

unsafe fn read(
    uia: &Uia,
    window: HWND,
    control: &Control,
    channel: Option<&str>,
) -> Option<(IUIAutomationElement, Snapshot)> {
    let root = uia.a.ElementFromHandle(window).ok()?;
    let id = uia
        .a
        .CreatePropertyCondition(
            UIA_AutomationIdPropertyId,
            &VARIANT::from(BSTR::from(control.id())),
        )
        .ok()?;
    let matches = root.FindAll(TreeScope_Descendants, &id).ok()?;
    if matches.Length().ok()? != 1 {
        return None;
    }
    let e = matches.GetElement(0).ok()?;
    if !e.CurrentIsEnabled().ok()?.as_bool()
        || e.CurrentIsOffscreen().ok()?.as_bool()
        || e.CurrentIsPassword().ok()?.as_bool()
    {
        return None;
    }
    let snapshot = match control {
        Control::Draft(text, all) => {
            let groups = uia
                .a
                .CreatePropertyCondition(
                    UIA_ControlTypePropertyId,
                    &VARIANT::from(UIA_GroupControlTypeId.0),
                )
                .ok()?;
            let req = uia.a.CreateCacheRequest().ok()?;
            req.AddProperty(UIA_AutomationIdPropertyId).ok()?;
            let rows = root
                .FindAllBuildCache(TreeScope_Descendants, &groups, &req)
                .ok()?;
            let mut found = false;
            for i in 0..rows.Length().ok()? {
                let id = rows
                    .GetElement(i)
                    .ok()?
                    .CachedAutomationId()
                    .ok()?
                    .to_string();
                if let Some(rest) = id.strip_prefix("chat-messages-") {
                    if rest.split_once('-')?.0 != channel? {
                        return None;
                    }
                    found = true;
                }
            }
            if !found {
                return None;
            }
            draft(&e, text, *all)?
        }
        Control::Leave | Control::SharePicker | Control::ChannelActions => {
            if matches!(control,Control::ChannelActions) && e.CurrentControlType().ok()? != UIA_ButtonControlTypeId {return None;}
            let name=e.CurrentName().ok()?.to_string();
            let _:IUIAutomationInvokePattern=e.GetCurrentPatternAs(UIA_InvokePatternId).ok()?;
            if matches!(control,Control::SharePicker) && !crate::native_ui::voice::can_open(&name){return None;}
            Snapshot::Invoke{id:control.id(),name}
        }
        _ => target(control, toggle(&e)?),
    };
    Some((e, snapshot))
}

unsafe fn apply(e: &IUIAutomationElement, snapshot: &Snapshot) -> Option<()> {
    match snapshot {
        Snapshot::Invoke{id,name}=>{
            let invoke:IUIAutomationInvokePattern=e.GetCurrentPatternAs(UIA_InvokePatternId).ok()?;
            if e.CurrentAutomationId().ok()?.to_string()!=*id || e.CurrentName().ok()?.to_string()!=*name
                || !e.CurrentIsEnabled().ok()?.as_bool() || e.CurrentIsOffscreen().ok()?.as_bool()
                || (*id=="rtc-stream" && !crate::native_ui::voice::can_open(name)) {return None;}
            invoke.Invoke().ok()
        }
        Snapshot::Draft { before, after, .. } => {
            let v: IUIAutomationValuePattern = e.GetCurrentPatternAs(UIA_ValuePatternId).ok()?;
            if v.CurrentValue()
                .ok()?
                .as_wide()
                .iter()
                .copied()
                .ne(before.encode_utf16())
            {
                return None;
            }
            v.SetValue(&BSTR::from(after.as_str())).ok()?;
            (v.CurrentValue().ok()?.to_string() == *after).then_some(())
        }
        Snapshot::Toggle { before, after } => {
            if toggle(e)? != *before {
                return None;
            }
            if before != after {
                let t: IUIAutomationTogglePattern =
                    e.GetCurrentPatternAs(UIA_TogglePatternId).ok()?;
                t.Toggle().ok()?;
            }
            (toggle(e)? == *after).then_some(())
        }
    }
}

/// Runs only on the UIA thread, after releasing plugin locks. Never select
/// an attachment action here. The user makes the next selection in Phoenix.
pub(super) unsafe fn channel_actions(uia:&Uia,window:HWND,account:u64,channel:&str)->bool {
    let valid=||foreground()==Some(window.0 as isize) && crate::discord::confirmed()==Some(account)
        && here().is_some_and(|h|h.0==channel);
    if !valid(){return false;}
    let Some((button,action))=read(uia,window,&Control::ChannelActions,None) else{return false};
    valid()&&apply(&button,&action).is_some()
}

unsafe fn run(
    window: HWND,
    plugin: &str,
    control: &Control,
    channel: Option<&str>,
    valid: impl Fn() -> bool,
) -> Result<(), Error> {
    if !valid() {
        return Err(Error::Refused);
    }
    let uia = Uia::new().map_err(|_| Error::Unsupported)?;
    let (first, snapshot) = read(&uia, window, control, channel).ok_or(Error::Refused)?;
    let question = match (control, &snapshot) {
        (Control::Leave,Snapshot::Invoke{..})=>"Disconnect from your current voice channel?".into(),
        (Control::SharePicker,Snapshot::Invoke{..})=>"Open Discord’s screen picker? You choose what to share in Discord.".into(),
        (Control::Draft(text, all), _) => {
            let op = if *all {
                "Replace the entire draft"
            } else {
                "Insert at the caret or replace the selection"
            };
            format!("{op} in this chat? Nothing will be sent.\n\n{text}")
        }
        (_, Snapshot::Toggle { before, after }) if before == after => return Ok(()),
        (Control::Deafen, Snapshot::Toggle { after, .. }) => if *after {
            "Deafen and mute yourself?"
        } else {
            "Undeafen? This may turn on your microphone."
        }
        .into(),
        (_, Snapshot::Toggle { after, .. }) => if *after {
            "Mute your microphone?"
        } else {
            "Turn on your microphone?"
        }
        .into(),
        _ => return Err(Error::Unsupported),
    };
    if !valid()
        || MessageBoxW(
            window,
            &HSTRING::from(question),
            &HSTRING::from(format!("Evi: {plugin}")),
            MB_YESNO | MB_DEFBUTTON2 | MB_ICONQUESTION,
        ) != IDYES
        || !valid()
    {
        return Err(Error::Refused);
    }
    let (e, current) = read(&uia, window, control, channel).ok_or(Error::Refused)?;
    if current != snapshot
        || !uia
            .a
            .CompareElements(&first, &e)
            .is_ok_and(|same| same.as_bool())
        || !valid()
    {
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
        assert!(matches!(&s, Snapshot::Draft {after,..} if after == "🙂 茶!"));
        assert!(edit(original.into(), ("🙂 ", "", "!"), "茶").is_none());
        assert_ne!(
            s,
            edit(original.into(), ("🙂 café", "", "!"), "茶").unwrap()
        );
        assert!(edit("".into(), ("", "", ""), &"🙂".repeat(2001)).is_none());
    }
    #[test]
    fn mute_is_not_a_toggle() {
        let c = Control::voice("mute\x1f1").unwrap();
        for before in [true, false] {
            assert_eq!(
                target(&c, before),
                Snapshot::Toggle {
                    before,
                    after: true
                }
            );
        }
        assert_eq!(
            target(&Control::Deafen, true),
            Snapshot::Toggle {
                before: true,
                after: false
            }
        );
        assert!(Control::voice("mute\x1f1\x1f0").is_none());
        assert_eq!(
            Control::extension(Action::Voice(Voice::Leave)),Ok(Control::Leave));
        assert_eq!(Control::extension(Action::OpenSharePicker),Ok(Control::SharePicker));
    }
}

#[cfg(test)]
#[test]
#[ignore = "opens the disposable WPF fixture in controls.ps1"]
fn controls_on_desktop() {
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};
    let mut child = Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            include_str!("controls.ps1"),
        ])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let w = HWND(line.trim().parse::<isize>().unwrap() as _);
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok().unwrap();
        let uia = Uia::new().unwrap();
        let draft = Control::Draft("test 茶".into(), false);
        assert!(read(&uia, w, &draft, Some("2")).is_none());
        let (e, s) = read(&uia, w, &draft, Some("1")).unwrap();
        apply(&e, &s).unwrap();
        assert!(apply(&e, &s).is_none(), "stale draft was accepted");
        let replace = Control::Draft(String::new(), true);
        let (e, s) = read(&uia, w, &replace, Some("1")).unwrap();
        assert!(matches!(&s,Snapshot::Draft{before,..} if before=="test 茶"));
        apply(&e, &s).unwrap();
        for on in [true, true, false] {
            let (e, s) = read(&uia, w, &Control::Mute(Some(on)), None).unwrap();
            apply(&e, &s).unwrap();
            assert_eq!(toggle(&e), Some(on));
        }
        for control in [Control::Leave,Control::SharePicker,Control::ChannelActions]{
            let (e,s)=read(&uia,w,&control,None).unwrap();
            apply(&e,&s).unwrap();
            for _ in 0..40 {
                if !e.CurrentIsEnabled().unwrap().as_bool(){break;}
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(apply(&e,&s).is_none());
            assert!(read(&uia,w,&control,None).is_none());
        }
        drop(uia);
        windows::Win32::System::Com::CoUninitialize();
    }
    child.kill().unwrap();
    child.wait().unwrap();
}
