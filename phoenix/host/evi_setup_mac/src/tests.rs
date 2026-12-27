use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};

use plist::{Dictionary, Value};

use crate::app::{self, App, TEAM};
use crate::macho::{self, Head, Signature};
use crate::patch::{self, Done, Judge};
use crate::sign::{self, Parts};
use crate::store::Store;

const LIBRARY: &str = "/Users/a b/Library/Application Support/Evi for Phoenix/current/libevi.dylib";
const INFO: &[u8] = b"info";
const SEAL: &[u8] = b"seal";

/// The smallest program the signing library takes: three segments, two libraries, `room` bytes free
fn unsigned(uuid: u8, room: usize) -> Vec<u8> {
    let name = |n: &str| {
        let mut b = n.as_bytes().to_vec();
        b.resize(16, 0);
        b
    };
    let segment = |n: &str, at: u64, vsize: u64, from: u64, size: u64, rights: u32, section: Option<u32>| {
        let mut c = Vec::new();
        for x in [0x19, 72 + if section.is_some() { 80 } else { 0 }] {
            c.extend(u32::to_le_bytes(x));
        }
        c.extend(name(n));
        for x in [at, vsize, from, size] {
            c.extend(x.to_le_bytes());
        }
        for x in [rights, rights, section.is_some() as u32, 0] {
            c.extend(x.to_le_bytes());
        }
        if let Some(from) = section {
            c.extend(name("__text"));
            c.extend(name(n));
            c.extend((at + from as u64).to_le_bytes());
            c.extend(16u64.to_le_bytes());
            for x in [from, 2, 0, 0, 0x8000_0400, 0, 0, 0] {
                c.extend(u32::to_le_bytes(x));
            }
        }
        c
    };
    let library = |p: &str| {
        let len = (24 + p.len() + 1).next_multiple_of(8);
        let mut c = Vec::new();
        for x in [0xc, len as u32, 24, 2, 0x10000, 0x10000] {
            c.extend(u32::to_le_bytes(x));
        }
        c.extend(p.as_bytes());
        c.resize(len, 0);
        c
    };
    let mut version = Vec::new();
    for x in [0x32u32, 24, 1, 0x000d_0000, 0x001b_0000, 0] {
        version.extend(x.to_le_bytes());
    }
    let mut id = [0x1b_u32.to_le_bytes(), 24_u32.to_le_bytes()].concat();
    id.extend([uuid; 16]);
    let (base, page) = (0x1_0000_0000u64, 0x4000u64);
    let commands = |from: u32| {
        vec![
            segment("__PAGEZERO", 0, base, 0, 0, 0, None),
            segment("__TEXT", base, page, 0, page, 5, Some(from)),
            segment("__LINKEDIT", base + page, page, page, 64, 1, None),
            id.clone(),
            version.clone(),
            library("/usr/lib/libSystem.B.dylib"),
            library("/usr/lib/libc++.1.dylib"),
        ]
    };
    let len: usize = commands(0).iter().map(Vec::len).sum();
    let all = commands((32 + len + room) as u32);
    let mut b = Vec::new();
    for x in [0xfeed_facfu32, 0x0100_000c, 0, 2, all.len() as u32, len as u32, 0x85, 0] {
        b.extend(x.to_le_bytes());
    }
    b.extend(all.concat());
    b.resize(32 + len + room, 0);
    b.resize(page as usize, 0x1f);
    b.resize(page as usize + 64, 0x20);
    b
}

fn theirs() -> Dictionary {
    let mut d = Dictionary::new();
    d.insert("com.apple.application-identifier".into(), "53Q6R32WPB.com.hnc.Discord".into());
    d.insert("com.apple.developer.associated-domains".into(), Value::Array(vec!["webcredentials:discord.com".into()]));
    d.insert("com.apple.security.application-groups".into(), Value::Array(vec![]));
    d.insert("com.apple.security.device.camera".into(), true.into());
    d.insert("keychain-access-groups".into(), Value::Array(vec![]));
    d
}

fn parts() -> Parts<'static> {
    Parts { info: INFO, resources: SEAL, hardened: true }
}

/// Signed as Discord's is, as far as reading it goes
fn discords(uuid: u8) -> Vec<u8> {
    sign::signed(&unsigned(uuid, 4096), "com.hnc.Discord", Some(TEAM), &theirs(), &parts()).unwrap()
}

