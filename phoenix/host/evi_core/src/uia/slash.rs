//! Local command picker. Phoenix edits its own line; only a confirmed local
//! command is consumed. Never forward ordinary composer text to a plugin.
use super::*;
use crate::{
    paint::Rect,
    plugins::services::{self, LocalCommand},
    ui::{ts, Input, Ui},
};
use evi_plugin::extensions::commands::{Outcome, Shape};
use std::sync::{
    atomic::{AtomicBool, Ordering::Relaxed},
    Arc,
};
use windows::Win32::Foundation::{LRESULT, WPARAM};
use windows::Win32::UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*};

#[derive(PartialEq)]
struct Picker {
    hwnd: isize,
    account: String,
    channel: String,
    composer: RECT,
    line: String,
    commands: Vec<LocalCommand>,
}
#[derive(Default)]
struct State {
    picker: Option<Arc<Picker>>,
    selected: usize,
    pending: Option<(Arc<Picker>, usize, bool)>,
}
static STATE: Mutex<State> = Mutex::new(State {
    picker: None,
    selected: 0,
    pending: None,
});
static CHECK: AtomicBool = AtomicBool::new(false);
// Phoenix handles Tab and Enter in its message loop, before the window
// procedure. Route only picker navigation, on the owning UI thread, while
// this popup is open. Other windows and ordinary typing stay with Phoenix.
struct Navigation(HHOOK);
impl Drop for Navigation {
    fn drop(&mut self) {
        unsafe {
            let _ = UnhookWindowsHookEx(self.0);
        }
    }
}
thread_local! { static NAVIGATION: std::cell::RefCell<Option<Navigation>> = const {std::cell::RefCell::new(None)}; }
unsafe fn navigation(hwnd: Option<HWND>) {
    NAVIGATION.with_borrow_mut(|nav| {
        let Some(hwnd) = hwnd else {
            nav.take();
            return;
        };
        if nav.is_some() {
            return;
        }
        let mut pid = 0;
        let thread = GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if thread != 0 && pid == GetCurrentProcessId() {
            *nav = SetWindowsHookExW(WH_GETMESSAGE, Some(navigate), None, thread)
                .ok()
                .map(Navigation);
        }
    });
}
unsafe extern "system" fn navigate(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && wp.0 == PM_REMOVE.0 as usize && lp.0 != 0 {
        let msg = &mut *(lp.0 as *mut MSG);
        if msg.message == WM_KEYDOWN
            && matches!(
                VIRTUAL_KEY(msg.wParam.0 as u16),
                VK_TAB | VK_RETURN | VK_UP | VK_DOWN
            )
            && GetForegroundWindow() == msg.hwnd
            && navigate_key(msg.hwnd, msg.wParam.0, msg.lParam.0)
        {
            msg.message = WM_NULL;
            msg.wParam = WPARAM(0);
            msg.lParam = LPARAM(0);
        }
    }
    CallNextHookEx(None, code, wp, lp)
}
static INPUT_EPOCH: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1);
static RETRY: Mutex<Option<Instant>> = Mutex::new(None);
pub(crate) const EDIT: u32 = WM_APP + 0x37a;
struct Edit {
    epoch: usize,
    window: isize,
    erase: usize,
    append: String,
}
static EDITING: Mutex<Option<Edit>> = Mutex::new(None);

// Phoenix ignores ValuePattern.SetValue. Queue only backspaces or the rest
// of a validated command name, then wait for the composer to confirm the edit.
pub(crate) unsafe fn edit(hwnd: HWND) -> LRESULT {
    let Some(edit) = EDITING.lock().unwrap().take() else {
        return LRESULT(0);
    };
    if hwnd.0 as isize != edit.window
        || GetForegroundWindow() != hwnd
        || INPUT_EPOCH.load(Relaxed) != edit.epoch
        || [VK_CONTROL, VK_SHIFT, VK_MENU]
            .iter()
            .any(|v| GetKeyState(v.0 as i32) < 0)
    {
        return LRESULT(0);
    }
    for _ in 0..edit.erase {
        if PostMessageW(hwnd, WM_KEYDOWN, WPARAM(VK_BACK.0 as usize), LPARAM(1)).is_err()
            || PostMessageW(
                hwnd,
                WM_KEYUP,
                WPARAM(VK_BACK.0 as usize),
                LPARAM(0xc0000001),
            )
            .is_err()
        {
            return LRESULT(0);
        }
    }
    for byte in edit.append.bytes() {
        if PostMessageW(hwnd, WM_CHAR, WPARAM(byte as usize), LPARAM(1)).is_err() {
            return LRESULT(0);
        }
    }
    LRESULT(1)
}

