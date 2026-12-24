//! Host-owned file save action (`Action::SaveFile`): validates filename, extension, and size,
//! opens Windows' `IFileSaveDialog` on a bounded worker thread,
//! writes atomically, and optionally reveals the saved file in Explorer.

use super::*;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

/// Maximum UTF-8 payload accepted for `Action::SaveFile` (50 MiB).
pub(crate) const MAX_SAVE_BYTES: usize = 50 * 1024 * 1024;
const MAX_NAME_BYTES: usize = 128;
const MAX_EXT_BYTES: usize = 16;

const BLOCKED_EXTENSIONS: &[&str] = &[
    "appx", "bat", "cmd", "com", "cpl", "dll", "exe", "hta", "inf", "jar", "js", "jse", "lnk",
    "msi", "msix", "msp", "pif", "ps1", "psd1", "psm1", "reg", "scf", "scr", "sh", "url", "vbe",
    "vbs", "wsf", "wsh",
];

const RESERVED_NAMES: &[&str] = &[
    "aux", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8", "com9", "con", "lpt1",
    "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9", "nul", "prn",
];

static SAVING: AtomicBool = AtomicBool::new(false);
static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

struct Permit;
impl Drop for Permit {
    fn drop(&mut self) {
        SAVING.store(false, Ordering::Release);
    }
}

/// Validates and normalizes an ASCII alphanumeric file extension (no leading dot, no executables).
pub(crate) fn sanitize_extension(ext: &str) -> Result<String, Error> {
    if ext.is_empty() || ext.len() > MAX_EXT_BYTES || !ext.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(Error::Invalid("invalid file extension".into()));
    }
    let lower = ext.to_ascii_lowercase();
    if BLOCKED_EXTENSIONS.contains(&lower.as_str()) {
        return Err(Error::Refused);
    }
    Ok(lower)
}

/// Validates a default save filename and ensures it ends with `.{ext}`.
pub(crate) fn sanitize_filename(name: &str, ext: &str) -> Result<String, Error> {
    let ext = sanitize_extension(ext)?;
    if name.is_empty()
        || name.trim().is_empty()
        || name.len() > MAX_NAME_BYTES
        || name != name.trim()
        || name.starts_with('.')
        || name.ends_with('.')
        || name.contains("..")
        || !review::plain(name)
        || name.chars().any(|c| {
            c == '\0' || c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
        })
    {
        return Err(Error::Invalid("invalid save filename".into()));
    }
    let stem = name.split('.').next().unwrap_or(name).to_ascii_lowercase();
    if RESERVED_NAMES.contains(&stem.as_str()) {
        return Err(Error::Invalid("reserved Windows filename".into()));
    }
    let suffix = format!(".{ext}");
    // `get`: that far from the end can be inside a letter of a name that isn't English
    let ends = name.len().checked_sub(suffix.len()).filter(|at| *at > 0).and_then(|at| name.get(at..)).is_some_and(|end| end.eq_ignore_ascii_case(&suffix));
    let suggested = if ends {
        name.to_string()
    } else {
        format!("{name}.{ext}")
    };
    Ok(suggested)
}

/// Validates all inputs for `Action::SaveFile`, returning `(suggested_filename, normalized_ext)`.
pub(crate) fn validate_request(default_name: &str, extension: &str, content: &str) -> Result<(String, String), Error> {
    if content.len() > MAX_SAVE_BYTES {
        return Err(Error::Invalid("file content exceeds 50 MiB limit".into()));
    }
    let ext = sanitize_extension(extension)?;
    let suggested = sanitize_filename(default_name, &ext)?;
    Ok((suggested, ext))
}

fn validate_chosen_path(path: &Path, ext: &str) -> Result<(), Error> {
    let raw = path.to_string_lossy();
    if !path.is_absolute() || raw.is_empty() || raw.starts_with("\\\\") || raw.contains('\0') {
        return Err(Error::Refused);
    }
    if !path.extension().is_some_and(|s| s.eq_ignore_ascii_case(ext)) {
        return Err(Error::Refused);
    }
    Ok(())
}

