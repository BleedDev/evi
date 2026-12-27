// libevi.so goes inside the program. It comes from EVI_PAYLOAD_DIR; without it the program is built with
// none, and says it has nothing to install.
fn main() {
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let library = std::env::var_os("EVI_PAYLOAD_DIR").map(|d| std::path::PathBuf::from(d).join("libevi.so"));
    let bytes = library.as_ref().map(|l| std::fs::read(l).unwrap_or_else(|e| panic!("{}: {e}", l.display()))).unwrap_or_default();
    std::fs::write(out.join("libevi.so"), bytes).unwrap();
    println!("cargo:rerun-if-env-changed=EVI_PAYLOAD_DIR");
    // (setup-test.sh has one that calls itself newer, to update to)
    println!("cargo:rustc-env=EVI_VERSION={}", std::env::var("EVI_AS_VERSION").or_else(|_| std::env::var("CARGO_PKG_VERSION")).unwrap());
    println!("cargo:rerun-if-env-changed=EVI_AS_VERSION");
    println!("cargo:rerun-if-changed=build.rs");
    if let Some(l) = library {
        println!("cargo:rerun-if-changed={}", l.display());
    }
}
