// Which build this is, for the log: every local build has the same version. The commit, "+" when
// there are changes that aren't in it, and when it was built. Without git (or outside a checkout)
// only the time.
use std::process::Command;

fn git(args: &[&str]) -> Option<String> {
    let o = Command::new("git").args(args).output().ok()?;
    o.status.success().then(|| String::from_utf8_lossy(&o.stdout).trim().to_string())
}

/// Unix seconds as "2026-12-24 19:05 UTC"
fn date(secs: u64) -> String {
    let (days, day) = (secs / 86400, secs % 86400);
    // Years that start in March, so a leap day is a year's last one
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z % 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (d, m) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    let y = yoe + era * 400 + u64::from(m <= 2);
    format!("{y}-{m:02}-{d:02} {:02}:{:02} UTC", day / 3600, day % 3600 / 60)
}

fn main() {
    // Which Phoenix's code is read and changed (image/, hook/, phoenix/): Linux's or the Mac's
    println!("cargo:rustc-check-cfg=cfg(elf)\ncargo:rustc-check-cfg=cfg(mac)");
    match std::env::var("CARGO_CFG_TARGET_OS").as_deref() {
        Ok("linux") => println!("cargo:rustc-cfg=elf"),
        Ok("macos") => println!("cargo:rustc-cfg=mac"),
        _ => {}
    }
    let commit = git(&["rev-parse", "--short=8", "HEAD"]).filter(|c| !c.is_empty()).map(|c| {
        // Files git doesn't know don't count: notes and captures lie around in a working copy
        let changed = git(&["status", "--porcelain", "--untracked-files=no"]).is_some_and(|s| !s.is_empty());
        format!("{c}{}, ", if changed { "+" } else { "" })
    });
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    println!("cargo:rustc-env=EVI_BUILD={}built {}", commit.unwrap_or_default(), date(now));
    for f in ["build.rs", "Cargo.toml", "src", "scans.txt", "../Cargo.lock", "../evi_shared/src", "../evi_shared/Cargo.toml"] {
        println!("cargo:rerun-if-changed={f}");
    }
    // A commit changes what this says too
    if let Some(log) = git(&["rev-parse", "--git-path", "logs/HEAD"]).filter(|p| std::path::Path::new(p).is_file()) {
        println!("cargo:rerun-if-changed={log}");
    }
}
