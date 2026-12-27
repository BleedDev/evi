use super::*;
use crate::native_rows;
use std::rc::Rc;

pub(in crate::native_ui) fn group() -> Group {
    Group {
        name: "lookup",
        active: &READY,
        texts: &["dm-name", "dm-name-box", "dm", "ch-name", "sidebar-channel", "ch", "ch-actions-slot", "friend-row-item", "friend-row-extras", "friend-name"],
        files: &[],
        find,
    }
}

/// A channel's row in a server that's drawn anew each time: its key's place, and where its frame has
/// the channel
pub(in crate::native_ui) fn channel_row(r: &Reader) -> Result<(Rc<Function>, usize, i32), String> {
    let f = r.with(&["ch-name", "sidebar-channel", "ch"])?;
    let key = one(r.uses(&f, "ch").into_iter().filter(|&i| f.keyed(i).is_ok()).collect(), || "a channel row's key".into())?;
    let channel = f.keyed(key)?;
    Ok((f, key, channel))
}

/// The row that's kept between frames: its key's place, and where its frame has the channel
pub(in crate::native_ui) fn kept_row(r: &Reader) -> Result<(Rc<Function>, usize, i32), String> {
    let f = r.with(&["ch-actions-slot", "sidebar-channel", "ch"])?;
    let key = one(r.uses(&f, "ch"), || "a kept channel row's key".into())?;
    // (row, text, its length, channel)
    let (call, _) = r.next_call(&f, key)?;
    let channel = f.from_frame(call, Register::RCX).ok_or("a kept channel row's channel isn't from its frame")?;
    f.lent(channel, call)?;
    Ok((f, key, channel))
}

/// Where the row's first argument is for as long as it's built, and the call that gives the row its
/// name, which is that argument's
fn kept_name(r: &Reader, f: &Function) -> Result<(usize, usize, Register, i32), String> {
    let first = (0..f.code.len().min(40)).find(|&k| f.code[k].mnemonic() == Mnemonic::Mov && f.code[k].op1_kind() == OpKind::Register && f.code[k].op1_register() == Register::RDI);
    let first = first.filter(|&k| f.holds(Register::RDI, 0, k)).ok_or("a kept channel row doesn't keep its channel")?;
    let model = f.code[first].op0_register();
    let mut found = Vec::new();
    for i in 1..f.code.len() {
        // Its name is copied: a long one (0x19) counts who has it
        let c = &f.code[i];
        if c.mnemonic() != Mnemonic::Cmp || c.op0_kind() != OpKind::Memory || c.memory_base() != model || c.op1_kind() != OpKind::Immediate8 || c.immediate8() != 0x19 {
            continue;
        }
        let Ok((call, t)) = r.next_call(f, i) else { continue };
        // (row, text) -> row, into the row's style
        if r.has(t, &["48 8b 4e 10", "83 ?? 50", "0f 11"]) && f.holds(model, first, call) {
            found.push((call, t, model, c.memory_displacement64() as i32));
        }
    }
    one(found, || "a kept channel row's name".into())
}

/// A friend's name in the frame (its text, then how long it is), and the first call after it's there
fn friend_name(r: &Reader, f: &Function, user: i32) -> Result<(usize, usize, i32), String> {
    let i = one(r.uses(f, "friend-name"), || "a friend's name".into())?;
    // The name is copied: `mov r,[text]; lock inc [r]; jle; mov n,[its length]`
    let count = (i..f.code.len().min(i + 16)).find(|&k| f.code[k].has_lock_prefix() && f.code[k].mnemonic() == Mnemonic::Inc).ok_or("a friend's name isn't copied")?;
    let name = f.from_frame(count, f.code[count].memory_base()).ok_or("a friend's name isn't from the frame")?;
    if !f.code[count..count + 4].iter().any(|c| slot(c) == Some(name + 8)) {
        return Err("a friend's name has no length".into());
    }
    // (its key is written from the user's id, by its address)
    let last = f.lent(user, count)?.max(f.kept(name, count)?).max(f.kept(name + 8, count)?);
    let (call, t) = r.next_call(f, last)?;
    if !r.ignores(t, &[Register::RDX, Register::RCX, Register::R8, Register::R9]) {
        return Err("what a friend's row calls first takes more than it did".into());
    }
    Ok((call, t, name))
}

fn find(r: &Reader) -> Result<Found, String> {
    let (dms, key, channel) = native_rows::dm_row(r)?;
    let (i, dm_new) = r.next_call(&dms, key)?;
    dms.lent(channel, i)?;
    let dm_site = dms.still(i)?;
    let dm_text = r.taken_at(&dms, key);
    let (rows, key, channel) = channel_row(r)?;
    let (i, row_new) = r.next_call(&rows, key)?;
    rows.lent(channel, i)?;
    let row_site = rows.still(i)?;
    let row_text = r.taken_at(&rows, key);
    // (out, key, name): the key and the name are copied out of the frame
    for (what, t) in [("DM", dm_new), ("channel", row_new)] {
        if !r.has(t, &["48 8b 46 20", "0f 10 06", "0f 10 4e 10"]) {
            return Err(format!("a {what} row's first element isn't made as it was"));
        }
    }
    let (retained_row, _, channel) = kept_row(r)?;
    let (i, named, model, name) = kept_name(r, &retained_row)?;
    let retained_site = retained_row.still(i)?;
    let (friends, user) = native_rows::friend_row(r)?;
    let (i, first, friend_name) = friend_name(r, &friends, user)?;
    let friend_site = friends.still(i)?;
    Ok(Found {
        places: vec![(DM, dm_new), (ROW, row_new), (RETAINED, named), (FRIEND, first), (0x1427_2df6, dm_text), (0x1463_8300, row_text)],
        offsets: vec![],
        sites: vec![
            Site::new(dm_site, dm_new, dm as *const ()),
            Site::new(row_site, row_new, super::channel as *const ()),
            Site::with(retained_site, named, retained as *const (), vec![Extra::Value(Arg::Third, channel), Extra::Field(Arg::Fourth, model, name)]),
            Site::with(friend_site, first, friend as *const (), vec![Extra::Value(Arg::Third, user), Extra::Address(Arg::Fourth, friend_name)]),
        ],
    })
}
