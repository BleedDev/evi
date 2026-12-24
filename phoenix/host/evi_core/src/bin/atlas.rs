//! atlas make <Discord.exe> <out>: what Evi's hooks need, from the build they were written against.
//! atlas check <atlas> <Discord.exe>...: finds it all in other builds and says how sure it is.
use evi_core::places::{atlas::Atlas, code::Program, find, wanted};
use std::{collections::BTreeSet, path::Path, time::Instant};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let t = Instant::now();
    match args[0].as_str() {
        "make" => {
            let p = Program::open(Path::new(&args[1])).unwrap();
            let a = Atlas::make(&p, 0, &wanted(), &BTreeSet::new(), |s| println!("  {s}"));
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
                let build = evi_core::places::known::build_of(Path::new(exe)).unwrap();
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
        _ => panic!("make or check"),
    }
}
