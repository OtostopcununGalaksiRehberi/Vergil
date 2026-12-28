use std::env;
use std::fs;
use std::path::PathBuf;

/// Minimal valid 1x1 32-bit RGBA Windows `.ico` used when `icons/icon.ico` is not yet present.
const FALLBACK_ICO: &[u8] = &[
    // ICONDIR
    0x00, 0x00, 0x01, 0x00, 0x01, 0x00,
    // ICONDIRENTRY (1x1, 32bpp, 48 bytes at offset 22)
    0x01, 0x01, 0x00, 0x00, 0x01, 0x00, 0x20, 0x00, 0x30, 0x00, 0x00, 0x00, 0x16, 0x00, 0x00, 0x00,
    // BITMAPINFOHEADER (40 bytes, height = 2 for XOR + AND mask)
    0x28, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x01, 0x00, 0x20, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    // XOR mask (1 BGRA pixel)
    0x17, 0x11, 0x0f, 0xff,
    // AND mask (padded to 4 bytes)
    0x00, 0x00, 0x00, 0x00,
];

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let default_icon = manifest_dir.join("icons").join("icon.ico");
    println!("cargo:rerun-if-changed={}", default_icon.display());

    let attributes = if default_icon.is_file() {
        tauri_build::Attributes::new()
    } else {
        let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
        let fallback_path = out_dir.join("vergil-fallback.ico");
        fs::write(&fallback_path, FALLBACK_ICO).expect("failed to write fallback Windows icon");
        tauri_build::Attributes::new().windows_attributes(
            tauri_build::WindowsAttributes::new().window_icon_path(fallback_path),
        )
    };

    tauri_build::try_build(attributes).expect("failed to run tauri-build");
}
