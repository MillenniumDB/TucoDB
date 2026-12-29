//! Embeds the web UI (`ui/`) in the binary when the `ui` feature is on.
//!
//! Generates `ui_files.rs`: a table of `(path, encoding, bytes)` read by `src/server/ui.rs`. The UI
//! needs no build step, so its files are embedded as they are. The WebAssembly engine behind "This
//! browser" (`ui/vendor/tucodb`, copied there by `ui/scripts/vendor-wasm.mjs`) is generated and not
//! in git: without it the UI is still embedded, but works with servers only.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::{env, fs};

/// What the page loads, relative to `ui/`.
const ROOTS: [&str; 7] = [
    "index.html",
    "manifest.webmanifest",
    "css",
    "icons",
    "js",
    "samples",
    "vendor",
];

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if env::var_os("CARGO_FEATURE_UI").is_none() {
        return;
    }
    let ui = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("ui");
    let mut files = Vec::new();
    for root in ROOTS {
        let path = ui.join(root);
        println!("cargo:rerun-if-changed={}", path.display());
        collect(&path, &mut files);
    }
    files.sort();

    let mut table = String::from("&[\n");
    for file in &files {
        let served = file
            .strip_prefix(&ui)
            .unwrap()
            .to_str()
            .expect("UI file names are UTF-8")
            .replace('\\', "/");
        // `x.wasm.gz` is `x.wasm`, already compressed: serve it in place of the original.
        let gzipped = served.ends_with(".wasm.gz");
        if served.ends_with(".wasm") && file.with_extension("wasm.gz").is_file() {
            continue;
        }
        let name = if gzipped {
            served.trim_end_matches(".gz")
        } else {
            served.as_str()
        };
        writeln!(
            table,
            "    ({name:?}, {gzipped}, include_bytes!({:?})),",
            file.display().to_string()
        )
        .unwrap();
    }
    table.push(']');
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("ui_files.rs");
    fs::write(out, table).expect("write ui_files.rs");
}

fn collect(path: &Path, files: &mut Vec<PathBuf>) {
    if path.is_dir() {
        for entry in fs::read_dir(path).expect("read a UI folder") {
            collect(&entry.expect("read a UI folder entry").path(), files);
        }
    } else if path.is_file() && path.extension().is_none_or(|ext| ext != "map") {
        files.push(path.to_path_buf());
    }
}