#[test]
fn a_library_goes_after_all_others() {
    let b = unsigned(1, 4096);
    let with = macho::with_library(&b, LIBRARY).unwrap();
    let h = Head::read(&with).unwrap();
    assert_eq!(h.libraries.last(), Some(&(macho::WEAK, LIBRARY.to_owned())));
    assert_eq!(h.libraries.len(), 3);
    assert_eq!(h.evi(), Some(LIBRARY));
    assert_eq!(with.len(), b.len());
    // Only the two counts and the free room changed
    let added = (24 + LIBRARY.len() + 1).next_multiple_of(8);
    let end = 32 + u32::from_le_bytes(b[20..24].try_into().unwrap()) as usize;
    assert!((0..b.len()).filter(|i| b[*i] != with[*i]).all(|i| (16..24).contains(&i) || (end..end + added).contains(&i)));
    assert!(macho::with_library(&with, LIBRARY).is_err());
}

#[test]
fn a_program_without_room_stays_as_it_is() {
    assert!(macho::with_library(&unsigned(1, 64), LIBRARY).unwrap_err().contains("no room"));
    let mut b = unsigned(1, 4096);
    let end = 32 + u32::from_le_bytes(b[20..24].try_into().unwrap()) as usize;
    b[end + 8] = 1;
    assert!(macho::with_library(&b, LIBRARY).unwrap_err().contains("in use"));
}

#[test]
fn damaged_programs_are_refused() {
    let b = discords(1);
    for cut in [0, 3, 31, 40, 500, b.len() / 2, b.len() - 1] {
        assert!(Signature::read(&b[..cut]).is_err(), "{cut}");
    }
    // Any byte of the head as 0xff: an error or an answer, never a panic
    for i in 0..1200 {
        let mut x = b.clone();
        x[i] = 0xff;
        let _ = Head::read(&x);
        let _ = Signature::read(&x);
        let _ = macho::with_library(&x, LIBRARY);
    }
    let sig = b.len() - 1500;
    for i in (sig..b.len()).chain(0x4040..0x4400) {
        let mut x = b.clone();
        x[i] ^= 0xff;
        let _ = Signature::read(&x);
    }
}

#[test]
fn a_changed_byte_of_code_shows() {
    let mut b = discords(1);
    assert_eq!(Signature::read(&b).unwrap().team.as_deref(), Some(TEAM));
    b[0x3000] ^= 1;
    assert!(Signature::read(&b).unwrap_err().contains("page 3"));
}

#[test]
fn the_new_signature_keeps_only_what_it_may() {
    let done = sign::with_evi(&discords(1), LIBRARY, &parts()).unwrap();
    let s = Signature::read(&done).unwrap();
    assert_eq!((s.flags, s.team, s.id.as_str()), (macho::ADHOC | macho::RUNTIME, None, "com.hnc.Discord"));
    let names: Vec<_> = s.entitlements.keys().map(String::as_str).collect();
    assert!(names.contains(&"com.apple.security.device.camera"));
    assert!(names.contains(&"com.apple.security.cs.disable-library-validation"));
    assert!(names.iter().all(|n| n.starts_with("com.apple.security.") && !n.contains("application-groups")));
    assert_eq!(sign::lost(&theirs()).len(), 4);
    let plain = sign::with_evi(&discords(1), LIBRARY, &Parts { hardened: false, ..parts() }).unwrap();
    assert_eq!(Signature::read(&plain).unwrap().flags, macho::ADHOC);
}

struct Mac(PathBuf);

