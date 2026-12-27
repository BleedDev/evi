//! The DMs' names, for sorting by them: read from Evi's stores by a timer, never while the list is drawn.

use std::collections::{HashMap, HashSet};
use std::num::NonZeroU64;

use evi_plugin::extensions::stores::{BatchEntityLookup, ChannelSummary, EntityKind, EntityLookup, Relationship, StoreKind, UserSummary, MAX_BATCH_IDS};
use evi_plugin::extensions::Query;
use evi_plugin::Evi;

/// A DM's place by its name: a key that sorts as desktop's collator does, and its last message, the latest first
type Place = (String, std::cmp::Reverse<u64>);

#[derive(Default)]
pub struct Names {
    places: HashMap<u64, Place>,
    /// Whose names those are, and the DMs themselves
    about: HashSet<u64>,
}

/// As the list shows it: a group's name, or its people's nicknames or names
fn name(dm: &ChannelSummary, nicknames: &HashMap<u64, String>, people: &HashMap<u64, String>) -> String {
    let given = |name: &Option<String>| name.clone().filter(|n| !n.is_empty());
    given(&dm.name).unwrap_or_else(|| {
        let names: Vec<&str> = dm.recipient_ids.iter().filter_map(|id| nicknames.get(id).or_else(|| people.get(id))).map(String::as_str).filter(|n| !n.is_empty()).collect();
        names.join(", ")
    })
}

impl Names {
    /// None while the stores have nothing yet
    pub fn read(evi: Evi, dms: &[u64]) -> Option<Names> {
        let mut channels: Vec<ChannelSummary> = Vec::new();
        let dms: Vec<NonZeroU64> = dms.iter().filter_map(|id| NonZeroU64::new(*id)).collect();
        for ids in dms.chunks(MAX_BATCH_IDS) {
            let items = ids.iter().map(|id| EntityLookup::new(EntityKind::Channel, *id)).collect();
            channels.extend(evi.query::<Vec<Option<ChannelSummary>>>(Query::Entities(BatchEntityLookup { items })).ok()?.into_iter().flatten());
        }
        let relations = evi.store_snapshot::<Vec<Relationship>>(StoreKind::Relationships).ok()?;
        let nicknames: HashMap<u64, String> = relations.into_iter().filter_map(|r| Some((r.user_id, r.nickname.filter(|n| !n.is_empty())?))).collect();
        let mut ids: Vec<NonZeroU64> = channels.iter().flat_map(|c| &c.recipient_ids).filter_map(|id| NonZeroU64::new(*id)).collect();
        ids.sort_unstable();
        ids.dedup();
        let mut people = HashMap::new();
        for ids in ids.chunks(MAX_BATCH_IDS) {
            let users = evi.store_snapshot::<Vec<UserSummary>>(StoreKind::Users { user_ids: ids.to_vec() }).ok()?;
            people.extend(users.into_iter().map(|u| (u.id, u.global_name.filter(|n| !n.is_empty()).unwrap_or(u.username))));
        }
        let names: Vec<String> = channels.iter().map(|c| name(c, &nicknames, &people)).collect();
        let keys = keys(evi, &names);
        let about = dms.iter().chain(&ids).map(|id| id.get()).collect();
        let places = channels.iter().zip(keys).map(|(c, key)| (c.id, (key, std::cmp::Reverse(c.last_message_id.unwrap_or(0))))).collect();
        Some(Names { places, about })
    }

    pub fn is_about(&self, id: u64) -> bool {
        self.about.contains(&id)
    }

    /// One it doesn't know has no name, as on desktop
    pub fn sort(&self, dms: &mut [u64]) {
        dms.sort_by(|a, b| self.places.get(a).cmp(&self.places.get(b)));
    }
}

/// Without Windows' own way to sort, which only an old one lacks: by the letters
fn keys(evi: Evi, names: &[String]) -> Vec<String> {
    let mut keys = Vec::new();
    // At most 9 names of 32 letters each: a few at a time stay within what Evi takes at once
    for some in names.chunks(32) {
        let some = some.iter().map(|n| n.chars().take(250).collect()).collect();
        match evi.sort_keys(None, some) {
            Ok(k) => keys.extend(k),
            Err(_) => return names.iter().map(|n| n.to_lowercase()).collect(),
        }
    }
    keys
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn made(names: &[(u64, &str)]) -> Names {
        let places = names.iter().map(|(id, name)| (*id, (name.to_string(), std::cmp::Reverse(*id)))).collect();
        Names { places, about: names.iter().map(|(id, _)| *id).collect() }
    }

    #[test]
    fn a_dms_name_is_the_lists() {
        let nicknames = HashMap::from([(1, "Rob".to_string())]);
        let people = HashMap::from([(1, "Robin".to_string()), (2, "Ash".to_string())]);
        let dm = |name: Option<&str>, who: &[u64]| ChannelSummary { name: name.map(Into::into), recipient_ids: who.to_vec(), ..Default::default() };
        let said = |dm| name(&dm, &nicknames, &people);
        assert_eq!([said(dm(None, &[1])), said(dm(Some(""), &[2, 1, 9])), said(dm(Some("Team"), &[1])), said(dm(None, &[]))], ["Rob", "Ash, Rob", "Team", ""]);
    }

    #[test]
    fn sorts_by_name_and_the_latest_first_among_the_same() {
        let mut dms = [7, 1, 2, 3, 4];
        made(&[(1, "b"), (2, "a"), (3, "b"), (4, "c")]).sort(&mut dms);
        assert_eq!(dms, [7, 2, 3, 1, 4]);
    }
}