fn pick_save_path(owner: isize, plugin_id: &str, suggested: &str, ext: &str) -> Result<PathBuf, Error> {
    use windows::core::{HSTRING, Interface, PCWSTR};
    use windows::Win32::Foundation::{ERROR_CANCELLED, HANDLE, HWND};
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
    };
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::{
        FileSaveDialog, IFileDialog, IFileSaveDialog, IShellItem, SHGetKnownFolderItem,
        FOLDERID_Documents, FOS_FORCEFILESYSTEM, FOS_OVERWRITEPROMPT, FOS_PATHMUSTEXIST,
        KF_FLAG_DEFAULT, SIGDN_FILESYSPATH,
    };

    struct Apartment(bool);
    impl Drop for Apartment {
        fn drop(&mut self) {
            if self.0 {
                unsafe { CoUninitialize() };
            }
        }
    }

    unsafe {
        let init = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        let _apartment = Apartment(init.is_ok());
        let dialog: IFileDialog = CoCreateInstance::<_, IFileSaveDialog>(&FileSaveDialog, None, CLSCTX_INPROC_SERVER)
            .map_err(|_| Error::Failed("Couldn't open Windows save dialog".into()))?
            .cast()
            .map_err(|_| Error::Failed("Couldn't initialize Windows save dialog".into()))?;

        let title = if plugin_id.is_empty() {
            "Save file".to_string()
        } else {
            format!("Save file ({plugin_id})")
        };
        let filter_name = HSTRING::from(format!("{} files (*.{ext})", ext.to_ascii_uppercase()));
        let filter_spec = HSTRING::from(format!("*.{ext}"));
        let spec = [COMDLG_FILTERSPEC {
            pszName: PCWSTR(filter_name.as_ptr()),
            pszSpec: PCWSTR(filter_spec.as_ptr()),
        }];

        let _ = dialog.SetTitle(&HSTRING::from(title));
        dialog.SetFileTypes(&spec).map_err(|_| Error::Refused)?;
        let _ = dialog.SetFileTypeIndex(1);
        dialog.SetDefaultExtension(&HSTRING::from(ext)).map_err(|_| Error::Refused)?;
        dialog.SetFileName(&HSTRING::from(suggested)).map_err(|_| Error::Refused)?;
        if let Ok(docs) = SHGetKnownFolderItem::<_, IShellItem>(&FOLDERID_Documents, KF_FLAG_DEFAULT, HANDLE::default()) {
            let _ = dialog.SetFolder(&docs);
        }
        let options = dialog.GetOptions().map_err(|_| Error::Refused)?;
        dialog
            .SetOptions(options | FOS_FORCEFILESYSTEM | FOS_OVERWRITEPROMPT | FOS_PATHMUSTEXIST)
            .map_err(|_| Error::Refused)?;

        if let Err(err) = dialog.Show(HWND(owner as _)) {
            if err.code() == ERROR_CANCELLED.to_hresult() {
                return Err(Error::Refused);
            }
            return Err(Error::Failed(err.message().to_string()));
        }
        let item = dialog.GetResult().map_err(|_| Error::Refused)?;
        let raw = item.GetDisplayName(SIGDN_FILESYSPATH).map_err(|_| Error::Refused)?;
        let path = raw.to_string();
        CoTaskMemFree(Some(raw.0.cast()));
        path.map(PathBuf::from).map_err(|_| Error::Refused)
    }
}

fn write_atomic(path: &Path, content: &str) -> Result<(), Error> {
    let parent = path.parent().ok_or(Error::Refused)?;
    let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("file");
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = parent.join(format!(".{name}.evi-tmp-{}-{seq}", std::process::id()));
    let write_res = (|| -> std::io::Result<()> {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(content.as_bytes())?;
        f.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = std::fs::remove_file(&tmp);
        return Err(Error::Failed(format!("Couldn't write file: {err}")));
    }
    if let Err(err) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(Error::Failed(format!("Couldn't replace file: {err}")));
    }
    Ok(())
}