unsafe fn apply(uia: &Uia, hwnd: HWND, p: &Picker, epoch: usize, next: &str) -> bool {
    if !p.line.is_ascii()
        || p.line.len() > 600
        || !controls::command_at_end(uia, hwnd, &p.channel, &p.line)
    {
        return false;
    }
    let (erase, append) = if next.is_empty() {
        (p.line.len(), String::new())
    } else if let Some(tail) = next.strip_prefix(&p.line) {
        (0, tail.to_owned())
    } else {
        return false;
    };
    if !append
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b' '))
    {
        return false;
    }
    if read_line(uia, hwnd).is_none_or(|(line, _)| line != p.line) {
        return false;
    }
    *EDITING.lock().unwrap() = Some(Edit {
        epoch,
        window: hwnd.0 as isize,
        erase,
        append,
    });
    let mut result = 0;
    let sent = SendMessageTimeoutW(
        hwnd,
        EDIT,
        WPARAM(0),
        LPARAM(0),
        SMTO_ABORTIFHUNG,
        300,
        Some(&mut result),
    );
    EDITING.lock().unwrap().take();
    sent.0 != 0 && result == 1
}

pub(crate) fn window() -> Option<isize> {
    STATE.lock().ok()?.picker.as_ref().map(|p| p.hwnd)
}

fn parts(line: &str) -> Option<(&str, &str)> {
    let text = line.strip_prefix('/')?;
    if text.contains(['\r', '\n']) || text.len() > 2048 {
        return None;
    }
    let (name, args) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
    (!name.is_empty() || text.is_empty()).then_some((name, args.trim_start()))
}
fn matches_name(line: &str, name: &str) -> bool {
    let Some((prefix, _)) = parts(line) else {
        return false;
    };
    if line.len() == prefix.len() + 1 {
        name.starts_with(prefix)
    } else {
        name == prefix
    }
}
fn check() {
    CHECK.store(true, Relaxed);
    wake_gestures();
}

// The native suggestions can take focus for several frames while the
// prefix changes. Continue checking through the last typed character.
fn extend_search(msg: u32, key: usize, ctrl: bool, until: Option<Instant>, now: Instant) -> bool {
    msg == WM_CHAR && (key == b'/' as usize || until.is_some_and(|deadline| now < deadline))
        || msg == WM_KEYDOWN && key == b'V' as usize && ctrl
}

pub(crate) unsafe fn observe(hwnd: HWND, msg: u32, key: usize) {
    if !matches!(
        msg,
        WM_KEYDOWN | WM_CHAR | WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_KILLFOCUS | WM_PASTE | WM_CUT
    ) {
        return;
    }
    INPUT_EPOCH.fetch_add(1, Relaxed);
    let down = |v: VIRTUAL_KEY| GetKeyState(v.0 as i32) < 0;
    let mut retry = RETRY.lock().unwrap();
    if extend_search(msg, key, down(VK_CONTROL), *retry, Instant::now()) {
        *retry = Some(Instant::now() + Duration::from_millis(750));
        check();
    }
    drop(retry);
    if !matches!(
        msg,
        WM_KEYDOWN | WM_CHAR | WM_KILLFOCUS | WM_LBUTTONDOWN | WM_RBUTTONDOWN
    ) {
        return;
    }
    let Ok(mut state) = STATE.lock() else {
        return;
    };
    if state
        .picker
        .as_ref()
        .is_none_or(|p| p.hwnd != hwnd.0 as isize)
    {
        return;
    }
    if matches!(msg, WM_KILLFOCUS | WM_LBUTTONDOWN | WM_RBUTTONDOWN)
        || msg == WM_KEYDOWN && key == VK_ESCAPE.0 as usize
    {
        state.picker = None;
        *RETRY.lock().unwrap() = None;
        CHECK.store(false, Relaxed);
        state.pending = None;
        crate::render::wake();
        return;
    }
    check();
}

