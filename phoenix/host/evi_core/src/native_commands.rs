//! The built-in command catalogue used by Phoenix's own composer. There is no
//! second popup: Phoenix owns the query, sorting, option fields and selection.
use crate::{log, plugins::services, scan::Image};
use evi_plugin::extensions::commands::{Command, Kind, Outcome, Shape};
use retour::GenericDetour;
use std::{
    collections::HashSet,
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex, OnceLock,
    },
};

// Windows x64 stable 2.0.101989. Builtins are a slice of 88-byte records.
// The collector passes each record through Phoenix's channel filter, translator
// and option builder. Only the first two words of the iterator are the slice.
const TABLE: usize = 0x17f6_47a8;
const COLLECT: usize = 0x0bf1_3460;
const BUILTINS: usize = 17;
const LIMIT: usize = 32;
const FIRST_ID: usize = 200;
const KEY: &str = "EVI_LOCAL_COMMAND_DESCRIPTION";
type Descriptor = [usize; 11];
type Iter = [usize; 2];
type Collect = unsafe extern "C" fn(*mut usize, *mut Iter) -> *mut usize;
static HOOK: OnceLock<GenericDetour<Collect>> = OnceLock::new();
static START: OnceLock<usize> = OnceLock::new();
static SEEN: AtomicBool = AtomicBool::new(false);
// Keep the slot reserved after unload. A stale completion must neither send
// the user's line as text nor execute a different command in the same slot.
static SLOTS: Mutex<Vec<services::LocalCommand>> = Mutex::new(Vec::new());
const SUBMIT: usize = 0x0614_0bfa;
const CLASSIFY: usize = 0x1121_4a08;
type Classify = unsafe extern "C" fn(*mut usize, *const u8, u64, *const u8, usize) -> *mut usize;
static ORIGINAL: OnceLock<Classify> = OnceLock::new();

fn arguments(command: &Command, text: &str) -> Option<String> {
    if text.len() > 2048 || text.contains(['\r', '\n']) {
        return None;
    }
    if command.shape == Shape::Raw {
        return Some(
            text.strip_prefix("input:")
                .map(str::trim_start)
                .unwrap_or(text)
                .into(),
        );
    }
    let Shape::Options(params) = &command.shape else {
        return None;
    };
    if services::valid_arguments(command, text) {
        return Some(text.into());
    }
    let mut fields = Vec::new();
    let mut words = text.split_whitespace();
    while let Some(word) = words.next() {
        let named = word
            .split_once([':', '='])
            .filter(|(key, _)| params.iter().any(|p| p.name == *key));
        let (key, value) = match named {
            Some((key, "")) => (key, words.next()?),
            Some(pair) => pair,
            None => (params.get(fields.len())?.name.as_str(), word),
        };
        fields.push(format!("{key}={value}"));
    }
    let text = fields.join(" ");
    services::valid_arguments(command, &text).then_some(text)
}

fn reserve(c: &services::LocalCommand) -> Option<usize> {
    let mut slots = SLOTS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(index) = slots
        .iter()
        .position(|old| old.command.name == c.command.name)
    {
        if slots[index].plugin != c.plugin || slots[index].command != c.command {
            return None;
        }
        slots[index] = c.clone();
        return Some(FIRST_ID + index);
    }
    if slots.len() == LIMIT {
        return None;
    }
    slots.push(c.clone());
    Some(FIRST_ID + slots.len() - 1)
}

fn local(line: &str) -> Option<(services::LocalCommand, &str)> {
    let rest = line.strip_prefix('/')?;
    let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
    let (name, tail) = rest.split_at(end);
    let tail = tail.strip_prefix(' ').unwrap_or(tail);
    let slots = SLOTS.lock().unwrap_or_else(|e| e.into_inner());
    slots
        .iter()
        .find(|s| s.command.name == name)
        .cloned()
        .map(|c| (c, tail))
}

fn dispatch(selected: services::LocalCommand, channel: u64, text: &str) {
    let cmd = &selected.command;
    let Some(args) = arguments(cmd, text) else {
        crate::notices::plugin(
            &selected.plugin,
            "Check the command arguments",
            &cmd.description,
            "failure",
            false,
        );
        return;
    };
    let Some(account) = crate::discord::confirmed() else {
        return;
    };
    let _ = std::thread::Builder::new()
        .name("evi-command".into())
        .spawn(move || {
            let (msg, tone) =
                match services::run_local(&selected, &args, &channel.to_string(), account) {
                    Ok(Outcome::Reply(msg)) => (msg, "info"),
                    Ok(Outcome::Draft(msg)) => (format!("Draft: {msg}"), "info"),
                    Err(e) => (e, "failure"),
                };
            if !selected.current() {
                return;
            }
            crate::notices::plugin(
                &selected.plugin,
                &format!("/{}", selected.command.name),
                &msg.chars().take(500).collect::<String>(),
                tone,
                false,
            );
        });
}

