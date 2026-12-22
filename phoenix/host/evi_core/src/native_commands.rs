//! The built-in command catalogue used by Phoenix's own composer: Phoenix owns
//! query, sorting, option fields and selection; plugins run asynchronously on submit.
//! Discovered dynamically via `scan.rs` + `scans.rs` (no hardcoded build RVAs).
use crate::{log, plugins::services, scan::Image};
use evi_plugin::extensions::commands::{Children, Command, Kind, Outcome, Parameter, Shape};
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

/// The end of the composer's own `text -> command` lookup: describe the matched row, name its
/// section, then store both with the rest of the text.
const RESOLVE_PAT: &str = "e8 ?? ?? ?? ?? 90 48 c7 44 24 28 00 00 00 00 48 c7 44 24 20 08 00 00 00 4c 8d 0d ?? ?? ?? ?? 48 8d 8d ?? ?? ?? ?? 48 89 ?? 49 89 ?? e8 ?? ?? ?? ??";
/// `mov byte ptr [rdi+0xb8], 0` in the same function.
const RESOLVE_STORE: &[u8] = &[0xc6, 0x87, 0xb8, 0, 0, 0, 0];
/// A described command (`DESC`), its section's name, a zero byte and the text after the name.
const DESC: usize = 0xa0 / size_of::<usize>();

type Descriptor = [usize; 11];
type Iter = [usize; 2];
type Collect = unsafe extern "C" fn(*mut usize, *mut Iter) -> *mut usize;
type Classify = unsafe extern "C" fn(*mut usize, *const u8, u64, *const u8, usize) -> *mut usize;

/// (out, state, channel, text after `/`, its length, two access arguments, two locale arguments)
type Resolve = unsafe extern "C" fn(*mut usize, usize, u64, *const u8, usize, usize, usize, usize, usize) -> *mut usize;
type Describe = unsafe extern "C" fn(*mut usize, usize, *const Descriptor, usize, usize) -> *mut usize;
type SectionName = unsafe extern "C" fn(*mut usize, usize, usize, usize, usize, usize) -> *mut usize;

static COLLECT_HOOK: OnceLock<GenericDetour<Collect>> = OnceLock::new();
static CLASSIFY_HOOK: OnceLock<GenericDetour<Classify>> = OnceLock::new();
static RESOLVE_HOOK: OnceLock<GenericDetour<Resolve>> = OnceLock::new();
static RESOLVER: OnceLock<Resolver> = OnceLock::new();
static TABLE_INFO: OnceLock<(usize, usize)> = OnceLock::new();
static SUBMIT_RET: AtomicUsize = AtomicUsize::new(0);
#[cfg(test)]
static TEST_ORIGINAL: OnceLock<Classify> = OnceLock::new();
static READY: AtomicBool = AtomicBool::new(false);
static SEEN: AtomicBool = AtomicBool::new(false);

/// Whether plugin commands can be used from the message box.
pub(crate) fn available() -> bool {
    READY.load(Ordering::Acquire)
}
static SLOTS: Mutex<Vec<services::LocalCommand>> = Mutex::new(Vec::new());

pub(crate) struct Found {
    pub(crate) table: usize,
    pub(crate) builtins: usize,
    pub(crate) collect: usize,
    pub(crate) classify: usize,
    pub(crate) submit_site: usize,
}

