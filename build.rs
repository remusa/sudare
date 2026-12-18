//! Embeds `assets/sudare.ico` into the executable on Windows, so Explorer,
//! the taskbar and any shortcut show the Sudare mark instead of the generic
//! console icon. Skipped when the build host is not Windows: cross-checking
//! the Windows code from another OS has no resource compiler and does not need
//! one. `assets/sudare.ico` itself comes from `cargo run --example make-icon`.

fn main() {
    println!("cargo:rerun-if-changed=sudare.rc");
    println!("cargo:rerun-if-changed=assets/sudare.ico");
    if cfg!(windows) {
        let _ = embed_resource::compile("sudare.rc", embed_resource::NONE);
    }
}
