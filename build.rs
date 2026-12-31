// Only the desktop build has anything to do here: Tauri reads tauri.conf.json
// and prepares what `narsil ui` embeds. The terminal build does nothing.
fn main() {
    #[cfg(feature = "desktop")]
    tauri_build::build();
    // With nothing to prepare, nothing but this file is a reason to run it again:
    // unsaid, cargo runs it (and builds narsil again) whenever any file of the package changes.
    #[cfg(not(feature = "desktop"))]
    println!("cargo:rerun-if-changed=build.rs");
}
