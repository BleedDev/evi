use super::*;

pub(in crate::native_ui) fn group() -> Group {
    Group {
        name: "native_channel_pins",
        active: &READY,
        texts: &["rail-guild", "ch-name", "sidebar-channel", "ch", "ch-actions-slot", "friend-row-item", "friend-row-extras", "friend-name"],
        files: &[],
        find,
    }
}

/// Where a server's icon in the rail has the server and its name in the frame: they're put there one
/// after the other, `mov [id],r; mov s,[server]; mov n,[s+at]; lock inc [n]; jle; mov l,[s+at+8];
/// mov [name],n; mov [name+8],l`
fn guild_in_frame(f: &Function) -> Result<(i32, i32, usize), String> {
    let mut found = Vec::new();
    for w in 0..f.code.len().saturating_sub(7) {
        let c = &f.code[w..w + 8];
        let load = |i: &Instruction| i.mnemonic() == Mnemonic::Mov && i.op0_kind() == OpKind::Register && i.op1_kind() == OpKind::Memory;
        let shape = is_store(&c[0]) && load(&c[1]) && load(&c[2]) && c[3].has_lock_prefix() && c[3].mnemonic() == Mnemonic::Inc && load(&c[5]) && is_store(&c[6]) && is_store(&c[7]);
        let (Some(id), Some(server), Some(name), Some(len)) = (slot(&c[0]), slot(&c[1]), slot(&c[6]), slot(&c[7])) else { continue };
        let s = c[1].op0_register();
        if !shape || c[2].memory_base() != s || c[5].memory_base() != s || c[3].memory_base() != c[2].op0_register() || c[5].memory_displacement64() != c[2].memory_displacement64() + 8 {
            continue;
        }
        if c[6].op1_register() != c[2].op0_register() || c[7].op1_register() != c[5].op0_register() || len != name + 8 {
            continue;
        }
        // The id is read once, when the function starts, from the same server
        let r = c[0].op1_register();
        let Some(put) = f.stores(server).first().copied().filter(|&k| k < 60) else { continue };
        let Some(read) = (put..w.min(put + 8)).find(|&k| load(&f.code[k]) && f.code[k].op0_register() == r && f.code[k].memory_base() == f.code[put].op1_register()) else { continue };
        // 32 bytes after the name, a number Discord gives servers
        if f.holds(r, read, w) && f.code[read].memory_displacement64() == c[2].memory_displacement64() + 32 {
            found.push((id, name, w + 7));
        }
    }
    one(found, || "a server's icon".into())
}

fn find(r: &Reader) -> Result<Found, String> {
    let [_, _, any, _] = crate::native_rows::arena(r)?;
    let rail = r.with(&["rail-guild"])?;
    let (id, name, put) = guild_in_frame(&rail)?;
    // It ends by handing its element on, through a function that only goes on to the one that takes any
    let (i, handed) = r.call(&rail, put, rail.code.len(), "where a server's icon is done", |t| t == any || r.body(t).starts_with(&[0xff, 0x25]) && r.img.goes_to(t) == Some(any))?;
    for at in [id, name, name + 8] {
        rail.lent(at, i)?;
    }
    let rail_site = rail.still(i)?;

    let (rows, key, channel) = labels::linux::channel_row(r)?;
    let (i, boxed) = r.call(&rows, key, rows.code.len(), "where a channel's row is a box", |t| r.body(t).len() <= 96 && r.has(t, &["c6 80 7d 02 00 00 05", "ba 88 00 00 00"]))?;
    rows.lent(channel, i)?;
    let row_site = rows.still(i)?;

    let (kept, key, _) = labels::linux::kept_row(r)?;
    let (i, keyed) = r.next_call(&kept, key)?;
    let kept_site = kept.still(i)?;
    Ok(Found {
        // (the one it goes on to, which a person's row also needs)
        places: vec![(ARENA_ANY, any), (ROW_BOX, boxed), (ROW_KEY, keyed)],
        offsets: vec![],
        sites: vec![
            Site::with(rail_site, handed, guild as *const (), vec![Extra::Value(Arg::Third, id), Extra::Address(Arg::Fourth, name)]),
            Site::with(row_site, boxed, super::channel as *const (), vec![Extra::Value(Arg::Third, channel)]),
            Site::new(kept_site, keyed, retained as *const ()),
        ],
    })
}
