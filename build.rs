// Only the desktop build has anything to do here: Tauri reads tauri.conf.json
// and prepares what `narsil ui` embeds. The terminal build does nothing.
fn main() {
    #[cfg(feature = "desktop")]
    tauri_build::build();
}
