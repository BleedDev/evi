//! atlas make <Discord.exe> <out>: what Evi's hooks need, from the build they were written against.
//! atlas check <atlas> <Discord.exe>...: finds it all in other builds and says how sure it is.
//! On Linux the programs are discord-phoenix, and there's one more:
//! atlas agree <program> <its answers> <program> <its answers>: whether the functions Evi's rules find in
//! one build (what `probe` keeps, scans.rs) are the ones they find in another, going by the code instead.
#[cfg(any(windows, target_os = "linux"))]
use evi_core::places::{atlas::Atlas, code::Program, find, wanted};
#[cfg(any(windows, target_os = "linux"))]
use std::{collections::BTreeSet, path::Path, time::Instant};

/// The answers in a file of scans.rs that are one function each, by what was asked. Not those asked by an
/// address, which is another in each build
#[cfg(target_os = "linux")]
fn functions(p: &Program, answers: &str) -> std::collections::BTreeMap<String, u32> {
    let text = std::fs::read_to_string(answers).unwrap();
    let one = |l: &str| {
        let (query, values) = l.split_once(' ')?.1.split_once(' ')?;
        let at = u32::from_str_radix(values, 16).ok().filter(|&at| p.owner(at) == Some(at))?;
        (!["calls:", "slot:", "lea:", "leas:", "qw:"].iter().any(|by| query.starts_with(by))).then(|| (query.to_string(), at))
    };
    text.lines().filter(|l| !l.starts_with('#')).filter_map(one).collect()
}

#[cfg(target_os = "linux")]
fn agree(one: &str, its: &str, other: &str, others: &str) -> bool {
    let (p, q) = (Program::open(Path::new(one)).unwrap(), Program::open(Path::new(other)).unwrap());
    let (was, now) = (functions(&p, its), functions(&q, others));
    let atlas = Atlas::make(&p, 0, &was.values().copied().collect(), &BTreeSet::new(), |s| println!("  {s}"));
    let found = find::find(&atlas, &q).places;
    let mut good = true;
    for (query, at) in &was {
        let name = query.get(..60).unwrap_or(query);
        let says = match (now.get(query), found.get(at)) {
            (Some(n), Some(f)) if *n == f.at => format!("ok      {name}: {at:#x} -> {n:#x} ({}% as it was)", f.same),
            (Some(n), Some(f)) if f.sure() => {
                good = false;
                format!("DIFFERS {name}: {at:#x} -> {n:#x} by its rule, {:#x} by its code ({}%, {} for and {} against)", f.at, f.same, f.agree, f.differ)
            }
            (Some(n), _) => format!("?       {name}: {at:#x} -> {n:#x} by its rule; its code doesn't say for sure"),
            (None, f) => {
                good = false;
                format!("MISSING {name}: {at:#x}, by its code {}", f.map_or("nowhere".into(), |f| format!("{:#x} ({}%)", f.at, f.same)))
            }
        };
        println!("  {says}");
    }
    good
}

#[cfg(any(windows, target_os = "linux"))]
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let t = Instant::now();
    match args[0].as_str() {
        "make" => {
            let p = Program::open(Path::new(&args[1])).unwrap();
            // (Linux's has the build it's from: there it's the only thing that says so)
            let build = if cfg!(windows) { 0 } else { evi_core::places::known::build_of(Path::new(&args[1])).unwrap() };
            let a = Atlas::make(&p, build, &wanted(), &BTreeSet::new(), |s| println!("  {s}"));
            let steps: usize = a.functions.iter().map(|f| f.steps.len()).sum();
            let weak = a.functions.iter().filter(|f| f.marks.len() < 12).count();
            let bytes = a.save();
            println!("{} places, {} functions ({weak} without marks of their own), {steps} steps, {} uses, {} KB, {} ms", a.places.len(), a.functions.len(), a.edges.len(), bytes.len() / 1024, t.elapsed().as_millis());
            std::fs::write(&args[2], bytes).unwrap();
        }
        "check" => {
            let a = Atlas::read(&std::fs::read(&args[1]).unwrap()).unwrap();
            for exe in &args[2..] {
                let t = Instant::now();
                let p = Program::open(Path::new(exe)).unwrap();
                let r = find::find(&a, &p);
                println!("{exe}: {} of {} places, {} ms", r.places.len(), a.places.len(), t.elapsed().as_millis());
                #[cfg(windows)]
                let build = evi_core::places::known::build_of(Path::new(exe)).unwrap();
                #[cfg(windows)]
                for (group, bad) in evi_core::places::trial(&p, &r.places.iter().map(|(&was, f)| (was, (f.at, f.sure()))).collect(), build) {
                    println!("  [{}] {group}", if bad.is_empty() { "ok" } else { "--" });
                    bad.iter().for_each(|b| println!("      {b}"));
                }
                for &want in &a.places {
                    match r.places.get(&want) {
                        None => println!("  {want:#010x} NOT FOUND"),
                        Some(f) => println!("  {want:#010x} -> {:#010x}  agree {} differ {} same {}%", f.at, f.agree, f.differ, f.same),
                    }
                }
            }
        }
        #[cfg(target_os = "linux")]
        "agree" => std::process::exit(i32::from(!agree(&args[1], &args[2], &args[3], &args[4]))),
        _ => panic!("make or check"),
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
fn main() {}
