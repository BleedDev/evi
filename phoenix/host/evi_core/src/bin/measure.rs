//! measure: waits for Phoenix's settings to open, then prints where its window, page title, close
//! button and content pane are, once per page shown (read-only; no names but the page title's)
use windows::core::{BSTR, VARIANT};
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, RECT};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GetClassNameW, GetClientRect, GetWindow, IsWindowVisible, GW_OWNER};

unsafe extern "system" fn each(h: HWND, lp: LPARAM) -> BOOL {
    let mut cls = [0u16; 64];
    let n = GetClassNameW(h, &mut cls);
    if IsWindowVisible(h).as_bool() && GetWindow(h, GW_OWNER).map_or(true, |o| o.0.is_null()) && String::from_utf16_lossy(&cls[..n.max(0) as usize]) == "Zed::Window" {
        *(lp.0 as *mut Option<HWND>) = Some(h);
        return false.into();
    }
    true.into()
}

unsafe fn look(a: &IUIAutomation, walker: &IUIAutomationTreeWalker, hwnd: HWND, root: &IUIAutomationElement) -> Option<String> {
    let id = |s: &str| a.CreatePropertyCondition(UIA_AutomationIdPropertyId, &VARIANT::from(BSTR::from(s))).ok();
    let win = a.CreatePropertyCondition(UIA_ControlTypePropertyId, &VARIANT::from(UIA_WindowControlTypeId.0)).ok()?;
    let settings = root.FindFirst(TreeScope_Children, &win).ok()?;
    let title = settings.FindFirst(TreeScope_Children, &id("settings-page-title")?).ok()?;
    let close = settings.FindFirst(TreeScope_Children, &id("user-settings-close")?).ok()?;
    let pane = walker.GetNextSiblingElement(&close).ok()?;
    let r = |e: &IUIAutomationElement| e.CurrentBoundingRectangle().ok().map(|r| (r.left, r.top, r.right, r.bottom));
    let mut c = RECT::default();
    let _ = GetClientRect(hwnd, &mut c);
    Some(format!(
        "dpi {} client {}x{} zoom {} | page {:?} | settings {:?} title {:?} close {:?} pane {:?}",
        windows::Win32::UI::HiDpi::GetDpiForWindow(hwnd),
        c.right,
        c.bottom,
        evi_core::paint::appearance().1,
        title.CurrentName().ok()?.to_string(),
        r(&settings)?,
        r(&title)?,
        r(&close)?,
        r(&pane)?
    ))
}

fn main() {
    unsafe {
        let mut hwnd: Option<HWND> = None;
        let _ = EnumWindows(Some(each), LPARAM(&mut hwnd as *mut _ as isize));
        let Some(hwnd) = hwnd else { return println!("no Phoenix window") };
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let a: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).unwrap();
        let walker = a.RawViewWalker().unwrap();
        let root = a.ElementFromHandle(hwnd).unwrap();
        let start = std::time::Instant::now();
        let mut seen: Option<std::time::Instant> = None;
        let mut last = String::new();
        while start.elapsed().as_secs() < 900 && !seen.is_some_and(|t| t.elapsed().as_secs() > 90) {
            std::thread::sleep(std::time::Duration::from_millis(300));
            if let Some(l) = look(&a, &walker, hwnd, &root) {
                if l != last {
                    println!("{l}");
                    last = l;
                    seen.get_or_insert(std::time::Instant::now());
                }
            }
        }
    }
}
