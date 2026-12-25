//! Links libcrypto (OpenSSL 3.5+; the import library is GStreamer's, the shipped DLL is of
//! tools/build-openssl.ps1, a newer 3.5 of the same ABI) for the post-quantum layer
//! (`pq`, Windows only): its lib folder from PKG_CONFIG_PATH (where libcrypto.pc is, as the
//! GStreamer crates find theirs), else GSTREAMER_1_0_ROOT_MSVC_X86_64\lib (the CI's install).
//! In a browser (wasm32) the layer is made of Rust crates (`pq_web`): nothing to link.
fn main() {
    // Declared first: on macOS (no layer) `cfg(pq)` is still a known name.
    println!("cargo:rustc-check-cfg=cfg(pq)");
    println!("cargo:rerun-if-env-changed=PKG_CONFIG_PATH");
    println!("cargo:rerun-if-env-changed=GSTREAMER_1_0_ROOT_MSVC_X86_64");
    if std::env::var("CARGO_CFG_TARGET_ARCH").is_ok_and(|a| a == "wasm32") {
        println!("cargo:rustc-cfg=pq");
        return;
    }
    if std::env::var("CARGO_CFG_WINDOWS").is_err() {
        return;
    }
    let from_pc = std::env::var("PKG_CONFIG_PATH").ok().and_then(|v| {
        std::env::split_paths(&v).find(|d| d.join("libcrypto.pc").is_file()).and_then(|d| d.parent().map(|p| p.to_path_buf()))
    });
    let from_root = std::env::var("GSTREAMER_1_0_ROOT_MSVC_X86_64").ok().map(|r| std::path::PathBuf::from(r).join("lib"));
    match from_pc.or(from_root).filter(|d| d.join("crypto.lib").is_file()) {
        Some(lib) => {
            println!("cargo:rustc-link-search=native={}", lib.display());
            println!("cargo:rustc-link-lib=dylib=crypto");
            println!("cargo:rustc-cfg=pq");
        }
        // Never left out quietly: a build without it would talk to 0.5 peers without the layer.
        None => panic!("libcrypto (crypto.lib) not found in PKG_CONFIG_PATH's libcrypto.pc folder or GSTREAMER_1_0_ROOT_MSVC_X86_64\\lib: the post-quantum chat layer needs it"),
    }
}