impl Drop for Mac {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl Mac {
    fn new(name: &str) -> Mac {
        let dir = std::env::temp_dir().join(format!("evi-setup-mac-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Mac(dir)
    }

    /// An app as Discord's is laid out
    fn app(&self, name: &str, uuid: u8) -> App {
        let c = self.0.join("Applications").join(name).join("Contents");
        for d in ["MacOS", "_CodeSignature", "Resources", "Helpers/Discord Helper (Crash Handler).app"] {
            fs::create_dir_all(c.join(d)).unwrap();
        }
        let mut info = Dictionary::new();
        for (k, v) in [("CFBundleIdentifier", "com.hnc.Discord"), ("CFBundleExecutable", "Discord"), ("CFBundleShortVersionString", "2.0.1")] {
            info.insert(k.into(), v.into());
        }
        plist::to_file_xml(c.join("Info.plist"), &info).unwrap();
        fs::write(c.join("_CodeSignature/CodeResources"), SEAL).unwrap();
        self.update(&c.join("MacOS/Discord"), uuid);
        App::at(c.parent().unwrap()).unwrap()
    }

    fn update(&self, program: &Path, uuid: u8) {
        let _ = fs::remove_file(program);
        fs::write(program, discords(uuid)).unwrap();
    }

    fn store(&self) -> Store {
        let s = Store::of(&self.0);
        s.make().unwrap();
        s
    }
}

const FINE: Judge = Judge { discords: &|_| Ok(()), whole: &|_| Ok(()) };

#[test]
fn in_and_out_leaves_the_app_as_it_was() {
    let mac = Mac::new("inout");
    let (app, store) = (mac.app("Discord.app", 1), mac.store());
    let before = fs::read(&app.program).unwrap();
    assert_eq!(patch::put_in(&app, &store, Path::new(LIBRARY), true, &FINE), Ok(Done::PutIn));
    assert_eq!(app.head().unwrap().evi(), Some(LIBRARY));
    assert_eq!(patch::put_in(&app, &store, Path::new(LIBRARY), true, &FINE), Ok(Done::Already));
    // From another folder than the last time
    assert_eq!(patch::put_in(&app, &store, Path::new("/x/libevi.dylib"), true, &FINE), Ok(Done::PutIn));
    assert_eq!(patch::take_out(&app, &store), Ok(Done::TakenOut));
    assert_eq!(patch::take_out(&app, &store), Ok(Done::WasOut));
    assert_eq!(fs::read(&app.program).unwrap(), before);
    let there: Vec<_> = fs::read_dir(app.program.parent().unwrap()).unwrap().flatten().map(|e| e.file_name()).collect();
    assert_eq!(there, ["Discord"]);
    assert_eq!(fs::read_dir(store.0.join("originals")).unwrap().count(), 0);
}

#[test]
fn an_updated_discord_gets_evi_again_and_the_old_original_goes() {
    let mac = Mac::new("update");
    let (app, store) = (mac.app("Discord.app", 1), mac.store());
    patch::put_in(&app, &store, Path::new(LIBRARY), true, &FINE).unwrap();
    mac.update(&app.program, 2);
    assert_eq!(patch::take_out(&app, &store), Ok(Done::WasOut));
    assert_eq!(patch::put_in(&app, &store, Path::new(LIBRARY), true, &FINE), Ok(Done::PutIn));
    assert!(store.original(&[1; 16]).is_dir());
    patch::sweep(&store);
    assert!(!store.original(&[1; 16]).exists() && store.original(&[2; 16]).is_dir());
    // Discord deleted by the user
    fs::remove_dir_all(&app.path).unwrap();
    patch::sweep(&store);
    assert!(!store.original(&[2; 16]).exists());
}

#[test]
fn what_macos_refuses_is_put_back() {
    let mac = Mac::new("refused");
    let (app, store) = (mac.app("Discord.app", 1), mac.store());
    let before = fs::read(&app.program).unwrap();
    let seen = RefCell::new(None);
    let judge = Judge {
        discords: &|_| Ok(()),
        whole: &|p| {
            *seen.borrow_mut() = App::at(p).unwrap().head().unwrap().evi().map(str::to_owned);
            Err("no".into())
        },
    };
    assert!(patch::put_in(&app, &store, Path::new(LIBRARY), true, &judge).is_err());
    assert_eq!(seen.into_inner().as_deref(), Some(LIBRARY));
    assert_eq!(fs::read(&app.program).unwrap(), before);
}

#[test]
fn an_app_changed_by_others_is_left_alone() {
    let mac = Mac::new("others");
    let (app, store) = (mac.app("Discord.app", 1), mac.store());
    assert!(patch::put_in(&app, &store, Path::new(LIBRARY), true, &Judge { discords: &|_| Err("changed".into()), whole: &|_| Ok(()) }).is_err());
    let own = sign::signed(&unsigned(1, 4096), "com.hnc.Discord", None, &theirs(), &parts()).unwrap();
    fs::write(&app.program, own).unwrap();
    assert!(patch::put_in(&app, &store, Path::new(LIBRARY), true, &FINE).unwrap_err().contains("wasn't signed by Discord"));
}

#[test]
fn a_lost_or_wrong_original_is_never_put_in() {
    let mac = Mac::new("lost");
    let (app, store) = (mac.app("Discord.app", 1), mac.store());
    patch::put_in(&app, &store, Path::new(LIBRARY), true, &FINE).unwrap();
    let with = fs::read(&app.program).unwrap();
    for wrong in [discords(2), with.clone(), Vec::new()] {
        fs::write(store.original(&[1; 16]).join("Discord"), wrong).unwrap();
        assert!(patch::take_out(&app, &store).unwrap_err().contains("discord.com"));
        assert_eq!(fs::read(&app.program).unwrap(), with);
    }
}

#[test]
fn only_phoenix_is_found() {
    let mac = Mac::new("find");
    let app = mac.app("Discord.app", 1);
    let deep = mac.0.join("Library/Application Support/discord/phoenix-2.0.1");
    fs::create_dir_all(&deep).unwrap();
    let classic = mac.app("Old.app", 1);
    fs::write(classic.path.join("Contents/Resources/app.asar"), "").unwrap();
    fs::rename(mac.app("Two.app", 1).path, deep.join("Discord.app")).unwrap();
    let mine: Vec<_> = app::places(&mac.0).into_iter().filter(|p| p.0.starts_with(&mac.0)).collect();
    let found: Vec<_> = app::find(&mine).into_iter().map(|a| a.path).collect();
    assert_eq!(found, [app.path, deep.join("Discord.app")]);
}

#[test]
fn a_discord_that_never_keeps_evi_is_given_up() {
    let mac = Mac::new("tired");
    let store = mac.store();
    for _ in 0..3 {
        assert!(!store.tired_of(&[1; 16]));
        store.remember(&[1; 16]).unwrap();
    }
    assert!(store.tired_of(&[1; 16]) && !store.tired_of(&[2; 16]));
    store.forget();
    assert!(!store.tired_of(&[1; 16]));
}

#[test]
fn the_agent_starts_evi_from_its_own_folder() {
    let store = Store(PathBuf::from("/Users/a & b/Evi"));
    let made = crate::mac::agent(&store, &["/Applications".into()]).unwrap();
    let d: Dictionary = plist::from_bytes(&made).unwrap();
    let run: Vec<_> = d["ProgramArguments"].as_array().unwrap().iter().filter_map(|v| v.as_string()).collect();
    assert_eq!(run, [store.program().to_str().unwrap(), "heal"]);
    assert_eq!(d["WatchPaths"].as_array().unwrap().len(), 1);
}

/// On Discord's own app (or a folder that has the few files of it this reads):
/// EVI_MAC_APP=<Discord.app> cargo test --release -- --ignored
#[test]
#[ignore]
fn discords_own_program() {
    let app = PathBuf::from(std::env::var("EVI_MAC_APP").unwrap()).join("Contents");
    let read = |p: &str| fs::read(app.join(p)).unwrap();
    let (program, info, seal) = (read("MacOS/Discord"), read("Info.plist"), read("_CodeSignature/CodeResources"));
    let theirs = Signature::read(&program).unwrap();
    assert_eq!(theirs.team.as_deref(), Some(TEAM));
    let parts = Parts { info: &info, resources: &seal, hardened: true };
    let done = sign::with_evi(&program, LIBRARY, &parts).unwrap();
    // The seal and the Info.plist Discord signed are the ones the new signature has
    let ours = Signature::read(&done).unwrap();
    assert_eq!((ours.info, ours.resources), (theirs.info, theirs.resources));
    println!("lost: {:?}\nkept: {:?}", sign::lost(&theirs.entitlements), ours.entitlements.keys().collect::<Vec<_>>());
    // Up to the signature (in the last megabyte) only the commands at the start are different
    let code = program.len() - (1 << 20);
    assert!(done[macho::HEAD..code] == program[macho::HEAD..code]);
    println!("{} bytes, before {}", done.len(), program.len());
    if let Ok(out) = std::env::var("EVI_MAC_OUT") {
        fs::write(out, done).unwrap();
    }
}