unsafe fn navigate_key(hwnd: HWND, key: usize, lp: isize) -> bool {
    if [VK_SHIFT, VK_CONTROL, VK_MENU]
        .iter()
        .any(|v| GetKeyState(v.0 as i32) < 0)
    {
        return false;
    }
    let Ok(mut state) = STATE.lock() else {
        return false;
    };
    let Some(p) = state.picker.clone().filter(|p| p.hwnd == hwnd.0 as isize) else {
        return false;
    };
    let n = p.commands.len();
    match VIRTUAL_KEY(key as u16) {
        VK_UP | VK_DOWN if p.line != "/" => {
            let delta = if key == VK_UP.0 as usize { n - 1 } else { 1 };
            state.selected = (state.selected + delta) % n;
            crate::render::wake();
            true
        }
        VK_TAB | VK_RETURN if p.line != "/" => {
            if lp & (1 << 30) == 0 && state.pending.is_none() {
                state.pending = Some((p, state.selected, key == VK_RETURN.0 as usize));
                check();
            }
            true
        }
        _ => false,
    }
}

unsafe fn composer(uia: &Uia, hwnd: HWND) -> Option<IUIAutomationElement> {
    let focused = uia.a.GetFocusedElement().ok()?;
    if focused.CurrentProcessId().ok()? as u32 != GetCurrentProcessId() {
        return None;
    }
    let e = if focused.CurrentAutomationId().ok()?.to_string() == "chat-composer" {
        focused
    } else {
        // Phoenix moves accessibility focus into its own suggestions until
        // the typed prefix no longer matches a built-in command.
        if focused.CurrentControlType().ok()? != UIA_ListItemControlTypeId {
            return None;
        }
        let root = uia.a.ElementFromHandle(hwnd).ok()?;
        let cond = uia
            .a
            .CreatePropertyCondition(
                UIA_AutomationIdPropertyId,
                &VARIANT::from(BSTR::from("chat-composer")),
            )
            .ok()?;
        let e = root.FindFirst(TreeScope_Descendants, &cond).ok()?;
        let list = focused.CurrentBoundingRectangle().ok()?;
        let field = e.CurrentBoundingRectangle().ok()?;
        if list.bottom > field.top || list.left > field.left || list.right < field.right {
            return None;
        }
        e
    };
    if e.CurrentIsPassword().ok()?.as_bool() || e.CurrentIsOffscreen().ok()?.as_bool() {
        return None;
    }
    Some(e)
}

unsafe fn read_line(uia: &Uia, hwnd: HWND) -> Option<(String, RECT)> {
    let e = composer(uia, hwnd)?;
    let v: IUIAutomationValuePattern = e.GetCurrentPatternAs(UIA_ValuePatternId).ok()?;
    if v.CurrentIsReadOnly().ok()?.as_bool() {
        return None;
    }
    let raw = v.CurrentValue().ok()?;
    if raw.as_wide().first() != Some(&(b'/' as u16)) {
        return None;
    }
    let line = String::from_utf16(raw.as_wide()).ok()?;
    parts(&line)?;
    Some((line, to_client(hwnd, e.CurrentBoundingRectangle().ok()?)))
}
unsafe fn lookup(uia: &Uia, hwnd: HWND) -> Option<Picker> {
    let (line, composer) = read_line(uia, hwnd)?;
    let mut commands = services::local_commands()?;
    commands.retain(|c| matches_name(&line, &c.command.name));
    if commands.is_empty() {
        return None;
    }
    commands.sort_by_key(|c| (c.command.name.len(), c.command.name.clone()));
    Some(Picker {
        hwnd: hwnd.0 as isize,
        account: crate::discord::me()?,
        channel: here()?.0,
        composer,
        line,
        commands,
    })
}

