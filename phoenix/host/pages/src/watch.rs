//! Watches Phoenix's settings through UI Automation (Phoenix exposes its UI through AccessKit):
//! which page is open, and where its content pane is on screen.

use std::sync::mpsc::Sender;
use std::time::Duration;

use windows::core::{BSTR, VARIANT};
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, RECT};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindow, GetWindowThreadProcessId, IsWindowVisible, GW_OWNER,
};

/// Evi's rows, as Phoenix titles their pages, and the page ids Evi's UI uses.
pub const PAGES: [(&str, &str); 4] = [("Plugins", "plugins"), ("Themes", "themes"), ("General", "general"), ("Advanced", "advanced")];

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// Phoenix's main window
    Window(isize),
    /// An Evi page is open; its content pane in screen pixels
    Show { page: &'static str, rect: RECT },
    Hide,
    /// Phoenix closed
    Gone,
}

fn main_window(pid: u32) -> Option<HWND> {
    struct Find {
        pid: u32,
        found: Option<HWND>,
    }
    unsafe extern "system" fn each(hwnd: HWND, lp: LPARAM) -> BOOL {
        let f = &mut *(lp.0 as *mut Find);
        let mut owner = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut owner));
        if owner == f.pid && IsWindowVisible(hwnd).as_bool() && GetWindow(hwnd, GW_OWNER).map_or(true, |o| o.0.is_null()) {
            f.found = Some(hwnd);
            return false.into();
        }
        true.into()
    }
    let mut f = Find { pid, found: None };
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut f as *mut Find as isize));
    }
    f.found
}

fn alive(pid: u32) -> bool {
    use windows::Win32::Foundation::{CloseHandle, WAIT_TIMEOUT};
    use windows::Win32::System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE};
    unsafe {
        match OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            Ok(h) => {
                let r = WaitForSingleObject(h, 0);
                let _ = CloseHandle(h);
                r == WAIT_TIMEOUT
            }
            Err(_) => false,
        }
    }
}

struct Uia {
    a: IUIAutomation,
    title_cond: IUIAutomationCondition,
    close_cond: IUIAutomationCondition,
    window_cond: IUIAutomationCondition,
    walker: IUIAutomationTreeWalker,
}

impl Uia {
    unsafe fn new() -> windows::core::Result<Uia> {
        let a: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)?;
        let id = |s: &str| a.CreatePropertyCondition(UIA_AutomationIdPropertyId, &VARIANT::from(BSTR::from(s)));
        Ok(Uia {
            title_cond: id("settings-page-title")?,
            close_cond: id("user-settings-close")?,
            window_cond: a.CreatePropertyCondition(UIA_ControlTypePropertyId, &VARIANT::from(UIA_WindowControlTypeId.0))?,
            walker: a.RawViewWalker()?,
            a,
        })
    }

    /// The open Evi page and its content pane, if settings is open on one.
    unsafe fn evi_page(&self, hwnd: HWND) -> windows::core::Result<Option<(&'static str, RECT)>> {
        let root = self.a.ElementFromHandle(hwnd)?;
        // Settings is a window inside Phoenix's: search only it, not the whole chat
        let Ok(settings) = root.FindFirst(TreeScope_Children, &self.window_cond) else { return Ok(None) };
        let Ok(title) = settings.FindFirst(TreeScope_Children, &self.title_cond) else { return Ok(None) };
        let name = title.CurrentName()?.to_string();
        let Some(&(_, page)) = PAGES.iter().find(|(n, _)| *n == name) else { return Ok(None) };
        // The content pane comes right after the close button
        let close = settings.FindFirst(TreeScope_Children, &self.close_cond)?;
        let pane = self.walker.GetNextSiblingElement(&close)?;
        let rect = pane.CurrentBoundingRectangle()?;
        if rect.right - rect.left < 100 || rect.bottom - rect.top < 100 {
            return Ok(None);
        }
        Ok(Some((page, rect)))
    }
}

pub fn run(pid: u32, tx: Sender<Event>) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let uia = match unsafe { Uia::new() } {
        Ok(u) => u,
        Err(e) => {
            eprintln!("evi_pages: UI Automation: {e}");
            let _ = tx.send(Event::Gone);
            return;
        }
    };
    let mut window: Option<HWND> = None;
    let mut last: Option<Event> = None;
    loop {
        if !alive(pid) {
            let _ = tx.send(Event::Gone);
            return;
        }
        if window.is_none() {
            window = main_window(pid);
            if let Some(w) = window {
                let _ = tx.send(Event::Window(w.0 as isize));
            }
        }
        let now = match window {
            Some(w) => match unsafe { uia.evi_page(w) } {
                Ok(Some((page, rect))) => Event::Show { page, rect },
                Ok(None) => Event::Hide,
                Err(_) => {
                    // The window may have been replaced
                    window = None;
                    Event::Hide
                }
            },
            None => Event::Hide,
        };
        if last.as_ref() != Some(&now) {
            if tx.send(now.clone()).is_err() {
                return;
            }
            last = Some(now.clone());
        }
        std::thread::sleep(Duration::from_millis(if matches!(now, Event::Show { .. }) { 60 } else { 120 }));
    }
}
