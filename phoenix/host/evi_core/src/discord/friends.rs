//! The count belongs to a gateway session. Presence updates don't name that session.
use super::{id, Msg, Obj, State, STATE};
use serde::Deserialize;
use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};

pub(super) const EVENTS: [&str; 4] = ["READY_SUPPLEMENTAL", "PRESENCE_UPDATE", "RELATIONSHIP_REMOVE", "RELATIONSHIP_ADD"];

#[derive(Deserialize)]
struct Snapshot { merged_presences: Presences }
#[derive(Deserialize)]
struct Presences { friends: Vec<Presence> }
#[derive(Deserialize)]
struct Presence {
    user_id: Option<String>,
    user: Option<Obj>,
    guild_id: Option<String>,
    #[serde(default)]
    status: Option<String>,
}

/// Running plugins that could ask for the count. At 0 presences aren't read.
static USED_BY: AtomicUsize = AtomicUsize::new(0);

pub(crate) fn start_use() {
    USED_BY.fetch_add(1, Ordering::SeqCst);
}

/// The count is unknown after the last use, until the next READY_SUPPLEMENTAL someone waits for.
pub(crate) fn end_use() {
    if USED_BY.fetch_sub(1, Ordering::SeqCst) == 1 {
        if let Some(s) = STATE.write().unwrap_or_else(|e| e.into_inner()).as_mut() {
            s.online = None;
        }
    }
}

pub(super) fn wants(event: &str) -> bool {
    USED_BY.load(Ordering::SeqCst) != 0 && EVENTS.contains(&event)
}

fn apply(online: &mut HashSet<u64>, p: Presence) {
    if p.guild_id.is_some() { return; }
    let Some(uid) = p.user_id.or_else(|| p.user.map(|u| u.id)).as_deref().and_then(id).filter(|v| *v != 0) else { return };
    match p.status.as_deref() {
        Some("online" | "idle" | "dnd") => { online.insert(uid); }
        Some("offline" | "invisible") => { online.remove(&uid); }
        _ => (),
    }
}

#[derive(Deserialize)]
struct Relationship { id: String, #[serde(rename = "type")] kind: Option<u8> }

pub(super) fn read(event: &str, buf: &[u8]) -> Result<(), String> {
    let mut state = STATE.write().unwrap_or_else(|e| e.into_inner());
    if let Some(s) = state.as_mut() { update(s, event, buf).map_err(|e| e.to_string())?; }
    Ok(())
}

fn update(state: &mut State, event: &str, buf: &[u8]) -> serde_json::Result<()> {
    if state.users.len() != 1 { return Ok(()); }
    if event == "READY_SUPPLEMENTAL" {
        state.online = None;
        let snapshot: Msg<Snapshot> = serde_json::from_slice(buf)?;
        let mut online = HashSet::new();
        for p in snapshot.d.merged_presences.friends { apply(&mut online, p); }
        state.online = Some(online);
    } else if let Some(online) = &mut state.online {
        if event == "PRESENCE_UPDATE" {
            apply(online, serde_json::from_slice::<Msg<Presence>>(buf)?.d);
        } else {
            let rel = serde_json::from_slice::<Msg<Relationship>>(buf)?.d;
            if event == "RELATIONSHIP_REMOVE" || rel.kind != Some(1) {
                if let Some(uid) = id(&rel.id) { online.remove(&uid); }
            }
        }
    }
    Ok(())
}

pub fn online() -> Option<usize> {
    let state = super::state();
    let s = state.as_ref()?;
    let [user] = s.users.as_slice() else { return None };
    (user.seq == super::READY_SEQ.load(std::sync::atomic::Ordering::SeqCst)).then_some(s.online.as_ref()?.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn friends_only_and_only_one_account() {
        let mut s = State::default();
        let account = |n: u64| super::super::User { id: n.to_string(), seq: n, names: vec![] , avatar: None };
        s.users.push(account(1));
        let online = br#"{"d":{"user":{"id":"5"},"status":"online"}}"#;
        update(&mut s, "PRESENCE_UPDATE", online).unwrap();
        assert!(s.online.is_none());
        let ready = br#"{"d":{"merged_presences":{"friends":[{"user_id":"3","status":"idle"},{"user_id":"3","status":"dnd"},{"user_id":"4","status":"offline"}]}}}"#;
        update(&mut s, "READY_SUPPLEMENTAL", ready).unwrap();
        update(&mut s, "PRESENCE_UPDATE", br#"{"d":{"guild_id":"2","user":{"id":"3"},"status":"offline"}}"#).unwrap();
        update(&mut s, "PRESENCE_UPDATE", online).unwrap();
        assert_eq!(s.online, Some(HashSet::from([3, 5])));
        update(&mut s, "RELATIONSHIP_REMOVE", br#"{"d":{"id":"3"}}"#).unwrap();
        assert_eq!(s.online, Some(HashSet::from([5])));
        update(&mut s, "READY_SUPPLEMENTAL", ready).unwrap();
        assert_eq!(s.online, Some(HashSet::from([3])));
        s.users.push(account(2));
        s.online = None;
        update(&mut s, "READY_SUPPLEMENTAL", ready).unwrap();
        assert_eq!(s.online, None);
    }
}