// Only the submit call in pane_submit.rs, not the classifier's other caller.
// Variant 3 jumps straight to cleanup and has no payload or drop glue.
unsafe extern "C" fn classify(
    out: *mut usize,
    client: *const u8,
    channel: u64,
    data: *const u8,
    len: usize,
) -> *mut usize {
    if len > 1 && len <= isize::MAX as usize && !data.is_null() && *data == b'/' {
        if let Ok(line) = std::str::from_utf8(std::slice::from_raw_parts(data, len)) {
            if let Some((selected, tail)) = local(line) {
                out.write(3);
                dispatch(selected, channel, tail);
                return out;
            }
        }
    }
    ORIGINAL.get().unwrap()(out, client, channel, data, len)
}

fn fields(name: &str, description: &str, flags: usize) -> Descriptor {
    [
        0,
        0,
        0,
        0,
        name.as_ptr() as usize,
        name.len(),
        KEY.as_ptr() as usize,
        KEY.len(),
        description.as_ptr() as usize,
        description.len(),
        flags,
    ]
}
fn options(command: &Command) -> Option<Vec<Descriptor>> {
    if command.shape == Shape::Raw {
        return Some(vec![fields("input", &command.description, 3 << 32)]);
    }
    let Shape::Options(parameters) = &command.shape else {
        return None;
    };
    parameters
        .iter()
        .map(|param| {
            if !param.choices.is_empty() {
                return None;
            }
            let kind: usize = match param.kind {
                Kind::Text {
                    autocomplete: false,
                    ..
                } => 3,
                Kind::Integer { .. } => 4,
                Kind::Boolean => 5,
                _ => return None,
            };
            let mut row = fields(
                &param.name,
                &param.description,
                (kind << 32) | if param.required { 0x101 } else { 0 },
            );
            // Phoenix's bounded integer options store a pair of doubles.
            // The SDK still checks the exact integer limits at submission.
            if let Kind::Integer {
                min: Some(lo),
                max: Some(hi),
            } = param.kind
            {
                if lo.unsigned_abs().max(hi.unsigned_abs()) <= 1 << 53 {
                    row[0] = 1;
                    row[1] = (lo as f64).to_bits() as usize;
                    row[2] = (hi as f64).to_bits() as usize;
                }
            }
            Some(row)
        })
        .collect()
}
fn descriptor(command: &Command, id: usize, options: &[Descriptor]) -> Descriptor {
    [
        0,
        0,
        command.name.as_ptr() as usize,
        command.name.len(),
        KEY.as_ptr() as usize,
        KEY.len(),
        command.description.as_ptr() as usize,
        command.description.len(),
        options.as_ptr() as usize,
        options.len(),
        (id << 8) | 1,
    ]
}

// Phoenix copies the strings and constructs its own owned command records
// synchronously. The temporary descriptors are never stored in its state.
unsafe extern "C" fn collect(out: *mut usize, iter: *mut Iter) -> *mut usize {
    let original = HOOK.get().unwrap();
    let start = *START.get().unwrap();
    let end = start + BUILTINS * size_of::<Descriptor>();
    if iter.is_null() || (*iter)[0] != start || (*iter)[1] != end {
        return original.call(out, iter);
    }
    let Some(commands) = services::local_commands() else {
        return original.call(out, iter);
    };
    if commands.is_empty() {
        return original.call(out, iter);
    }
    let native = std::slice::from_raw_parts(start as *const Descriptor, BUILTINS);
    let mut names = HashSet::new();
    for item in native {
        names.insert(std::slice::from_raw_parts(item[2] as *const u8, item[3]));
    }
    let mut entries = native.to_vec();
    let mut args = Vec::new();
    for c in &commands {
        if !names.insert(c.command.name.as_bytes()) {
            continue;
        }
        let Some(params) = options(&c.command) else {
            continue;
        };
        let Some(id) = reserve(c) else { continue };
        entries.push(descriptor(&c.command, id, &params));
        args.push(params);
    }
    if !args.is_empty() && !SEEN.swap(true, Ordering::Relaxed) {
        log(&format!(
            "commands: Phoenix built {} plugin commands",
            args.len()
        ));
    }
    // Keep the rest of the iterator (including its channel filter) intact.
    let first = entries.as_ptr() as usize;
    iter.write([first, first + entries.len() * size_of::<Descriptor>()]);
    let result = original.call(out, iter);
    iter.write([end, end]);
    result
}

