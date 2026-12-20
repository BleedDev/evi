r"""Phoenix's Presents weren't seen: its swap chains aren't the class Evi's are (hooking Evi's vtable
caught nothing). DXGI factories share a vtable, so Evi hooks CreateSwapChainForComposition/ForHwnd on
a factory of its own before Phoenix runs, and hooks Present/Present1 on each swap chain made, keeping
the original per vtable. The chat reader's fallback is 16 ms again until Phoenix's frames are seen."""
import pathlib, sys
base = pathlib.Path(r"C:\Users\Public\evi-phoenix\evi_core\src")
def edit(name, pairs):
    p = base / name
    s = p.read_text(encoding="utf-8")
    for a, b in pairs:
        if s.count(a) != 1:
            sys.exit(f"{name} miss: " + a[:80])
        s = s.replace(a, b)
    p.write_text(s, encoding="utf-8")

edit("comp.rs", [
("""static ORIG_PRESENT: AtomicUsize = AtomicUsize::new(0);
static ORIG_PRESENT1: AtomicUsize = AtomicUsize::new(0);
""", """/// Swap chain vtables hooked: (vtable, original Present, original Present1)
static PRESENT_ORIGS: Mutex<Vec<(usize, usize, usize)>> = Mutex::new(Vec::new());
static ORIG_SC_COMP: AtomicUsize = AtomicUsize::new(0);
static ORIG_SC_HWND: AtomicUsize = AtomicUsize::new(0);

fn present_orig(this: *mut c_void) -> (usize, usize) {
    let vt = unsafe { *(this as *const usize) };
    PRESENT_ORIGS.lock().unwrap().iter().find(|e| e.0 == vt).map_or((0, 0), |e| (e.1, e.2))
}

/// Hooks Present and Present1 on a swap chain's class (once per vtable, each with its own original)
unsafe fn hook_presents(chain: *mut c_void, who: &str) {
    let vtable = *(chain as *const *mut usize);
    let mut g = PRESENT_ORIGS.lock().unwrap();
    if g.iter().any(|e| e.0 == vtable as usize) {
        return;
    }
    let (p8, p22) = (vtable.add(8), vtable.add(22));
    let o8 = match swap_ptr(p8, present as usize) {
        Ok(o) => o,
        Err(e) => return log(&format!("composition: can't hook Present: {e}")),
    };
    let o22 = match swap_ptr(p22, present1 as usize) {
        Ok(o) => o,
        Err(e) => {
            let _ = swap_ptr(p8, o8);
            return log(&format!("composition: can't hook Present1: {e}"));
        }
    };
    g.push((vtable as usize, o8, o22));
    log(&format!("composition: watching {who}'s Presents (swap chain class {:#x})", vtable as usize));
}

type CreateScCompFn = unsafe extern "system" fn(*mut c_void, *mut c_void, *const c_void, *mut c_void, *mut *mut c_void) -> HRESULT;
type CreateScHwndFn = unsafe extern "system" fn(*mut c_void, *mut c_void, HWND, *const c_void, *const c_void, *mut c_void, *mut *mut c_void) -> HRESULT;

unsafe extern "system" fn create_sc_comp(this: *mut c_void, dev: *mut c_void, desc: *const c_void, out: *mut c_void, chain: *mut *mut c_void) -> HRESULT {
    let orig: CreateScCompFn = std::mem::transmute(ORIG_SC_COMP.load(Ordering::SeqCst));
    let hr = orig(this, dev, desc, out, chain);
    if hr.is_ok() && !chain.is_null() && !(*chain).is_null() {
        hook_presents(*chain, "a composition swap chain");
    }
    hr
}

unsafe extern "system" fn create_sc_hwnd(this: *mut c_void, dev: *mut c_void, hwnd: HWND, desc: *const c_void, fs: *const c_void, out: *mut c_void, chain: *mut *mut c_void) -> HRESULT {
    let orig: CreateScHwndFn = std::mem::transmute(ORIG_SC_HWND.load(Ordering::SeqCst));
    let hr = orig(this, dev, hwnd, desc, fs, out, chain);
    if hr.is_ok() && !chain.is_null() && !(*chain).is_null() {
        hook_presents(*chain, "a window swap chain");
    }
    hr
}

/// Before Phoenix makes its swap chains: hook how they're made, on DXGI's factory class
pub unsafe fn hook_factory() {
    match CreateDXGIFactory2::<IDXGIFactory2>(DXGI_CREATE_FACTORY_FLAGS(0)) {
        Ok(f) => {
            // IDXGIFactory2: CreateSwapChainForHwnd is slot 15, CreateSwapChainForComposition 24
            hook_vtable(f.as_raw(), 15, create_sc_hwnd as usize, &ORIG_SC_HWND);
            hook_vtable(f.as_raw(), 24, create_sc_comp as usize, &ORIG_SC_COMP);
            log("composition: watching swap chains being made");
        }
        Err(e) => log(&format!("composition: no DXGI factory: {e}")),
    }
}
"""),
("""unsafe extern "system" fn present(this: *mut c_void, sync: u32, flags: u32) -> HRESULT {
    let orig: unsafe extern "system" fn(*mut c_void, u32, u32) -> HRESULT = std::mem::transmute(ORIG_PRESENT.load(Ordering::SeqCst));""",
"""unsafe extern "system" fn present(this: *mut c_void, sync: u32, flags: u32) -> HRESULT {
    let orig: unsafe extern "system" fn(*mut c_void, u32, u32) -> HRESULT = std::mem::transmute(present_orig(this).0);"""),
("""    let orig: unsafe extern "system" fn(*mut c_void, u32, u32, *const c_void) -> HRESULT = std::mem::transmute(ORIG_PRESENT1.load(Ordering::SeqCst));""",
"""    let orig: unsafe extern "system" fn(*mut c_void, u32, u32, *const c_void) -> HRESULT = std::mem::transmute(present_orig(this).1);"""),
("""    EVI_CHAINS.lock().unwrap().push(swapchain.as_raw() as usize);
    hook_vtable(swapchain.as_raw(), 8, present as usize, &ORIG_PRESENT);
    hook_vtable(swapchain.as_raw(), 22, present1 as usize, &ORIG_PRESENT1);
""", """    EVI_CHAINS.lock().unwrap().push(swapchain.as_raw() as usize);
    hook_presents(swapchain.as_raw(), "Evi");
"""),
("""    log(&format!("composition: watching {hooked} device constructors"));""", """    log(&format!("composition: watching {hooked} device constructors"));
    hook_factory();"""),
])

edit("uia.rs", [
("""if settings { 16 } else if chat_shown { 100 } else { 150 }""",
 """if settings || (chat_shown && crate::scroll::FRAMES.load(std::sync::atomic::Ordering::Relaxed) == 0) { 16 } else if chat_shown { 100 } else { 150 }"""),
])
print("ok")
