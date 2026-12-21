//! The built-in command catalogue used by Phoenix's own composer: Phoenix owns
//! query, sorting, option fields and selection; plugins run asynchronously on submit.
//! Discovered dynamically via `scan.rs` + `scans.rs` (no hardcoded build RVAs).
use crate::{log, plugins::services, scan::Image};
use evi_plugin::extensions::commands::{Command, Kind, Outcome, Shape};
use retour::GenericDetour;
use std::{
    collections::{HashMap, HashSet},
    mem::size_of,
    panic::catch_unwind,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Mutex, OnceLock,
    },
};

const LIMIT: usize = 32;
const FIRST_ID: usize = 200;
const KEY: &str = "EVI_LOCAL_COMMAND_DESCRIPTION";
/// Pattern inside `classify` matching its slot-lookup / sentinel check.
const CLASSIFY_PAT: &str = "49 83 ff ff 74 0a 48 8d 4c 24 ?? e8 ?? ?? ?? ?? 49 83 ff ff 0f 95";
/// `lea rcx, [rax-3]; cmp rcx, 4` confirming variant 3 jumps straight to cleanup on submit.
const SUBMIT_DISPATCH: &[u8] = &[0x48, 0x8d, 0x48, 0xfd, 0x48, 0x83, 0xf9, 0x04];

type Descriptor = [usize; 11];
type Iter = [usize; 2];
type Collect = unsafe extern "C" fn(*mut usize, *mut Iter) -> *mut usize;
type Classify = unsafe extern "C" fn(*mut usize, *const u8, u64, *const u8, usize) -> *mut usize;

static COLLECT_HOOK: OnceLock<GenericDetour<Collect>> = OnceLock::new();
static CLASSIFY_HOOK: OnceLock<GenericDetour<Classify>> = OnceLock::new();
static TABLE_INFO: OnceLock<(usize, usize)> = OnceLock::new();
static SUBMIT_RET: AtomicUsize = AtomicUsize::new(0);
#[cfg(test)]
static TEST_ORIGINAL: OnceLock<Classify> = OnceLock::new();
static READY: AtomicBool = AtomicBool::new(false);
static SEEN: AtomicBool = AtomicBool::new(false);
static SLOTS: Mutex<Vec<services::LocalCommand>> = Mutex::new(Vec::new());

pub(crate) struct Found {
    pub(crate) table: usize,
    pub(crate) builtins: usize,
    pub(crate) collect: usize,
    pub(crate) classify: usize,
    pub(crate) submit_site: usize,
}

unsafe fn valid_row(img: &Image, addr: usize) -> Option<&'static [u8]> {
    if !img.contains(addr) || !img.contains(addr + size_of::<Descriptor>() - 1) {
        return None;
    }
    let row = std::ptr::read_unaligned(addr as *const Descriptor);
    if !(1..=32).contains(&row[3])
        || !img.contains(row[2])
        || !row[2].checked_add(row[3] - 1).is_some_and(|last| img.contains(last))
        || (row[10] >> 8) >= FIRST_ID
        || (row[10] & 0xff) > 1
    {
        return None;
    }
    let name = std::slice::from_raw_parts(row[2] as *const u8, row[3]);
    name.iter().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-').then_some(name)
}

fn scan_table(img: &Image) -> Result<(usize, usize), String> {
    let stride = size_of::<Descriptor>();
    for ptr in img.find_bytes_anywhere(b"roll-dice") {
        for q in img.find_qwords(ptr as u64) {
            let Some(row_addr) = q.checked_sub(2 * size_of::<usize>()) else { continue };
            if unsafe { valid_row(img, row_addr) } != Some(b"roll-dice") {
                continue;
            }
            let mut start = row_addr;
            while let Some(prev) = start.checked_sub(stride) {
                if unsafe { valid_row(img, prev) }.is_some() {
                    start = prev;
                } else {
                    break;
                }
            }
            let mut count = 0usize;
            let (mut has_gif, mut has_shrug) = (false, false);
            while count < 64 {
                let Some(name) = (unsafe { valid_row(img, start + count * stride) }) else { break };
                has_gif |= name == b"gif";
                has_shrug |= name == b"shrug";
                count += 1;
            }
            if count >= 8 && has_gif && has_shrug {
                return Ok((start, count));
            }
        }
    }
    Err("built-in command table not found".into())
}

