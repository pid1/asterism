//! Gzips the static assets in `assets/` into `OUT_DIR`, where `src/assets.rs`
//! includes them, so they sit compressed in flash and are served with
//! `Content-Encoding: gzip`. Fails the build if they exceed the budget
//! (`tests/budget.rs` checks the pages as well).

use std::io::Write;
use std::path::Path;

/// Gzipped static assets, at most (the same figure as `ASSET_BUDGET` in
/// `src/assets.rs`).
const BUDGET: usize = 150 * 1024;
const ASSETS: [&str; 2] = ["app.css", "app.js"];

fn main() {
    let out = std::env::var("OUT_DIR").expect("OUT_DIR");
    let mut total = 0;
    for name in ASSETS {
        let src = Path::new("assets").join(name);
        println!("cargo:rerun-if-changed={}", src.display());
        let data = std::fs::read(&src).expect("read asset");
        let mut gz = flate2::GzBuilder::new()
            .mtime(0)
            .write(Vec::new(), flate2::Compression::best());
        gz.write_all(&data).expect("gzip");
        let bytes = gz.finish().expect("gzip");
        total += bytes.len();
        std::fs::write(Path::new(&out).join(format!("{name}.gz")), bytes).expect("write");
    }
    assert!(
        total <= BUDGET,
        "web UI assets are {total} bytes gzipped, over the {BUDGET}-byte budget"
    );
}
