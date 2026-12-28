// The exe's icon (resource 1): Windows shows it for the file, its shortcuts, the taskbar and
// backseat:// links; GPUI loads resource 1 for the window.
fn main() {
    println!("cargo:rerun-if-changed=icons/icon.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = tauri_winres::WindowsResource::new();
        // Id 1: GPUI loads resource 1 for the window; Explorer takes the lowest id for the file.
        res.set_icon_with_id("icons/icon.ico", "1");
        res.set("ProductName", "Backseat");
        res.set("FileDescription", "Backseat");
        res.set("LegalCopyright", "Copyright (C) ArtemNA and contributors. GNU AGPL v3.");
        res.compile().expect("Windows resources");
    }
}
