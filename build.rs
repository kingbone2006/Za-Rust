fn main() {
    println!("cargo:rerun-if-changed=packaging/windows/za-rust.rc");
    println!("cargo:rerun-if-changed=assets/Za-Rust.ico");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let out_dir = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
        let version = env!("CARGO_PKG_VERSION");
        let flags = if env!("CARGO_PKG_VERSION_PRE").is_empty() {
            0
        } else {
            2
        };
        let header = format!(
            "#define ZA_VERSION {},{},{},0\n#define ZA_VERSION_STR \"{}\"\n#define ZA_FILE_FLAGS {}\n",
            env!("CARGO_PKG_VERSION_MAJOR"),
            env!("CARGO_PKG_VERSION_MINOR"),
            env!("CARGO_PKG_VERSION_PATCH"),
            version,
            flags,
        );
        std::fs::write(out_dir.join("za-version.h"), header).unwrap();
        embed_resource::compile("packaging/windows/za-rust.rc", embed_resource::NONE)
            .manifest_required()
            .unwrap();
    }

    #[cfg(target_os = "linux")]
    {
        use std::path::Path;
        // On Fedora/RHEL systems without `libxkbcommon-x11-devel`, the runtime shared object
        // `/usr/lib64/libxkbcommon-x11.so.0` is present while the unversioned `.so` linker symlink
        // is missing. Expose a local symlink in `OUT_DIR` so `-lxkbcommon-x11` resolves cleanly
        // without requiring root or modifying system directories.
        let candidates = [
            "/usr/lib64/libxkbcommon-x11.so.0",
            "/usr/lib/x86_64-linux-gnu/libxkbcommon-x11.so.0",
            "/usr/lib/libxkbcommon-x11.so.0",
        ];
        let has_unversioned = [
            "/usr/lib64/libxkbcommon-x11.so",
            "/usr/lib/x86_64-linux-gnu/libxkbcommon-x11.so",
            "/usr/lib/libxkbcommon-x11.so",
        ]
        .iter()
        .any(|p| Path::new(p).exists());

        if !has_unversioned {
            if let Some(target) = candidates.iter().find(|p| Path::new(p).exists()) {
                if let Ok(out_dir) = std::env::var("OUT_DIR") {
                    let link_path = Path::new(&out_dir).join("libxkbcommon-x11.so");
                    let _ = std::fs::remove_file(&link_path);
                    #[cfg(unix)]
                    if std::os::unix::fs::symlink(target, &link_path).is_ok() {
                        println!("cargo:rustc-link-search=native={out_dir}");
                    }
                }
            }
        }
    }
}