/// Where Phoenix turns typed text into a command whose options it lists above the message box.
#[derive(Clone, Copy)]
pub(crate) struct Resolver {
    pub(crate) resolve: usize,
    describe: usize,
    section_name: usize,
    section_key: usize,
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

pub(crate) fn find_resolver(img: &Image, table: usize) -> Result<Resolver, String> {
    const LEN: usize = 49;
    let base = img.base;
    let mut found = 0;
    let vals = crate::scans::get(
        img.id,
        "cmd:resolve1",
        |v| {
            let [resolve, site] = v[..] else { return false };
            let (resolve, site) = (base + resolve as usize, base + site as usize);
            img.function_start(site) == Some(resolve)
                && img.contains(site + LEN)
                && unsafe { *(site as *const u8) == 0xe8 && *((site + 44) as *const u8) == 0xe8 }
        },
        || {
            let sites: Vec<(usize, usize)> = img
                .find_text_hex(RESOLVE_PAT)
                .into_iter()
                .filter_map(|site| {
                    let (start, end) = img.function_bounds(site)?;
                    let body = unsafe { std::slice::from_raw_parts(start as *const u8, end - start) };
                    (body.windows(RESOLVE_STORE.len()).any(|w| w == RESOLVE_STORE) && img.find_lea_in(table, start, end).is_some())
                        .then_some((start, site))
                })
                .collect();
            found = sites.len();
            match sites[..] {
                [(start, site)] => vec![(start - base) as u64, (site - base) as u64],
                _ => Vec::new(),
            }
        },
    );
    let [resolve, site] = vals[..] else { return Err(format!("command option lookup ambiguous ({found} candidates)")) };
    let site = base + site as usize;
    Ok(Resolver {
        resolve: base + resolve as usize,
        describe: img.rel32_target(site + 1),
        section_key: img.rel32_target(site + 27),
        section_name: img.rel32_target(site + 45),
    })
}

fn is_live(c: &services::LocalCommand) -> bool {
    c.current() || (cfg!(test) && c.plugin == "test")
}

fn strip_snowflake(raw: &str, prefixes: &[&str]) -> Option<String> {
    if !raw.is_empty() && raw.bytes().all(|b| b.is_ascii_digit()) {
        return Some(raw.into());
    }
    let body = raw.strip_suffix('>')?;
    for prefix in prefixes {
        if let Some(id) = body.strip_prefix(prefix) {
            if !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()) {
                return Some(id.into());
            }
        }
    }
    None
}

fn normalize_value(param: &Parameter, value: &str) -> String {
    if !param.choices.is_empty() {
        if let Some((label, _)) = param.choices.iter().find(|(label, _)| label.eq_ignore_ascii_case(value)) {
            return label.clone();
        }
    }
    match &param.kind {
        Kind::Boolean => {
            if value.eq_ignore_ascii_case("true") {
                "true".into()
            } else if value.eq_ignore_ascii_case("false") {
                "false".into()
            } else {
                value.into()
            }
        }
        Kind::User => strip_snowflake(value, &["<@!", "<@"]).unwrap_or_else(|| value.into()),
        Kind::Role => strip_snowflake(value, &["<@&"]).unwrap_or_else(|| value.into()),
        Kind::Mentionable => strip_snowflake(value, &["<@&", "<@!", "<@"]).unwrap_or_else(|| value.into()),
        Kind::Channel(types) => {
            if value.contains(':') {
                return value.into();
            }
            if let Some(id) = strip_snowflake(value, &["<#"]) {
                let kind = types.first().copied().unwrap_or(0);
                return format!("{id}:{kind}");
            }
            value.into()
        }
        _ => value.into(),
    }
}