fn arguments(text: &str, shape: &Shape) -> String {
    let Shape::Options(params) = shape else {
        return text.into();
    };
    if text.contains('=') {
        return text.into();
    }
    text.split_whitespace()
        .enumerate()
        .map(|(i, word)| {
            params
                .get(i)
                .map_or_else(|| word.to_owned(), |p| format!("{}={word}", p.name))
        })
        .collect::<Vec<_>>()
        .join(" ")
}
unsafe fn choose(uia: &Uia, hwnd: HWND, p: &Picker, index: usize, submit: bool) {
    let epoch = INPUT_EPOCH.load(Relaxed);
    let Some(selected) = p.commands.get(index) else {
        return;
    };
    let Some((line, _)) = read_line(uia, hwnd) else {
        return;
    };
    let Some((name, args)) = parts(&line) else {
        return;
    };
    if line != p.line {
        return;
    }
    let cmd = &selected.command;
    if !matches_name(&line, &cmd.name)
        || here().is_none_or(|h| h.0 != p.channel)
        || crate::discord::me().as_ref() != Some(&p.account)
    {
        return;
    }
    let run = submit && name == cmd.name;
    let next = if run {
        String::new()
    } else {
        format!("/{} {args}", cmd.name)
    };
    let args = arguments(args, &cmd.shape);
    if run && !services::valid_arguments(cmd, &args) {
        crate::notices::plugin(
            &selected.plugin,
            "Check the command arguments",
            &cmd.description,
            "failure",
            false,
        );
        return;
    }
    if !apply(uia, hwnd, p, epoch, &next) {
        crate::notices::plugin(
            &selected.plugin,
            "Command not run",
            "Check the conversation and move the caret to the end of the command.",
            "failure",
            false,
        );
        return;
    }
    *CONFIRM.lock().unwrap() = Some(Confirmation {
        window: p.hwnd,
        account: p.account.clone(),
        channel: p.channel.clone(),
        command: selected.clone(),
        args,
        next,
        until: Instant::now() + Duration::from_millis(900),
    });
    check();
}

struct Confirmation {
    window: isize,
    account: String,
    channel: String,
    command: LocalCommand,
    args: String,
    next: String,
    until: Instant,
}
static CONFIRM: Mutex<Option<Confirmation>> = Mutex::new(None);

unsafe fn confirm(uia: &Uia, front: Option<HWND>) -> bool {
    let mut guard = CONFIRM.lock().unwrap();
    let Some(c) = guard.as_ref() else {
        return false;
    };
    let Some(hwnd) = front.filter(|h| h.0 as isize == c.window) else {
        guard.take();
        return false;
    };
    let matches = composer(uia, hwnd)
        .and_then(|e| {
            e.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                .ok()
        })
        .and_then(|v| v.CurrentValue().ok())
        .is_some_and(|value| value.as_wide().iter().copied().eq(c.next.encode_utf16()));
    if !matches && Instant::now() < c.until {
        return true;
    }
    let Confirmation {
        command: selected,
        account,
        channel,
        args,
        next,
        ..
    } = guard.take().unwrap();
    drop(guard);
    if !matches {
        crate::notices::plugin(
            &selected.plugin,
            "Command not run",
            "Phoenix didn't confirm the composer change.",
            "failure",
            false,
        );
        return false;
    }
    if !next.is_empty() {
        check();
        return false;
    }
    std::thread::spawn(move || {
        let (text, tone) = match services::run_local(&selected, &args, &channel, &account) {
            Ok(Outcome::Reply(s)) => (s, "info"),
            Ok(Outcome::Draft(s)) => (format!("Draft: {s}"), "info"),
            Err(e) => (e, "failure"),
        };
        crate::notices::plugin(
            &selected.plugin,
            &format!("/{}", selected.command.name),
            &text.chars().take(500).collect::<String>(),
            tone,
            false,
        );
    });
    false
}

pub(super) unsafe fn update(uia: &Uia, front: Option<HWND>) {
    if confirm(uia, front) {
        return;
    }
    let check = CHECK.swap(false, Relaxed)
        || RETRY
            .lock()
            .unwrap()
            .is_some_and(|until| Instant::now() < until);
    let pending = {
        let mut state = STATE.lock().unwrap();
        if !check && state.picker.is_none() && state.pending.is_none() {
            drop(state);
            navigation(None);
            return;
        }
        state.pending.take()
    };
    if let Some((p, i, submit)) = pending {
        if let Some(hwnd) = front.filter(|h| h.0 as isize == p.hwnd) {
            choose(uia, hwnd, &p, i, submit);
        }
    }
    let epoch = INPUT_EPOCH.load(Relaxed);
    let mut next = front.and_then(|h| lookup(uia, h));
    if epoch != INPUT_EPOCH.load(Relaxed) {
        CHECK.store(true, Relaxed);
        return;
    }
    if next.is_some() {
        navigation(front);
        if NAVIGATION.with_borrow(Option::is_none) {
            next = None;
        }
    }
    let mut state = STATE.lock().unwrap();
    if epoch != INPUT_EPOCH.load(Relaxed) {
        return;
    }
    if state.picker.is_some() && next.is_none() && front.is_some() {
        // A transiently busy registry shouldn't close the picker for good.
        *RETRY.lock().unwrap() = Some(Instant::now() + Duration::from_millis(400));
    }
    if state.picker.as_deref() != next.as_ref() {
        state.picker = next.map(Arc::new);
        state.selected = 0;
        drop(state);
        crate::render::wake();
    }
}

