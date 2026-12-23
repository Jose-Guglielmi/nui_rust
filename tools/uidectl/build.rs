//! Genera la identidad de las fuentes ui-view/ui-macros embebida en `nui`.

use std::fs;
use std::path::{Path, PathBuf};

fn rust_sources(dir: &Path, files: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            rust_sources(&path, files);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            files.push(path);
        }
    }
}

fn hash_sources(dir: &Path) -> u64 {
    let mut files = Vec::new();
    rust_sources(dir, &mut files);
    files.sort();
    let mut hash = 0xcbf29ce484222325u64;
    for path in files {
        if let Ok(bytes) = fs::read(&path) {
            for byte in path
                .strip_prefix(dir)
                .unwrap_or(&path)
                .to_string_lossy()
                .bytes()
                .chain([0])
                .chain(bytes)
            {
                hash ^= u64::from(byte);
                hash = hash.wrapping_mul(0x100000001b3);
            }
        }
    }
    hash
}

fn main() {
    let root =
        PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("manifest dir")).join("../..");
    let view = root.join("ui-view/src");
    let view_manifest = root.join("ui-view/Cargo.toml");
    let macros = root.join("ui-macros/src");
    println!("cargo:rerun-if-changed={}", view.display());
    println!("cargo:rerun-if-changed={}", macros.display());
    println!("cargo:rerun-if-changed={}", view_manifest.display());
    let manifest = fs::read_to_string(&view_manifest).expect("ui-view/Cargo.toml");
    let mut in_package = false;
    let version = manifest
        .lines()
        .find_map(|line| {
            let line = line.trim();
            if line.starts_with('[') {
                in_package = line == "[package]";
            } else if in_package && line.starts_with("version") {
                return line
                    .split_once('=')
                    .map(|(_, value)| value.trim().trim_matches('"').to_string());
            }
            None
        })
        .expect("ui-view package version");
    println!("cargo:rustc-env=NUI_COMPILED_UI_VERSION={version}");
    println!(
        "cargo:rustc-env=NUI_COMPILED_UI_HASH={:016x}",
        hash_sources(&view) ^ hash_sources(&macros).rotate_left(1)
    );
}