fn arguments(command: &Command, text: &str) -> Option<String> {
    if text.len() > 2048 || text.contains(['\r', '\n']) {
        return None;
    }
    if command.shape == Shape::Raw {
        return Some(text.strip_prefix("input:").map(str::trim_start).unwrap_or(text).into());
    }
    if services::valid_arguments(command, text) {
        return Some(text.into());
    }
    let mut fields = Vec::new();
    // Each word with where it starts, so a text value keeps the spacing it was typed with
    let mut words = text.split_whitespace().map(|w| (w.as_ptr() as usize - text.as_ptr() as usize, w)).peekable();
    let params: &[Parameter] = match &command.shape {
        Shape::Options(params) => params,
        Shape::Branches(branches) => {
            let (_, branch_name) = words.next()?;
            let branch = branches.iter().find(|b| b.name == branch_name)?;
            fields.push(branch_name.to_string());
            match &branch.children {
                Children::Options(params) => params,
                Children::Group(group) => {
                    let (_, sub_name) = words.next()?;
                    let sub = group.iter().find(|s| s.name == sub_name)?;
                    fields.push(sub_name.to_string());
                    &sub.options
                }
                _ => return None,
            }
        }
        _ => return None,
    };
    let named = |word: &str| {
        let (key, _) = word.split_once([':', '='])?;
        params.iter().find(|p| p.name == key)
    };
    let mut positional = 0usize;
    while let Some((at, word)) = words.next() {
        let (param, mut start) = match named(word) {
            Some(param) => (param, at + param.name.len() + 1),
            None => (params.get(positional)?, at),
        };
        positional += 1;
        let mut end = at + word.len();
        if start == end {
            let (next, word) = words.next_if(|(_, w)| named(w).is_none())?;
            (start, end) = (next, next + word.len());
        }
        let free_text = matches!(param.kind, Kind::Text { .. }) && param.choices.is_empty();
        if free_text {
            while let Some((next, word)) = words.next_if(|(_, w)| named(w).is_none()) {
                end = next + word.len();
            }
        }
        let value = &text[start..end];
        let value = if free_text {
            let bare = value.strip_prefix('"').and_then(|v| v.strip_suffix('"')).unwrap_or(value);
            serde_json::to_string(bare).ok()?
        } else {
            normalize_value(param, value)
        };
        fields.push(format!("{}={value}", param.name));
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
    let tail = tail.trim_start();
    let slots = SLOTS.lock().unwrap_or_else(|e| e.into_inner());
    slots.iter().find(|s| s.command.name.eq_ignore_ascii_case(name) && is_live(s)).cloned().map(|c| (c, tail))
}

fn apply_outcome(selected: &services::LocalCommand, result: Result<Outcome, String>) {
    match result {
        Ok(Outcome::Reply(msg)) => {
            if !crate::notices::plugin(
                &selected.plugin,
                &format!("/{}", selected.command.name),
                &msg.chars().take(500).collect::<String>(),
                "info",
                false,
            ) {
                log(&format!("commands: /{} reply notice dropped", selected.command.name));
            }
        }
        Ok(Outcome::Draft(msg)) => {
            let inserted = selected
                .ctx()
                .is_some_and(|ctx| crate::uia::controls::request(&ctx, None, crate::uia::controls::Control::Draft(msg, false)).is_ok());
            if !inserted {
                crate::notices::plugin(
                    &selected.plugin,
                    &format!("/{}", selected.command.name),
                    "Couldn't insert draft into composer",
                    "failure",
                    false,
                );
            }
        }
        Ok(Outcome::View { title, root }) => {
            if let Err(err) = crate::ui::dialogs::open_view(&selected.plugin, title, root) {
                crate::notices::plugin(
                    &selected.plugin,
                    &format!("/{}", selected.command.name),
                    &err.chars().take(500).collect::<String>(),
                    "failure",
                    false,
                );
            }
        }
        Ok(Outcome::Silent) => {}
        Ok(other) => {
            log(&format!("commands: /{} returned unhandled outcome: {other:?}", selected.command.name));
        }
        Err(msg) => {
            log(&format!("commands: /{} error: {msg}", selected.command.name));
            if !crate::notices::plugin(
                &selected.plugin,
                &format!("/{}", selected.command.name),
                &msg.chars().take(500).collect::<String>(),
                "failure",
                false,
            ) {
                log(&format!("commands: /{} failure notice dropped", selected.command.name));
            }
        }
    }
}

fn dispatch(selected: services::LocalCommand, channel: u64, line: &str, text: &str) {
    if !is_live(&selected) {
        log(&format!("commands: /{} ignored (stale slot)", selected.command.name));
        return;
    }
    let cmd = &selected.command;
    let Some(args) = arguments(cmd, text) else {
        log(&format!("commands: /{} invalid arguments (tail_len={})", cmd.name, text.len()));
        crate::notices::plugin(&selected.plugin, "Check the command arguments", &cmd.description, "failure", false);
        return;
    };
    let Some(account) = crate::discord::confirmed() else {
        log(&format!("commands: /{} skipped: account not ready", cmd.name));
        crate::notices::plugin(&selected.plugin, &format!("/{}", cmd.name), "Account not ready yet", "failure", false);
        return;
    };
    let line = line.to_owned();
    let _ = std::thread::Builder::new().name("evi-command".into()).spawn(move || {
        // Before it runs: a command may put its own draft in the box
        if !cfg!(test) && !crate::uia::controls::clear_command(&selected.command.name, &line) {
            log(&format!("commands: /{} stays in the message box", selected.command.name));
        }
        let result = services::run_local(&selected, &args, &channel.to_string(), account);
        log(&format!("commands: /{} finished ok={}", selected.command.name, result.is_ok()));
        if !selected.current() {
            if let Err(msg) = result {
                log(&format!("commands: /{} finished after unload/switch: {msg}", selected.command.name));
            }
            return;
        }
        apply_outcome(&selected, result);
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

static SUBMIT_SEEN: AtomicBool = AtomicBool::new(false);

// Variant 3 jumps straight to cleanup and has no payload or drop glue.
unsafe extern "C" fn classify_submit(
    out: *mut usize,
    client: *const u8,
    channel: u64,
    data: *const u8,
    len: usize,
) -> *mut usize {
    let handled = catch_unwind(|| {
        if !SUBMIT_SEEN.swap(true, Ordering::Relaxed) {
            log(&format!("commands: classify_submit active (ch={channel}, len={len})"));
        }
        if (READY.load(Ordering::Acquire) || cfg!(test)) && len > 1 && len <= isize::MAX as usize && !data.is_null() && *data == b'/' {
            if let Ok(line) = std::str::from_utf8(std::slice::from_raw_parts(data, len)) {
                if let Some((selected, tail)) = local(line) {
                    log(&format!("commands: submit /{} (ch={channel}, tail_len={})", selected.command.name, tail.len()));
                    out.write(3);
                    dispatch(selected, channel, line, tail);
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

/// Encodes a command's options into Phoenix's built-in `Descriptor` rows, returning owned backing
/// strings that must stay alive until `collect` finishes calling the original collector.
///
/// Build-independent (`cmd:cat1`): `row[10] >> 32` carries the Discord application command
/// option type (`3..=11`) verbatim to `CommandOption+0x122`, `row[3]` encodes string `max_length`
/// as `(max << 32) | 1`, and `row[0..3]` carries `[1, min.to_bits(), max.to_bits()]` for
/// `Integer` / `Number` bounds.
///
/// Commands with `Parameter.choices` are emitted as their underlying option kind (`Kind::Text`,
/// `Kind::Integer`, etc.) with the valid choice values appended to the parameter description so
/// they register and execute in Phoenix's slash command picker without relying on Phoenix's
/// unverified `Vec<Choice>` allocator ABI. `autocomplete: true` text options are emitted as plain
/// `Kind::Text`. `Shape::Branches` remains kept out of Phoenix's built-in table until nested
/// `Vec<CommandOption>` allocation in `0x0bcaf350` is verified.
fn choice_token(arg: &evi_plugin::extensions::commands::Argument, label: &str) -> String {
    use evi_plugin::extensions::commands::Argument;
    match arg {
        Argument::Text(v) => v.clone(),
        Argument::Integer(n) => n.to_string(),
        Argument::Number(n) => n.to_string(),
        _ => label.to_string(),
    }
}

fn choice_description(param: &Parameter) -> Option<String> {
    if param.choices.is_empty() {
        return None;
    }
    let vals: Vec<String> = param
        .choices
        .iter()
        .map(|(label, arg)| choice_token(arg, label))
        .collect();
    let suffix = format!("({})", vals.join(" | "));
    let desc = param.description.trim_end();
    if desc.is_empty() {
        Some(suffix)
    } else if desc.contains(&suffix) {
        None
    } else {
        Some(format!("{desc} {suffix}"))
    }
}

fn options(command: &Command) -> Option<(Vec<Descriptor>, Vec<String>)> {
    if command.shape == Shape::Raw {
        return Some((vec![fields("input", &command.description, 3 << 32)], Vec::new()));
    }
    let Shape::Options(parameters) = &command.shape else { return None };
    let mut backing = Vec::new();
    let mut rows = Vec::with_capacity(parameters.len());
    for param in parameters {
        let kind: usize = match param.kind {
            Kind::Text { .. } => 3,
            Kind::Integer { .. } => 4,
            Kind::Boolean => 5,
            Kind::User => 6,
            Kind::Channel(_) => 7,
            Kind::Role => 8,
            Kind::Mentionable => 9,
            Kind::Number { .. } => 10,
            Kind::Attachment => 11,
            _ => return None,
        };
        let desc_ptr = match choice_description(param) {
            Some(desc) => {
                backing.push(desc);
                backing.last().unwrap().as_str()
            }
            None => param.description.as_str(),
        };
        let mut row = fields(&param.name, desc_ptr, (kind << 32) | if param.required { 0x101 } else { 0 });
        match param.kind {
            Kind::Text { max: Some(max), .. } if max > 0 => {
                row[3] = ((max as usize) << 32) | 1;
            }
            Kind::Integer { min: Some(lo), max: Some(hi) }
                if lo <= hi && lo.unsigned_abs().max(hi.unsigned_abs()) <= 1 << 53 =>
            {
                row[0] = 1;
                row[1] = (lo as f64).to_bits() as usize;
                row[2] = (hi as f64).to_bits() as usize;
            }
            Kind::Number { min: Some(lo), max: Some(hi) }
                if lo.is_finite() && hi.is_finite() && lo <= hi =>
            {
                row[0] = 1;
                row[1] = lo.to_bits() as usize;
                row[2] = hi.to_bits() as usize;
            }
            _ => {}
        }
        rows.push(row);
    }
    Some((rows, backing))
}

fn descriptor(command: &Command, id: usize, options: &[Descriptor]) -> Descriptor {
    // Verified on Phoenix 2.0.101989: `collect` (`0xbf1350b..0xbf13516`) skips any row with
    // `row[10] & 0xff == 0` when its caller filter flag `*r13 == 1`, while `build_cmd_desc`
    // (`0xcb9be30`) never reads `cmd+0x50` (only `cmd+0x51` = `id: u8`). Keep bit 0 set (`1`)
    // so optioned plugin commands are never filtered out of `collect`.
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
        let mut backing = Vec::new();
        {
            let mut names: HashSet<&[u8]> = native.iter().map(|i| std::slice::from_raw_parts(i[2] as *const u8, i[3])).collect();
            for c in &commands {
                if !names.insert(c.command.name.as_bytes()) {
                    continue;
                }
                let Some((params, descs)) = options(&c.command) else { continue };
                let Some(id) = reserve(c) else { continue };
                entries.push(descriptor(&c.command, id, &params));
                args.push(params);
                backing.push(descs);
            }
        }
        if !args.is_empty() && !SEEN.swap(true, Ordering::Relaxed) {
            log(&format!("commands: Phoenix built {} plugin commands", args.len()));
        }
        Some((commands, entries, args, backing))
    })
    .ok()
    .flatten();
    let Some((_commands, entries, _args, _backing)) = built else { return original.call(out, iter) };
    let first = entries.as_ptr() as usize;
    iter.write([first, first + entries.len() * size_of::<Descriptor>()]);
    let result = original.call(out, iter);
    iter.write([end, end]);
    result
}

/// Splits typed text (without its `/`) into a command name and the rest, as Phoenix does: the rest
/// keeps its leading space and stays inside `text`.
fn split_name(text: &str) -> (&str, &str) {
    let text = text.trim_start();
    text.split_at(text.find(char::is_whitespace).unwrap_or(text.len()))
}

/// Phoenix looks a typed command up in its own table only, so a plugin's command had no option
/// list. When Phoenix finds nothing, its own describer is run on the plugin's row instead.
unsafe extern "C" fn resolve(
    out: *mut usize,
    state: usize,
    channel: u64,
    text: *const u8,
    len: usize,
    access: usize,
    access_flag: usize,
    locale: usize,
    locale_vt: usize,
) -> *mut usize {
    let result = RESOLVE_HOOK.get().unwrap().call(out, state, channel, text, len, access, access_flag, locale, locale_vt);
    if *out != usize::MAX || text.is_null() || len == 0 || len > 8192 {
        return result;
    }
    let (Some(r), Some(&(start, builtins))) = (RESOLVER.get(), TABLE_INFO.get()) else { return result };
    let built = catch_unwind(|| {
        let line = std::str::from_utf8(std::slice::from_raw_parts(text, len)).ok()?;
        let (name, tail) = split_name(line);
        let native = std::slice::from_raw_parts(start as *const Descriptor, builtins);
        if name.is_empty() || native.iter().any(|i| std::slice::from_raw_parts(i[2] as *const u8, i[3]).eq_ignore_ascii_case(name.as_bytes())) {
            return None;
        }
        let command = services::local_commands()?.into_iter().find(|c| c.command.name.eq_ignore_ascii_case(name))?;
        let (params, backing) = options(&command.command)?;
        let id = reserve(&command)?;
        Some((command, params, backing, id, tail))
    })
    .ok()
    .flatten();
    let Some((command, params, _backing, id, tail)) = built else { return result };
    let row = descriptor(&command.command, id, &params);
    let mut desc = [0usize; DESC];
    std::mem::transmute::<usize, Describe>(r.describe)(desc.as_mut_ptr(), state, &row, locale, locale_vt);
    if desc[0] == usize::MAX {
        return result;
    }
    let mut section = [0usize; 3];
    std::mem::transmute::<usize, SectionName>(r.section_name)(section.as_mut_ptr(), locale, locale_vt, r.section_key, 8, 0);
    std::ptr::copy_nonoverlapping(desc.as_ptr(), out, DESC);
    std::ptr::copy_nonoverlapping(section.as_ptr(), out.add(DESC), 3);
    out.add(DESC + 3).cast::<u8>().write(0);
    out.add(DESC + 4).write(tail.as_ptr() as usize);
    out.add(DESC + 5).write(tail.len());
    static RESOLVED: AtomicBool = AtomicBool::new(false);
    if !RESOLVED.swap(true, Ordering::Relaxed) {
        log(&format!("commands: Phoenix lists the options of /{} ({})", command.command.name, params.len()));
    }
    result
}

/// Without this, plugin commands still run; Phoenix just doesn't list their options.
unsafe fn install_resolver(img: &Image, table: usize) -> Result<(), String> {
    let r = find_resolver(img, table)?;
    let hook = GenericDetour::<Resolve>::new(std::mem::transmute::<usize, Resolve>(r.resolve), resolve).map_err(|e| e.to_string())?;
    RESOLVER.set(r).map_err(|_| "already installed")?;
    RESOLVE_HOOK.set(hook).map_err(|_| "already installed")?;
    RESOLVE_HOOK.get().unwrap().enable().map_err(|e| e.to_string())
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
    if let Err(e) = install_resolver(img, f.table) {
        log(&format!("commands: option lists off ({e})"));
    }
    log(&format!("commands: Phoenix built-in catalogue ready ({} built-ins)", f.builtins));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use evi_plugin::extensions::{
        commands::{Argument, Branch, Subcommand},
        ui::Node,
    };

    fn sample() -> Command {
        let option = |name: &str, kind, required| Parameter { name: name.into(), description: name.into(), kind, required, choices: vec![] };
        Command {
            name: "sample".into(),
            description: "Show an example".into(),
            icon: None,
            shape: Shape::Options(vec![
                option("size", Kind::Integer { min: Some(1), max: Some(20) }, true),
                option("verbose", Kind::Boolean, false),
                option("label", Kind::Text { min: None, max: Some(32), autocomplete: false }, false),
            ]),
        }
    }

    #[test]
    fn native_option_types_and_required_flags() {
        let mut command = sample();
        let (args, _backing) = options(&command).unwrap();
        assert_eq!(args.iter().map(|row| row[10]).collect::<Vec<_>>(), [0x400000101, 0x500000000, 0x300000000]);
        let desc = descriptor(&command, FIRST_ID, &args);
        assert_eq!(desc[9], 3);
        assert_eq!(desc[10], (FIRST_ID << 8) | 1, "plugin commands must keep flag bit 0 = 1 so collect never filters them");
        assert_eq!(&args[0][..3], &[1, 1f64.to_bits() as usize, 20f64.to_bits() as usize]);
        assert_eq!(args[2][3], (32usize << 32) | 1);

        // Unblocked kinds: User(6), Channel(7), Role(8), Mentionable(9), Number(10), Attachment(11).
        let option = |name: &str, kind, required| Parameter { name: name.into(), description: name.into(), kind, required, choices: vec![] };
        let typed = Command {
            name: "typed".into(),
            description: "All option kinds".into(),
            icon: None,
            shape: Shape::Options(vec![
                option("who", Kind::User, true),
                option("chan", Kind::Channel(vec![0]), false),
                option("role", Kind::Role, false),
                option("target", Kind::Mentionable, false),
                option("ratio", Kind::Number { min: Some(0.5), max: Some(1.5) }, false),
                option("file", Kind::Attachment, false),
            ]),
        };
        let (rows, _backing) = options(&typed).unwrap();
        assert_eq!(
            rows.iter().map(|row| row[10]).collect::<Vec<_>>(),
            [0x600000101, 0x700000000, 0x800000000, 0x900000000, 0xa00000000, 0xb00000000],
        );
        assert_eq!(&rows[4][..3], &[1, 0.5f64.to_bits() as usize, 1.5f64.to_bits() as usize]);

        // Autocomplete text options emit as normal Kind::Text (type 3).
        if let Shape::Options(params) = &mut command.shape {
            params[2].kind = Kind::Text { min: None, max: None, autocomplete: true };
        }
        let (auto_rows, _auto_backing) = options(&command).expect("autocomplete command should register");
        assert_eq!(auto_rows[2][10], 0x300000000);

        // Choice-bearing commands (like /questify) register with choices appended to description.
        let questify = Command {
            name: "questify".into(),
            description: "Control Questify".into(),
            icon: None,
            shape: Shape::Options(vec![Parameter {
                name: "action".into(),
                description: "Action to run".into(),
                kind: Kind::Text { min: None, max: None, autocomplete: false },
                required: false,
                choices: vec![
                    ("Status".into(), Argument::Text("status".into())),
                    ("Fetch".into(), Argument::Text("fetch".into())),
                    ("Queue All".into(), Argument::Text("queue-all".into())),
                    ("Stop".into(), Argument::Text("stop".into())),
                    ("Open".into(), Argument::Text("open".into())),
                ],
            }]),
        };
        let (q_rows, q_backing) = options(&questify).expect("choice command should register");
        assert_eq!(q_rows.len(), 1);
        assert_eq!(q_rows[0][10], 0x300000000);
        let q_desc = unsafe {
            std::str::from_utf8(std::slice::from_raw_parts(q_rows[0][8] as *const u8, q_rows[0][9])).unwrap()
        };
        assert_eq!(q_desc, "Action to run (status | fetch | queue-all | stop | open)");
        assert_eq!(descriptor(&questify, FIRST_ID, &q_rows)[10], (FIRST_ID << 8) | 1);
        drop(q_backing);

        // Empty options and Shape::Raw keep f = 1.
        let empty = Command { name: "empty".into(), description: "No args".into(), icon: None, shape: Shape::Options(vec![]) };
        let (e_rows, _) = options(&empty).unwrap();
        assert_eq!(descriptor(&empty, FIRST_ID, &e_rows)[10], (FIRST_ID << 8) | 1);

        let raw = Command { name: "raw".into(), description: "Free text".into(), icon: None, shape: Shape::Raw };
        let (r_rows, _) = options(&raw).unwrap();
        assert_eq!(descriptor(&raw, FIRST_ID, &r_rows)[10], (FIRST_ID << 8) | 1);

        // Branches remain gated out of Phoenix's built-in table.
        command.shape = Shape::Branches(vec![Branch {
            name: "run".into(),
            description: "Run branch".into(),
            children: Children::Options(vec![]),
        }]);
        assert!(options(&command).is_none());
    }

    #[test]
    fn native_arguments_normalize_mentions_channels_and_branches() {
        let option = |name: &str, kind, required| Parameter { name: name.into(), description: name.into(), kind, required, choices: vec![] };
        let typed = Command {
            name: "inspect".into(),
            description: "Inspect entities".into(),
            icon: None,
            shape: Shape::Options(vec![
                option("who", Kind::User, true),
                option("chan", Kind::Channel(vec![2]), false),
                option("role", Kind::Role, false),
                option("target", Kind::Mentionable, false),
                option("ratio", Kind::Number { min: Some(0.0), max: Some(10.0) }, false),
            ]),
        };
        assert_eq!(
            arguments(&typed, "who:<@!123> chan:<#456> role:<@&789> target:<@42> ratio:2.5").as_deref(),
            Some("who=123 chan=456:2 role=789 target=42 ratio=2.5"),
        );
        assert_eq!(arguments(&typed, "<@123> 456").as_deref(), Some("who=123 chan=456:2"));

        let branched = Command {
            name: "manage".into(),
            description: "Manage items".into(),
            icon: None,
            shape: Shape::Branches(vec![Branch {
                name: "user".into(),
                description: "User ops".into(),
                children: Children::Group(vec![Subcommand {
                    name: "show".into(),
                    description: "Show user".into(),
                    options: vec![option("who", Kind::User, true)],
                }]),
            }]),
        };
        assert_eq!(arguments(&branched, "user show who:<@999>").as_deref(), Some("user show who=999"));
    }

    #[test]
    fn command_outcomes_route_view_and_silent() {
        let _guard = crate::ui::dialogs::TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let selected = services::test_command(sample());
        crate::ui::dialogs::clear_all();
        apply_outcome(&selected, Ok(Outcome::Silent));
        assert!(!crate::ui::dialogs::is_open());

        apply_outcome(
            &selected,
            Ok(Outcome::View {
                title: "Command Output".into(),
                root: Node::text(1, "Hello from slash command"),
            }),
        );
        let active = crate::ui::dialogs::active().expect("view dialog opened");
        assert_eq!(active.plugin_id, "test");
        assert_eq!(active.title, "Command Output");
        crate::ui::dialogs::clear_all();
        assert!(!crate::ui::dialogs::is_open());
    }

    #[test]
    fn native_arguments_use_plugin_schema() {
        let mut cmd = sample();
        for input in ["size:3 verbose:false", "size: 3 verbose: false", "3 false", "size=3 verbose=false"] {
            assert_eq!(arguments(&cmd, input).as_deref(), Some("size=3 verbose=false"));
        }
        let quoted = r#"size=1 label="a b""#;
        assert_eq!(arguments(&cmd, quoted).as_deref(), Some(quoted));
        for (input, want) in [
            ("size:1 label:two words", r#"size=1 label="two words""#),
            ("label:two  words size:1", r#"label="two  words" size=1"#),
            ("label: \"a b\" size:1", r#"label="a b" size=1"#),
            ("size:1 label:say \"hi\" now", r#"size=1 label="say \"hi\" now""#),
            ("size:1 label:see http://a.b/c", r#"size=1 label="see http://a.b/c""#),
        ] {
            assert_eq!(arguments(&cmd, input).as_deref(), Some(want), "{input}");
        }
        assert!(arguments(&cmd, "label: size:1").is_none());
        for input in ["", "size:21", "1 true\nhello", "1 other", "size:1 size:2", "size:"] {
            assert!(arguments(&cmd, input).is_none(), "{input}");
        }
        cmd.shape = Shape::Raw;
        assert_eq!(options(&cmd).unwrap().0.len(), 1);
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
    fn a_typed_name_splits_like_phoenix_splits_it() {
        assert_eq!(split_name("sample"), ("sample", ""));
        assert_eq!(split_name("sample "), ("sample", " "));
        assert_eq!(split_name("  Sample  size: 2"), ("Sample", "  size: 2"));
        assert_eq!(split_name(""), ("", ""));
        let text = "sample size:2";
        assert_eq!(split_name(text).1.as_ptr() as usize, text.as_ptr() as usize + 6);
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
        for line in ["/sample", "/Sample size:2", "/sample size:2", "/sample invalid", "/sample\ntext"] {
            assert_eq!(submit(line), [3, 42]);
        }
    }

    #[test]
    fn optional_export_style_command_zero_and_optioned_submit() {
        let export = Command {
            name: "export_messages".into(),
            description: "Export recent messages".into(),
            icon: None,
            shape: Shape::Options(vec![
                Parameter {
                    name: "count".into(),
                    description: "Number of messages".into(),
                    required: false,
                    kind: Kind::Integer { min: Some(1), max: Some(10_000) },
                    choices: vec![],
                },
                Parameter {
                    name: "format".into(),
                    description: "Output format".into(),
                    required: false,
                    kind: Kind::Text { min: None, max: Some(8), autocomplete: false },
                    choices: vec![
                        ("txt".into(), Argument::Text("txt".into())),
                        ("json".into(), Argument::Text("json".into())),
                    ],
                },
                Parameter {
                    name: "clipboard".into(),
                    description: "Copy to clipboard".into(),
                    required: false,
                    kind: Kind::Boolean,
                    choices: vec![],
                },
            ]),
        };
        let (rows, backing) = options(&export).expect("export_messages options should encode");
        assert_eq!(rows.len(), 3);
        assert_eq!(rows.iter().map(|r| r[10]).collect::<Vec<_>>(), [0x400000000, 0x300000000, 0x500000000]);
        assert_eq!(&rows[0][..3], &[1, 1f64.to_bits() as usize, 10_000f64.to_bits() as usize]);
        assert_eq!(rows[1][3], (8usize << 32) | 1);
        let desc = descriptor(&export, FIRST_ID + 1, &rows);
        assert_eq!(desc[9], 3);
        assert_eq!(desc[10], ((FIRST_ID + 1) << 8) | 1);
        drop(backing);

        assert_eq!(arguments(&export, "").as_deref(), Some(""));
        assert_eq!(arguments(&export, "   ").as_deref(), Some("   "));
        assert_eq!(arguments(&export, "count: 25").as_deref(), Some("count=25"));
        assert_eq!(arguments(&export, "format: json").as_deref(), Some("format=json"));
        assert_eq!(arguments(&export, "format: JSON").as_deref(), Some("format=json"));
        assert_eq!(arguments(&export, "clipboard: True").as_deref(), Some("clipboard=true"));
        assert_eq!(
            arguments(&export, "count:10 format:json clipboard:false").as_deref(),
            Some("count=10 format=json clipboard=false"),
        );

        let selected = services::test_command(export);
        assert!(reserve(&selected).is_some());
        let (hit, tail) = local("/export_messages   count: 5 format: json").unwrap();
        assert_eq!(hit.command.name, "export_messages");
        assert_eq!(tail, "count: 5 format: json");
        assert_eq!(arguments(&hit.command, tail).as_deref(), Some("count=5 format=json"));
    }
}
