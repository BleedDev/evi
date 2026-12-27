fn main() {
    // As in evi_core/build.rs: the Mac's code is read, whatever this runs on
    println!("cargo:rustc-check-cfg=cfg(elf)\ncargo:rustc-check-cfg=cfg(mac)\ncargo:rustc-cfg=mac");
    println!("cargo:rerun-if-changed=build.rs");
}
