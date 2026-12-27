use super::*;
use std::collections::BTreeSet;

pub(in crate::native_ui) fn group() -> Group {
    Group { name: "native_dm_list", active: &READY, texts: &["dm-spacer", "dm-empty", "dm"], files: &[], find }
}

/// How many of Phoenix's functions ask which messages the list has. Each has to go by the same order
const ASKS: usize = 5;

fn find(r: &Reader) -> Result<Found, String> {
    let list = r.with(&["dm-spacer", "dm-empty"])?;
    let end = list.code.len();
    // (list, app) -> the channels, as Phoenix sorted them
    let ids = r.callee(&list, 0, end, "which messages the list has", |t| r.body(t).len() <= 192 && r.has(t, &["83 7b 30 07", "48 8b 83 68 02 00 00", "48 8b 48 10 48 8b 41 18 48 8b 51 20"]))?;
    let asked: Vec<usize> = r.calls(&list, 0, end).into_iter().filter(|c| c.1 == ids).map(|c| c.0).collect();
    let [for_keys, _, for_copy] = asked[..] else { return Err(format!("the list asks {} times which messages it has", asked.len())) };
    // First for the rows' keys: (keys, first, end)
    let (i, keys) = r.next_call(&list, for_keys)?;
    let keys_site = list.still(i)?;
    let ends = list.code[for_keys..i].iter().any(|c| c.mnemonic() == Mnemonic::Lea && c.op0_register() == Register::RDX && c.memory_base() == Register::RAX && c.memory_index() == Register::RDX && c.memory_index_scale() == 8);
    if !ends || i - for_keys > 6 || r.uses(&*r.function(keys)?, "dm").len() != 1 {
        return Err("the rows' keys aren't made as they were".into());
    }
    // Last for a copy that isn't shown: 8 bytes each, wherever they start
    let (i, _) = r.next_call(&list, for_copy)?;
    if list.code[for_copy..i].iter().filter(|c| immediate(c) == Some(8)).count() != 2 {
        return Err("the list's copy isn't made as it was".into());
    }
    let mut sites = vec![Site::new(keys_site, keys, sync_keys as *const ())];
    let mut whose = BTreeSet::new();
    for at in r.img.find_calls(ids) {
        let f = r.function(at)?;
        whose.insert(f.start);
        let i = f.at(at).ok_or("what asks for the list can't be read")?;
        if f.start != list.start || i != for_keys && i != for_copy {
            sites.push(Site::new(f.still(i)?, ids, visible_ids as *const ()));
        }
    }
    if whose.len() != ASKS {
        return Err(format!("{} things ask which messages the list has", whose.len()));
    }
    Ok(Found { places: vec![(IDS, ids), (KEYS, keys)], offsets: vec![], sites })
}