fn scan_all(img: &Image) -> Result<Found, String> {
    let (table, builtins) = scan_table(img)?;
    let tbl_fns: HashSet<usize> = img.find_leas(&[table]).into_iter().filter_map(|a| img.function_start(a)).collect();
    if tbl_fns.len() < 2 {
        return Err(format!("command table references not found ({})", tbl_fns.len()));
    }
    let mut callee_counts: HashMap<usize, usize> = HashMap::new();
    for &f in &tbl_fns {
        let Some((s, e)) = img.function_bounds(f) else { continue };
        for tgt in img.calls_in(s, e).into_iter().collect::<HashSet<_>>() {
            *callee_counts.entry(tgt).or_default() += 1;
        }
    }
    let collect_cands: Vec<usize> = callee_counts
        .into_iter()
        .filter(|&(_, n)| n >= 2)
        .map(|(f, _)| f)
        .filter(|&f| {
            let callers = img.find_calls(f);
            callers.len() >= 2 && callers.iter().all(|&c| img.function_start(c).is_some_and(|cf| tbl_fns.contains(&cf)))
        })
        .collect();
    let [collect] = collect_cands[..] else {
        return Err(format!("command collector ambiguous ({} candidates)", collect_cands.len()));
    };
    let classify_cands: Vec<usize> = img
        .find_text_hex(CLASSIFY_PAT)
        .into_iter()
        .filter_map(|a| img.function_start(a))
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let [classify] = classify_cands[..] else {
        return Err(format!("command classifier ambiguous ({} candidates)", classify_cands.len()));
    };
    let submit_cands: Vec<usize> = img
        .find_calls(classify)
        .into_iter()
        .filter(|&site| {
            let Some((s, e)) = img.function_bounds(site) else { return false };
            let body = unsafe { std::slice::from_raw_parts(s as *const u8, e - s) };
            body.windows(SUBMIT_DISPATCH.len()).any(|w| w == SUBMIT_DISPATCH)
        })
        .collect();
    let [submit_site] = submit_cands[..] else {
        return Err(format!("command submit call site ambiguous ({} candidates)", submit_cands.len()));
    };
    Ok(Found { table, builtins, collect, classify, submit_site })
}

pub(crate) fn find(img: &Image) -> Result<Found, String> {
    let mut err = String::new();
    let base = img.base;
    let vals = crate::scans::get(
        img.id,
        "cmd:cat1",
        |v| {
            if v.len() != 5 {
                return false;
            }
            let (table, builtins, collect, classify, submit) = (
                base + v[0] as usize,
                v[1] as usize,
                base + v[2] as usize,
                base + v[3] as usize,
                base + v[4] as usize,
            );
            builtins >= 8
                && builtins < 64
                && img.function_start(collect) == Some(collect)
                && img.function_start(classify) == Some(classify)
                && img.contains(submit + 5)
                && unsafe { *(submit as *const u8) == 0xE8 }
                && img.rel32_target(submit + 1) == classify
                && (0..builtins).all(|i| unsafe { valid_row(img, table + i * size_of::<Descriptor>()) }.is_some())
        },
        || match scan_all(img) {
            Ok(f) => vec![
                (f.table - base) as u64,
                f.builtins as u64,
                (f.collect - base) as u64,
                (f.classify - base) as u64,
                (f.submit_site - base) as u64,
            ],
            Err(e) => {
                err = e;
                Vec::new()
            }
        },
    );
    if vals.len() != 5 {
        return Err(if err.is_empty() { "native commands not found".into() } else { err });
    }
    Ok(Found {
        table: base + vals[0] as usize,
        builtins: vals[1] as usize,
        collect: base + vals[2] as usize,
        classify: base + vals[3] as usize,
        submit_site: base + vals[4] as usize,
    })
}

fn is_live(c: &services::LocalCommand) -> bool {
    c.current() || (cfg!(test) && c.plugin == "test")
}

