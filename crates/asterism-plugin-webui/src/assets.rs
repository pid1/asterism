//! Static assets, gzipped at build time (`build.rs`) and served as they
//! are with `Content-Encoding: gzip`. They live in flash (`.rodata`), not
//! RAM.

/// The stylesheet, gzipped.
pub const APP_CSS_GZ: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/app.css.gz"));
/// The script (status polling, reconnect after restart), gzipped.
pub const APP_JS_GZ: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/app.js.gz"));

/// Budget for everything the web UI keeps in flash for its pages: the
/// gzipped assets plus the page text. `build.rs` enforces it for the assets
/// and `tests/budget.rs` for assets and pages together (CI runs both).
pub const ASSET_BUDGET: usize = 150 * 1024;

/// Bytes of gzipped static assets.
pub fn assets_gz_len() -> usize {
    APP_CSS_GZ.len() + APP_JS_GZ.len()
}
