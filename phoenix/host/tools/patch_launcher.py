import os
os.chdir(r'C:/Users/Public/evi-phoenix/launcher/src')

def edit(path, pairs):
    s = open(path, encoding='utf-8').read()
    for a, b in pairs:
        assert a in s, (path, a[:80])
        s = s.replace(a, b, 1)
    open(path, 'w', encoding='utf-8').write(s)

edit('main.rs', [
    ('''    let mut pages: Option<PathBuf> = None;
''', ''),
    ('''            "--pages" => pages = Some(args.next().ok_or("--pages needs a path")?.into()),
''', ''),
    ('''    // Next to the launcher: Evi's settings section (evi_core.dll) and its pages (evi_pages.exe)''',
     '''    // Next to the launcher: Evi inside Phoenix (evi_core.dll: its settings section and pages)'''),
    ('''    let pages = pages.or_else(|| sibling("evi_pages.exe"));
''', ''),
    ('''        if let Err(e) = result {
            // A failed write leaves the original bytes, so Phoenix still starts normally.
            eprintln!("theme not applied, starting Phoenix without it: {e}");
        }
        ResumeThread(pi.hThread);
        println!("started Phoenix (pid {})", pi.dwProcessId);
        if let Some(d) = &dll {
            match load_dll(pi.hProcess, d) {
                Ok(p) => println!("evi: loaded {}", p.display()),
                Err(e) => eprintln!("evi: couldn't load {}: {e}", d.display()),
            }
        }
        if let Some(p) = &pages {
            let mut cmd = std::process::Command::new(p);
            cmd.arg("--pid").arg(pi.dwProcessId.to_string()).arg("--exe").arg(&exe);
            if let Some(tp) = &theme_path {
                cmd.arg("--theme").arg(tp);
            }
            match cmd.spawn() {
                Ok(c) => println!("evi: pages host started (pid {})", c.id()),
                Err(e) => eprintln!("evi: couldn't start {}: {e}", p.display()),
            }
        }''', '''        if let Err(e) = result {
            // A failed write leaves the original bytes, so Phoenix still starts normally.
            eprintln!("theme not applied, starting Phoenix without it: {e}");
        }
        // Evi loads before any of Phoenix's own code runs (an APC on its first thread runs as the
        // loader finishes), so it sees Phoenix set up its windows and can draw in them
        let mut early = false;
        if let Some(d) = &dll {
            match queue_dll(pi.hProcess, pi.hThread, d) {
                Ok(p) => {
                    early = true;
                    println!("evi: loads with Phoenix ({})", p.display());
                }
                Err(e) => eprintln!("evi: can't load early ({e}), loading after start"),
            }
        }
        ResumeThread(pi.hThread);
        println!("started Phoenix (pid {})", pi.dwProcessId);
        if let (Some(d), false) = (&dll, early) {
            match load_dll(pi.hProcess, d) {
                Ok(p) => println!("evi: loaded {} (its pages need Evi to load early)", p.display()),
                Err(e) => eprintln!("evi: couldn't load {}: {e}", d.display()),
            }
        }'''),
    ('''/// Loads Evi's DLL into Phoenix. A loaded DLL locks its file, so a uniquely named copy is
/// loaded, which leaves the original free to rebuild.
unsafe fn load_dll(process: HANDLE, dll: &Path) -> Result<PathBuf, String> {
    use windows::core::s;
    use windows::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
    use windows::Win32::System::Memory::{VirtualAllocEx, MEM_COMMIT, MEM_RESERVE};
    use windows::Win32::System::Threading::{CreateRemoteThread, WaitForSingleObject};

    let stamp''', '''/// Copies Evi's DLL (a loaded DLL locks its file, so a uniquely named copy is loaded, which leaves
/// the original free to rebuild) and writes its path into Phoenix. Returns (copy, remote path,
/// LoadLibraryW).
unsafe fn stage_dll(process: HANDLE, dll: &Path) -> Result<(PathBuf, *mut c_void, unsafe extern "system" fn() -> isize), String> {
    use windows::core::s;
    use windows::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
    use windows::Win32::System::Memory::{VirtualAllocEx, MEM_COMMIT, MEM_RESERVE};

    let stamp'''),
    ('''    let load = GetProcAddress(k32, s!("LoadLibraryW")).ok_or("no LoadLibraryW")?;
    let thread = CreateRemoteThread''', '''    let load = GetProcAddress(k32, s!("LoadLibraryW")).ok_or("no LoadLibraryW")?;
    Ok((copy, mem, load))
}

/// Queues LoadLibraryW on Phoenix's suspended first thread: it runs when the loader is done with
/// Phoenix's imports, before Phoenix's entry point.
unsafe fn queue_dll(process: HANDLE, thread: HANDLE, dll: &Path) -> Result<PathBuf, String> {
    use windows::Win32::System::Threading::QueueUserAPC;
    let (copy, mem, load) = stage_dll(process, dll)?;
    if QueueUserAPC(Some(std::mem::transmute(load)), thread, mem as usize) == 0 {
        return Err("QueueUserAPC failed".into());
    }
    Ok(copy)
}

/// Loads Evi's DLL into a running Phoenix.
unsafe fn load_dll(process: HANDLE, dll: &Path) -> Result<PathBuf, String> {
    use windows::Win32::System::Threading::{CreateRemoteThread, WaitForSingleObject};
    let (copy, mem, load) = stage_dll(process, dll)?;
    let thread = CreateRemoteThread'''),
])
print('launcher patched')