fn arguments(command: &Command, text: &str) -> Option<String> {
    if text.len() > 2048 || text.contains(['\r', '\n']) {
        return None;
    }
    if command.shape == Shape::Raw {
        return Some(text.strip_prefix("input:").map(str::trim_start).unwrap_or(text).into());
    }
    let Shape::Options(params) = &command.shape else { return None };
    if services::valid_arguments(command, text) {
        return Some(text.into());
    }
    let mut fields = Vec::new();
    let mut words = text.split_whitespace();
    while let Some(word) = words.next() {
        let named = word.split_once([':', '=']).filter(|(key, _)| params.iter().any(|p| p.name == *key));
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
    if let Some(index) = slots.iter().position(|old| old.command.name == c.command.name) {
        if is_live(&slots[index]) && slots[index].plugin != c.plugin {
            return None;
        }
        slots[index] = c.clone();
        return Some(FIRST_ID + index);
    }
    if let Some(index) = slots.iter().position(|old| !is_live(old)) {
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
    slots.iter().find(|s| s.command.name == name && is_live(s)).cloned().map(|c| (c, tail))
}

fn dispatch(selected: services::LocalCommand, channel: u64, text: &str) {
    if !is_live(&selected) {
        return;
    }
    let cmd = &selected.command;
    let Some(args) = arguments(cmd, text) else {
        crate::notices::plugin(&selected.plugin, "Check the command arguments", &cmd.description, "failure", false);
        return;
    };
    let Some(account) = crate::discord::confirmed() else {
        crate::notices::plugin(&selected.plugin, &format!("/{}", cmd.name), "Account not ready yet", "failure", false);
        return;
    };
    let _ = std::thread::Builder::new().name("evi-command".into()).spawn(move || {
        let (msg, tone) = match services::run_local(&selected, &args, &channel.to_string(), account) {
            Ok(Outcome::Reply(msg)) => (msg, "info"),
            Ok(Outcome::Draft(msg)) => (format!("Draft: {msg}"), "info"),
            Ok(_) => return,
            Err(e) => (e, "failure"),
        };
        if !selected.current() {
            if tone == "failure" {
                log(&format!("commands: /{} finished after unload/switch: {msg}", selected.command.name));
            }
            return;
        }
        crate::notices::plugin(&selected.plugin, &format!("/{}", selected.command.name), &msg.chars().take(500).collect::<String>(), tone, false);
    });
}

unsafe extern "C" fn classify_passthrough(
    out: *mut usize,
    client: *const u8,
    channel: u64,
    data: *const u8,
    len: usize,
) -> *mut usize {
    #[cfg(test)]
    if let Some(&orig) = TEST_ORIGINAL.get() {
        return orig(out, client, channel, data, len);
    }
    CLASSIFY_HOOK.get().unwrap().call(out, client, channel, data, len)
}

// Variant 3 jumps straight to cleanup and has no payload or drop glue.
unsafe extern "C" fn classify_submit(
    out: *mut usize,
    client: *const u8,
    channel: u64,
    data: *const u8,
    len: usize,
) -> *mut usize {
    let handled = catch_unwind(|| {
        if (READY.load(Ordering::Acquire) || cfg!(test)) && len > 1 && len <= isize::MAX as usize && !data.is_null() && *data == b'/' {
            if let Ok(line) = std::str::from_utf8(std::slice::from_raw_parts(data, len)) {
                if let Some((selected, tail)) = local(line) {
                    out.write(3);
                    dispatch(selected, channel, tail);
                    return true;
                }
            }
        }
        false
    })
    .unwrap_or(false);
    if handled {
        return out;
    }
    classify_passthrough(out, client, channel, data, len)
}

/// Only intercept calls returning to the verified message-submit call site (`SUBMIT_RET`);
/// other callers (such as composer preview checks) pass straight through.
#[unsafe(naked)]
unsafe extern "C" fn classify_entry(
    _out: *mut usize,
    _client: *const u8,
    _channel: u64,
    _data: *const u8,
    _len: usize,
) -> *mut usize {
    core::arch::naked_asm!(
        "mov rax, [rsp]",
        "cmp rax, [rip + {ret}]",
        "je {submit}",
        "jmp {pass}",
        ret = sym SUBMIT_RET,
        submit = sym classify_submit,
        pass = sym classify_passthrough,
    );
}

fn fields(name: &str, description: &str, flags: usize) -> Descriptor {
    [0, 0, 0, 0, name.as_ptr() as usize, name.len(), KEY.as_ptr() as usize, KEY.len(), description.as_ptr() as usize, description.len(), flags]
}

fn options(command: &Command) -> Option<Vec<Descriptor>> {
    if command.shape == Shape::Raw {
        return Some(vec![fields("input", &command.description, 3 << 32)]);
    }
    let Shape::Options(parameters) = &command.shape else { return None };
    parameters
        .iter()
        .map(|param| {
            if !param.choices.is_empty() {
                return None;
            }
            let kind: usize = match param.kind {
                Kind::Text { autocomplete: false, .. } => 3,
                Kind::Integer { .. } => 4,
                Kind::Boolean => 5,
                _ => return None,
            };
            let mut row = fields(&param.name, &param.description, (kind << 32) | if param.required { 0x101 } else { 0 });
            if let Kind::Integer { min: Some(lo), max: Some(hi) } = param.kind {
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
    [0, 0, command.name.as_ptr() as usize, command.name.len(), KEY.as_ptr() as usize, KEY.len(), command.description.as_ptr() as usize, command.description.len(), options.as_ptr() as usize, options.len(), (id << 8) | 1]
}

unsafe extern "C" fn collect(out: *mut usize, iter: *mut Iter) -> *mut usize {
    let original = COLLECT_HOOK.get().unwrap();
    let Some(&(start, builtins)) = TABLE_INFO.get() else { return original.call(out, iter) };
    let end = start + builtins * size_of::<Descriptor>();
    if iter.is_null() || (*iter)[0] != start || (*iter)[1] != end {
        return original.call(out, iter);
    }
    let built = catch_unwind(|| {
        let commands = services::local_commands()?;
        if commands.is_empty() {
            return None;
        }
        let native = std::slice::from_raw_parts(start as *const Descriptor, builtins);
        let mut entries = native.to_vec();
        let mut args = Vec::new();
        {
            let mut names: HashSet<&[u8]> = native.iter().map(|i| std::slice::from_raw_parts(i[2] as *const u8, i[3])).collect();
            for c in &commands {
                if !names.insert(c.command.name.as_bytes()) {
                    continue;
                }
                let Some(params) = options(&c.command) else { continue };
                let Some(id) = reserve(c) else { continue };
                entries.push(descriptor(&c.command, id, &params));
                args.push(params);
            }
        }
        if !args.is_empty() && !SEEN.swap(true, Ordering::Relaxed) {
            log(&format!("commands: Phoenix built {} plugin commands", args.len()));
        }
        Some((commands, entries, args))
    })
    .ok()
    .flatten();
    let Some((_commands, entries, _args)) = built else { return original.call(out, iter) };
    let first = entries.as_ptr() as usize;
    iter.write([first, first + entries.len() * size_of::<Descriptor>()]);
    let result = original.call(out, iter);
    iter.write([end, end]);
    result
}

pub(crate) unsafe fn install(img: &Image) -> Result<(), String> {
    let f = find(img)?;
    let collect_hook = GenericDetour::<Collect>::new(std::mem::transmute::<usize, Collect>(f.collect), collect)
        .map_err(|e| format!("collect hook: {e}"))?;
    let classify_hook = GenericDetour::<Classify>::new(std::mem::transmute::<usize, Classify>(f.classify), classify_entry)
        .map_err(|e| format!("classify hook: {e}"))?;
    TABLE_INFO.set((f.table, f.builtins)).map_err(|_| "already installed")?;
    SUBMIT_RET.store(f.submit_site + 5, Ordering::Release);
    COLLECT_HOOK.set(collect_hook).map_err(|_| "already installed")?;
    CLASSIFY_HOOK.set(classify_hook).map_err(|_| "already installed")?;
    COLLECT_HOOK.get().unwrap().enable().map_err(|e| e.to_string())?;
    if let Err(e) = CLASSIFY_HOOK.get().unwrap().enable() {
        let _ = COLLECT_HOOK.get().unwrap().disable();
        return Err(e.to_string());
    }
    READY.store(true, Ordering::Release);
    log(&format!("commands: Phoenix built-in catalogue ready ({} built-ins)", f.builtins));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use evi_plugin::extensions::commands::Parameter;

    fn sample() -> Command {
        let option = |name: &str, kind, required| Parameter { name: name.into(), description: name.into(), kind, required, choices: vec![] };
        Command {
            name: "sample".into(),
            description: "Show an example".into(),
            icon: None,
            shape: Shape::Options(vec![
                option("size", Kind::Integer { min: Some(1), max: Some(20) }, true),
                option("verbose", Kind::Boolean, false),
                option("label", Kind::Text { min: None, max: None, autocomplete: false }, false),
            ]),
        }
    }

    #[test]
    fn native_option_types_and_required_flags() {
        let mut command = sample();
        let args = options(&command).unwrap();
        assert_eq!(args.iter().map(|row| row[10]).collect::<Vec<_>>(), [0x400000101, 0x500000000, 0x300000000]);
        assert_eq!(descriptor(&command, FIRST_ID, &args)[9], 3);
        assert_eq!(&args[0][..3], &[1, 1f64.to_bits() as usize, 20f64.to_bits() as usize]);
        let Shape::Options(params) = &mut command.shape else { unreachable!() };
        params[1].kind = Kind::Attachment;
        assert!(options(&command).is_none());
    }

    #[test]
    fn native_arguments_use_plugin_schema() {
        let mut cmd = sample();
        for input in ["size:3 verbose:false", "size: 3 verbose: false", "3 false", "size=3 verbose=false"] {
            assert_eq!(arguments(&cmd, input).as_deref(), Some("size=3 verbose=false"));
        }
        let quoted = r#"size=1 label="a b""#;
        assert_eq!(arguments(&cmd, quoted).as_deref(), Some(quoted));
        for input in ["", "size:21", "1 true\nhello", "1 other", "size:1 size:2", "size:"] {
            assert!(arguments(&cmd, input).is_none(), "{input}");
        }
        cmd.shape = Shape::Raw;
        assert_eq!(options(&cmd).unwrap().len(), 1);
        assert_eq!(arguments(&cmd, "input: two words").as_deref(), Some("two words"));
    }

    #[test]
    #[ignore = "set EVI_PLUGIN to the counter example DLL"]
    fn selected_command_through_sample_dll() {
        let _guard = crate::data::TEST_APPDATA.lock().unwrap_or_else(|e| e.into_inner());
        let path = std::env::var_os("EVI_PLUGIN").unwrap();
        let id = "counter-example";
        crate::discord::fixture_accounts();
        crate::plugins::load(id, std::path::Path::new(&path)).unwrap();
        crate::plugins::sync_preview(id, "{}");
        let registered = || services::local_commands().unwrap().into_iter().find(|e| e.plugin == id).unwrap();
        let slot = reserve(&registered()).unwrap();
        let (entry, tail) = local("/count input: Total: ").unwrap();
        let args = arguments(&entry.command, tail).unwrap();
        let run = |selection, account| services::run_local(selection, &args, "14", account);
        assert!(entry.current());
        assert_eq!(run(&entry, 101).unwrap(), Outcome::Reply("Total: 0".into()));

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
        assert!(local("/count").is_none());
        assert!(!fresh.current());
        assert!(run(&fresh, 101).is_err());
    }

    #[test]
    fn submit_only_consumes_registered_names() {
        unsafe extern "C" fn ordinary(out: *mut usize, _: *const u8, _: u64, _: *const u8, _: usize) -> *mut usize {
            out.write(99);
            out
        }
        let selected = services::test_command(sample());
        assert!(reserve(&selected).is_some());
        let mut other = selected.clone();
        other.plugin = "another".into();
        assert!(reserve(&other).is_none());
        let _ = TEST_ORIGINAL.set(ordinary);
        let submit = |line: &str| {
            let mut result = [0usize, 42];
            unsafe { classify_submit(result.as_mut_ptr(), std::ptr::null(), 0, line.as_ptr(), line.len()); }
            result
        };
        for line in ["text", "see /sample", "//sample", "/sam", "/sample2", "/shrug"] {
            assert_eq!(submit(line), [99, 42]);
        }
        for line in ["/sample", "/sample size:2", "/sample invalid", "/sample\ntext"] {
            assert_eq!(submit(line), [3, 42]);
        }
    }
}