pub(crate) unsafe fn install(img: &Image) -> Result<(), String> {
    if img.id != 0x12b9_0a00_ca39_6af2 {
        return Err("unrecognized Phoenix command layout".into());
    }
    let table = img.base + TABLE;
    let target = img.base + COLLECT;
    for (rva, bytes) in [
        (
            COLLECT,
            &[
                0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48, 0x81,
                0xec, 0xa8, 1, 0, 0,
            ][..],
        ),
        (SUBMIT - 3, &[0x4d, 0x89, 0xe0, 0xe8, 9, 0x3e, 0x0d, 0x0b]),
        (
            CLASSIFY,
            &[
                0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x58,
            ],
        ),
        (
            0x0614_0e99,
            &[
                0x48, 0x8d, 0x48, 0xfd, 0x48, 0x83, 0xf9, 4, 0x0f, 0x82, 0x89, 0,
            ],
        ),
        (
            0x0614_0f46,
            &[
                0x48, 0x8d, 0x0d, 0x0f, 0xa8, 0x7f, 0xe, 0x48, 0x63, 0x14, 0x91, 0x48, 1, 0xca,
            ],
        ),
        (0x0614_12fb, &[0x83, 0xbd, 0xd0, 0, 0, 0, 9, 0x75, 0x16]),
        (0x0bf1_3504, &[0x49, 0x83, 0xc4, 0x58]),
        (0x0bf1_3545, &[0xe8, 0xe6, 0x88, 0xc8, 0]),
        (0x0bf1_35dd, &[0xe8, 0x3e, 0xb6, 0xd9, 0xff]),
        (
            0x0cb9_bfce,
            &[0x44, 0x0f, 0xb6, 0x6f, 0x51, 0x49, 0x83, 0xfd, 0x0f],
        ),
    ] {
        let at = img.base + rva;
        if at < img.text.0
            || at + bytes.len() > img.text.0 + img.text.1
            || std::slice::from_raw_parts(at as *const u8, bytes.len()) != bytes
        {
            return Err("unexpected command collector".into());
        }
    }
    if img.function_start(target) != Some(target)
        || !img.contains(table + BUILTINS * size_of::<Descriptor>())
    {
        return Err("missing built-in command table".into());
    }
    let native = std::slice::from_raw_parts(table as *const Descriptor, BUILTINS);
    for row in native {
        if !(1..=32).contains(&row[3])
            || !img.contains(row[2])
            || !row[2]
                .checked_add(row[3])
                .is_some_and(|last| img.contains(last))
            || row[10] >> 8 >= FIRST_ID
        {
            return Err("unexpected built-in command layout".into());
        }
    }
    for (index, name) in [(0, "gif"), (4, "shrug"), (16, "roll-dice")] {
        let row = native[index];
        if std::slice::from_raw_parts(row[2] as *const u8, row[3]) != name.as_bytes() {
            return Err("unexpected command order".into());
        }
    }
    for (rva, destination) in [(0x1493_b75cusize, 0x0614_12fb), (0x1493_8c8c, 0x05eb_3793)] {
        let addr = img.base + rva;
        if !img.contains(addr + 3)
            || addr.wrapping_add_signed((addr as *const i32).read_unaligned() as isize)
                != img.base + destination
        {
            return Err("unexpected command dispatch".into());
        }
    }
    if img.function_start(img.base + CLASSIFY) != Some(img.base + CLASSIFY) {
        return Err("missing command classifier".into());
    }
    let hook =
        GenericDetour::<Collect>::new(std::mem::transmute::<usize, Collect>(target), collect)
            .map_err(|e| e.to_string())?;
    START.set(table).map_err(|_| "already installed")?;
    HOOK.set(hook).map_err(|_| "already installed")?;
    // Install local consumption before advertising any command in the UI.
    ORIGINAL
        .set(std::mem::transmute::<usize, Classify>(img.base + CLASSIFY))
        .map_err(|_| "already installed")?;
    crate::tint::redirect_call(img.base, img.base + SUBMIT, classify as *const () as usize)?;
    HOOK.get().unwrap().enable().map_err(|e| e.to_string())?;
    log("commands: Phoenix built-in catalogue ready");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use evi_plugin::extensions::commands::Parameter;

    fn sample() -> Command {
        let option = |name: &str, kind, required| Parameter {
            name: name.into(),
            description: name.into(),
            kind,
            required,
            choices: vec![],
        };
        Command {
            name: "sample".into(),
            description: "Show an example".into(),
            icon: None,
            shape: Shape::Options(vec![
                option(
                    "size",
                    Kind::Integer {
                        min: Some(1),
                        max: Some(20),
                    },
                    true,
                ),
                option("verbose", Kind::Boolean, false),
                option(
                    "label",
                    Kind::Text {
                        min: None,
                        max: None,
                        autocomplete: false,
                    },
                    false,
                ),
            ]),
        }
    }

    #[test]
    fn native_option_types_and_required_flags() {
        let mut command = sample();
        let args = options(&command).unwrap();
        assert_eq!(
            args.iter().map(|row| row[10]).collect::<Vec<_>>(),
            [0x400000101, 0x500000000, 0x300000000]
        );
        assert_eq!(descriptor(&command, FIRST_ID, &args)[9], 3);
        assert_eq!(
            &args[0][..3],
            &[1, 1f64.to_bits() as usize, 20f64.to_bits() as usize]
        );
        let Shape::Options(params) = &mut command.shape else {
            unreachable!()
        };
        params[1].kind = Kind::Attachment;
        assert!(options(&command).is_none());
    }

    #[test]
    fn native_arguments_use_plugin_schema() {
        let mut cmd = sample();
        for input in [
            "size:3 verbose:false",
            "size: 3 verbose: false",
            "3 false",
            "size=3 verbose=false",
        ] {
            assert_eq!(
                arguments(&cmd, input).as_deref(),
                Some("size=3 verbose=false")
            );
        }
        let quoted = r#"size=1 label="a b""#;
        assert_eq!(arguments(&cmd, quoted).as_deref(), Some(quoted));
        for input in [
            "",
            "size:21",
            "1 true\nhello",
            "1 other",
            "size:1 size:2",
            "size:",
        ] {
            assert!(arguments(&cmd, input).is_none(), "{input}");
        }
        cmd.shape = Shape::Raw;
        assert_eq!(options(&cmd).unwrap().len(), 1);
        assert_eq!(
            arguments(&cmd, "input: two words").as_deref(),
            Some("two words")
        );
    }

    #[test]
    #[ignore = "set EVI_PLUGIN to the counter example DLL"]
    fn selected_command_through_sample_dll() {
        let _guard = crate::data::TEST_APPDATA.lock().unwrap();
        let path = std::env::var_os("EVI_PLUGIN").unwrap();
        let id = "counter-example";
        crate::discord::fixture_accounts();
        crate::plugins::load(id, std::path::Path::new(&path)).unwrap();
        crate::plugins::sync_preview(id, "{}");
        let registered = || {
            services::local_commands()
                .unwrap()
                .into_iter()
                .find(|entry| entry.plugin == id)
                .unwrap()
        };
        let slot = reserve(&registered()).unwrap();
        let (entry, tail) = local("/count input: Total: ").unwrap();
        let args = arguments(&entry.command, tail).unwrap();
        let run = |selection, account| services::run_local(selection, &args, "14", account);
        assert!(entry.current());
        assert_eq!(run(&entry, 101).unwrap(), Outcome::Reply("Total: 0".into()));

        // Both accounts can see channel 14. Even a round trip to the same
        // account invalidates a completion from the previous visit.
        crate::uia::fixture_panel(Some("second"), Some(("14", false)));
        assert!(!entry.current());
        assert!(run(&entry, 102).is_err());
        crate::uia::fixture_panel(Some("first"), Some(("14", false)));
        assert!(!entry.current());
        assert!(run(&entry, 101).is_err());

        assert_eq!(reserve(&registered()), Some(slot));
        let (fresh, _) = local("/count").unwrap();
        assert!(fresh.current());
        assert!(run(&fresh, 101).is_ok());
        crate::plugins::unload(id);
        assert!(local("/count").is_some());
        assert!(!fresh.current());
        assert!(run(&fresh, 101).is_err());
    }

    #[test]
    fn submit_only_consumes_registered_names() {
        unsafe extern "C" fn ordinary(
            out: *mut usize,
            _: *const u8,
            _: u64,
            _: *const u8,
            _: usize,
        ) -> *mut usize {
            out.write(99);
            out
        }
        let selected = services::test_command(sample());
        assert!(reserve(&selected).is_some());
        let mut other = selected.clone();
        other.plugin = "another".into();
        assert!(reserve(&other).is_none());
        assert!(ORIGINAL.set(ordinary).is_ok());
        let submit = |line: &str| {
            let mut result = [0usize, 42];
            unsafe {
                classify(
                    result.as_mut_ptr(),
                    std::ptr::null(),
                    0,
                    line.as_ptr(),
                    line.len(),
                );
            }
            result
        };
        for line in [
            "text",
            "see /sample",
            "//sample",
            "/sam",
            "/sample2",
            "/shrug",
        ] {
            assert_eq!(submit(line), [99, 42]);
        }
        for line in [
            "/sample",
            "/sample size:2",
            "/sample invalid",
            "/sample\ntext",
        ] {
            assert_eq!(submit(line), [3, 42]);
        }
    }
}