fn reveal_in_explorer(path: &Path) {
    use windows::core::{HSTRING, PCWSTR};
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let raw = path.to_string_lossy();
    if !path.is_absolute() || raw.starts_with("\\\\") || raw.contains('"') || raw.contains('\0') {
        return;
    }
    let arg = format!("/select,\"{raw}\"");
    unsafe {
        let _ = ShellExecuteW(
            None,
            &HSTRING::from("open"),
            &HSTRING::from("explorer.exe"),
            &HSTRING::from(arg),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

/// Queues a host-owned `Action::SaveFile` request on a bounded worker thread.
/// Completes via `services::complete` with `json!({ "path": ... })` or `Error::Refused`.
pub(crate) fn save(
    ctx: &Arc<HostCtx>,
    tag: u32,
    default_name: String,
    extension: String,
    content: String,
    reveal: bool,
) -> Result<(), Error> {
    let (suggested, ext) = validate_request(&default_name, &extension, &content)?;
    let owner = crate::pages::MAIN.lock().map_err(|_| Error::Refused)?.ok_or(Error::Refused)?;
    if owner == 0 || unsafe { GetForegroundWindow() }.0 as isize != owner {
        return Err(Error::Refused);
    }
    let ticket = Ticket::capture(ctx)?;
    let account = crate::discord::confirmed().ok_or(Error::Refused)?;
    if SAVING.swap(true, Ordering::AcqRel) {
        return Err(Error::Refused);
    }
    let permit = Permit;
    let worker_ctx = ctx.clone();
    std::thread::Builder::new()
        .name("evi save file".into())
        .spawn(move || {
            let _permit = permit;
            let result = (|| -> Result<Value, Error> {
                let path = pick_save_path(owner, &worker_ctx.id, &suggested, &ext)?;
                let still_valid = ticket.valid(&worker_ctx)
                    && crate::discord::confirmed() == Some(account)
                    && worker_ctx.alive.read().is_ok_and(|alive| *alive);
                if !still_valid {
                    return Err(Error::Refused);
                }
                validate_chosen_path(&path, &ext)?;
                write_atomic(&path, &content)?;
                if reveal {
                    reveal_in_explorer(&path);
                }
                Ok(json!({ "path": path.to_string_lossy() }))
            })();
            complete(&worker_ctx, ticket, tag, result);
        })
        .map_err(|_| Error::Failed("Couldn't start file save worker".into()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_in_any_language_get_their_ending_once() {
        for name in ["\u{65b0}\u{5efa}\u{6587}\u{4ef6}\u{5939}", "\u{c0c8} \u{d3f4}\u{b354}", "\u{1f319}", "\u{1f319}\u{fe0f}", "\u{e9}t\u{e9}"] {
            for ext in ["txt", "json", "md"] {
                let whole = format!("{name}.{ext}");
                assert_eq!(sanitize_filename(name, ext).unwrap(), whole);
                assert_eq!(sanitize_filename(&whole, ext).unwrap(), whole);
            }
        }
    }

    #[test]
    fn extension_sanitization_allows_data_and_blocks_executables() {
        for ok in ["txt", "JSON", "md", "html", "csv", "css", "log", "lrc", "jsonl"] {
            assert_eq!(sanitize_extension(ok).unwrap(), ok.to_ascii_lowercase());
        }
        for bad in ["", ".txt", "txt;exe", "*.txt", "a/b", "a\\b", "a\0b", "abcdefghijklmnopq"] {
            assert!(matches!(sanitize_extension(bad), Err(Error::Invalid(_))), "{bad}");
        }
        for blocked in ["exe", "EXE", "bat", "cmd", "ps1", "dll", "lnk", "vbs", "js", "msi"] {
            assert_eq!(sanitize_extension(blocked), Err(Error::Refused), "{blocked}");
        }
    }

    #[test]
    fn filename_sanitization_rejects_traversal_reserved_and_control_chars() {
        assert_eq!(sanitize_filename("export", "json").unwrap(), "export.json");
        assert_eq!(sanitize_filename("export.json", "json").unwrap(), "export.json");
        assert_eq!(sanitize_filename("my-chat_2026.JSON", "json").unwrap(), "my-chat_2026.JSON");
        assert_eq!(sanitize_filename("notes.v2", "txt").unwrap(), "notes.v2.txt");

        let long_name = "a".repeat(MAX_NAME_BYTES + 1);
        for bad in [
            "",
            "   ",
            " leading",
            "trailing ",
            ".",
            "..",
            "../secret",
            "a..b",
            ".hidden",
            "trailing.",
            "dir/file",
            "dir\\file",
            "c:file",
            "a*b",
            "a?b",
            "a\"b",
            "a<b",
            "a>b",
            "a|b",
            "a\0b",
            "a\nb",
            "bidi\u{202e}txt",
            "CON",
            "con.txt",
            "NUL",
            "COM1.json",
            "lpt9",
            long_name.as_str(),
        ] {
            assert!(sanitize_filename(bad, "txt").is_err(), "expected rejection for {bad:?}");
        }
    }

    #[test]
    fn size_and_chosen_path_validation() {
        assert!(validate_request("ok", "txt", "hello").is_ok());
        assert!(validate_request("ok", "txt", "").is_ok());
        assert_eq!(
            validate_request("ok", "txt", &"x".repeat(MAX_SAVE_BYTES + 1)),
            Err(Error::Invalid("file content exceeds 50 MiB limit".into()))
        );

        assert!(validate_chosen_path(Path::new(r"C:\Users\Test\export.json"), "json").is_ok());
        assert!(validate_chosen_path(Path::new(r"C:\Users\Test\export.JSON"), "json").is_ok());
        assert_eq!(validate_chosen_path(Path::new("relative.json"), "json"), Err(Error::Refused));
        assert_eq!(validate_chosen_path(Path::new(r"\\server\share\export.json"), "json"), Err(Error::Refused));
        assert_eq!(validate_chosen_path(Path::new(r"C:\Users\Test\export.exe"), "json"), Err(Error::Refused));
    }

    #[test]
    fn atomic_write_creates_overwrites_and_leaves_no_temp_files() {
        let dir = std::env::temp_dir().join(format!("evi-files-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("export.txt");

        write_atomic(&target, "first version").unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "first version");

        write_atomic(&target, "second version").unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "second version");

        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".evi-tmp-"))
            .collect();
        assert!(leftovers.is_empty(), "temp files left behind: {leftovers:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
