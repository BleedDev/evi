//! Where the Mac's Phoenix sends a gateway event to its client (see inject.rs, which has the other
//! systems' own searches): the function that logs "gateway: client behind, reading paused" adds each
//! event's size to the backpressure counter (`add x8, x20, #0x10; ldadd x1, x8, [x8]`) and calls the send
//! next. Every such place must call the same function, and that function must be the tokio channel send
//! Evi's events are made for.

use crate::image::code_arm64::jump;
use crate::scan::Image;

/// Instructions from adding the size to the call (13 to 15 so far)
const SOON: usize = 40;

pub fn find(img: &Image) -> Result<usize, String> {
    img.memo_one("inject:send1", "the event send", |f| is_send(img, f), || search(img))
}

fn search(img: &Image) -> Result<usize, String> {
    let s = img.find_rdata(b"gateway: client behind, reading paused").ok_or("the gateway's backpressure log line wasn't found")?;
    let tasks: std::collections::BTreeSet<usize> = img.find_leas(&[s]).into_iter().filter_map(|l| img.function_start(l)).collect();
    if tasks.len() != 1 {
        return Err(format!("the gateway task: {} candidates", tasks.len()));
    }
    let (start, end) = tasks.first().and_then(|&t| img.function_bounds(t)).ok_or("the gateway task has no bounds")?;
    let code = img.words(start, end);
    let mut sends = std::collections::BTreeSet::new();
    for i in 1..code.len() {
        if !counts(code[i - 1], code[i]) {
            continue;
        }
        let call = (i..code.len().min(i + SOON)).map(|k| start + 4 * k).find(|&a| jump(code[(a - start) / 4], a).is_some()).ok_or("no send after an event's size")?;
        sends.insert(img.goes_to(call).ok_or("an event's send can't be followed")?);
    }
    match (sends.len(), sends.first()) {
        (1, Some(&send)) if is_send(img, send) => Ok(send),
        (1, _) => Err("the event send isn't the tokio channel send this was made for".into()),
        (n, _) => Err(format!("the event send: {n} candidates")),
    }
}

/// `add xN, x, #0x10` and `ldadd x, x, [xN]`
fn counts(before: u32, w: u32) -> bool {
    before & 0xffff_fc00 == 0x9100_4000 && w & 0xffe0_fc00 == 0xf820_0000 && w >> 5 & 31 == before & 31
}

/// It keeps where the result goes and the event, takes the channel from its first argument (`ldr xN,
/// [x0]`), and reaches the channel's counter, list and waker (+0x1c8, +0x80, +0x100)
fn is_send(img: &Image, f: usize) -> bool {
    let Some((start, end)) = img.function_bounds(f) else { return false };
    let code = img.words(start, end.min(start + 0x140));
    let has = |is: u32| code.iter().any(|w| w & !31 == is);
    let Some(channel) = code.iter().take(16).find(|&w| w & !31 == 0xf940_0000).map(|w| w & 31) else { return false };
    let reaches = |n: u32| has(0x9100_0000 | n << 10 | channel << 5);
    start == f && has(0xaa08_03e0) && has(0xaa01_03e0) && reaches(0x1c8) && reaches(0x80) && reaches(0x100)
}
