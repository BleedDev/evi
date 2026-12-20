// Evi's DLLs go inside the starter, so the release is one file (Setup). They come from
// EVI_PAYLOAD_DIR (evi_core.dll, evi_chain.dll); without it the starter is built with none, and
// Setup says it has nothing to install.
fn main() {
    // Evi's icon and the version Windows shows for the file
    embed_resource::compile("starter.rc", embed_resource::NONE).manifest_optional().unwrap();
    println!("cargo:rerun-if-changed=starter.rc");
    println!("cargo:rerun-if-changed=evi.ico");
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let dir = std::env::var_os("EVI_PAYLOAD_DIR").map(std::path::PathBuf::from);
    for f in ["evi_core.dll", "evi_chain.dll"] {
        let bytes = dir.as_ref().and_then(|d| std::fs::read(d.join(f)).ok()).unwrap_or_default();
        std::fs::write(out.join(f), bytes).unwrap();
    }
    println!("cargo:rerun-if-env-changed=EVI_PAYLOAD_DIR");
    if let Some(d) = dir {
        println!("cargo:rerun-if-changed={}", d.join("evi_core.dll").display());
        println!("cargo:rerun-if-changed={}", d.join("evi_chain.dll").display());
    }
}