pub(crate) fn draw(ui: &Ui, hwnd: isize, scale: f32, input: &Input, rects: &mut Vec<Rect>) -> bool {
    let (p, selected) = {
        let state = STATE.lock().unwrap();
        (state.picker.clone(), state.selected)
    };
    let Some(p) = p.filter(|p| p.hwnd == hwnd) else {
        return false;
    };
    let width = ((p.composer.right - p.composer.left) as f32 / scale).min(580.);
    if width < 180. {
        return false;
    }
    let rows = p.commands.len().min(4);
    let h = rows as f32 * 48. + 36.;
    let area = Rect::new(
        p.composer.left as f32 / scale,
        p.composer.top as f32 / scale - h - 8.,
        width,
        h,
    );
    if area.y < 0. {
        return false;
    }
    rects.push(area);
    ui.p.fill(area, 12., ui.c.popout);
    ui.p.stroke(area, 12., 1., ui.c.popout_border);
    ui.p.text(
        "Evi  ·  Local commands     Click a command to select or run it",
        area.x + 14.,
        area.y + 8.,
        width - 28.,
        &ts(12., 600, ui.c.subtle, 16.),
        false,
    );
    let mut hand = false;
    let start = (selected / rows) * rows;
    for (i, c) in p.commands.iter().enumerate().skip(start).take(rows) {
        let r = Rect::new(
            area.x + 6.,
            area.y + 29. + (i - start) as f32 * 48.,
            width - 12.,
            47.,
        );
        let hover = input.mouse.is_some_and(|(x, y)| r.contains(x, y));
        if hover || i == selected {
            ui.p.fill(r, 7., ui.c.selected);
        }
        ui.p.text(
            &format!("/{}", c.command.name),
            r.x + 8.,
            r.y + 3.,
            r.w - 16.,
            &ts(15., 600, ui.c.strong, 20.),
            false,
        );
        ui.p.text(
            &c.command.description,
            r.x + 8.,
            r.y + 23.,
            r.w - 16.,
            &ts(13., 400, ui.c.subtle, 18.),
            false,
        );
        if hover {
            hand = true;
            if input.released && r.contains(input.press_at.0, input.press_at.1) {
                let mut state = STATE.lock().unwrap();
                if state
                    .picker
                    .as_ref()
                    .is_some_and(|active| Arc::ptr_eq(active, &p))
                {
                    state.pending = Some((p.clone(), i, true));
                    check();
                }
            }
        }
    }
    hand
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn retry_only_while_typing_a_possible_command() {
        let now = Instant::now();
        assert!(!extend_search(WM_CHAR, 101, false, None, now));
        assert!(extend_search(WM_CHAR, 47, false, None, now));
        assert!(extend_search(
            WM_CHAR,
            101,
            false,
            Some(now + Duration::from_millis(10)),
            now
        ));
        assert!(!extend_search(WM_CHAR, 101, false, Some(now), now));
    }
    #[test]
    fn positional_arguments_follow_declared_order() {
        use evi_plugin::extensions::commands::{Kind, Parameter};
        let shape = Shape::Options(
            ["limit", "reverse"]
                .map(|name| Parameter {
                    name: name.into(),
                    description: name.into(),
                    kind: Kind::Boolean,
                    required: false,
                    choices: vec![],
                })
                .to_vec(),
        );
        assert_eq!(arguments("12 false", &shape), "limit=12 reverse=false");
        assert_eq!(arguments("reverse=true", &shape), "reverse=true");
        assert_eq!(arguments("raw text", &Shape::Raw), "raw text");
    }
    #[test]
    fn only_match_a_leading_single_line_command() {
        for line in ["/", "/c", "/count", "/count limit=5"] {
            assert!(matches_name(line, "count"));
        }
        for line in [
            "count",
            "hello /count",
            "/c anything",
            "/countdown",
            "/count\nnext",
            "//count",
            "/ count",
        ] {
            assert!(!matches_name(line, "count"));
        }
    }
}
