//! Probe: can Evi add its own DirectComposition layer above Phoenix's content?
use std::ffi::c_void;
use std::io::Write;

use windows::core::Interface;
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, HMODULE};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::WindowsAndMessaging::*;

fn log(s: &str) {
    let p = std::env::temp_dir().join("evi_dcomp_probe.log");
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
        let _ = writeln!(f, "{s}");
    }
}

fn main_window() -> Option<HWND> {
    unsafe extern "system" fn each(h: HWND, lp: LPARAM) -> BOOL {
        let mut pid = 0;
        GetWindowThreadProcessId(h, Some(&mut pid));
        let mut cls = [0u16; 64];
        let n = GetClassNameW(h, &mut cls);
        if pid == GetCurrentProcessId() && IsWindowVisible(h).as_bool() && String::from_utf16_lossy(&cls[..n as usize]) == "Zed::Window" {
            *(lp.0 as *mut Option<HWND>) = Some(h);
            return false.into();
        }
        true.into()
    }
    let mut out = None;
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut out as *mut _ as isize));
    }
    out
}

unsafe fn probe() -> windows::core::Result<()> {
    let hwnd = main_window().ok_or_else(|| windows::core::Error::from_win32())?;
    log(&format!("window {:?}", hwnd.0));
    let mut dev = None;
    D3D11CreateDevice(None, D3D_DRIVER_TYPE_HARDWARE, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut dev), None, None)?;
    let dev = dev.unwrap();
    let dxgi: IDXGIDevice = dev.cast()?;
    let dcomp: IDCompositionDevice = DCompositionCreateDevice(&dxgi)?;
    let mut target = None;
    for topmost in [true, false] {
        match dcomp.CreateTargetForHwnd(hwnd, topmost) {
            Ok(t) => {
                log(&format!("CreateTargetForHwnd(topmost={topmost}) OK"));
                target = Some((t, topmost));
                break;
            }
            Err(e) => log(&format!("CreateTargetForHwnd(topmost={topmost}) failed: {e}")),
        }
    }
    let Some((target, topmost)) = target else { return Ok(()) };
    let factory: IDXGIFactory2 = dxgi.GetAdapter()?.GetParent()?;
    let desc = DXGI_SWAP_CHAIN_DESC1 {
        Width: 480,
        Height: 160,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
        BufferCount: 2,
        SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
        AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
        ..Default::default()
    };
    let sc = factory.CreateSwapChainForComposition(&dev, &desc, None)?;
    let buf: ID3D11Texture2D = sc.GetBuffer(0)?;
    let mut rtv = None;
    dev.CreateRenderTargetView(&buf, None, Some(&mut rtv))?;
    let ctx = dev.GetImmediateContext()?;
    ctx.ClearRenderTargetView(rtv.as_ref().unwrap(), &[0.9, 0.1, 0.6, 1.0]);
    sc.Present(1, DXGI_PRESENT(0)).ok()?;
    let visual = dcomp.CreateVisual()?;
    visual.SetContent(&sc)?;
    visual.SetOffsetX2(900.0)?;
    visual.SetOffsetY2(400.0)?;
    target.SetRoot(&visual)?;
    dcomp.Commit()?;
    log(&format!("magenta 480x160 at (900,400) shown via topmost={topmost} target for 20 s"));
    std::thread::sleep(std::time::Duration::from_secs(20));
    target.SetRoot(None)?;
    dcomp.Commit()?;
    log("removed");
    Ok(())
}

#[no_mangle]
#[allow(non_snake_case)]
extern "system" fn DllMain(_h: *mut c_void, reason: u32, _r: *mut c_void) -> i32 {
    if reason == 1 {
        std::thread::spawn(|| {
            if let Err(e) = unsafe { probe() } {
                log(&format!("probe failed: {e}"));
            }
        });
    }
    1
}
