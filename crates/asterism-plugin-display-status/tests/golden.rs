//! Golden images: each scene's framebuffer must match the PBM committed in
//! `tests/golden/` byte for byte. After an intended change to the screen,
//! regenerate them (and the PNGs in docs/images/display/) with
//!
//! ```sh
//! cargo run -p asterism-plugin-display-status --example render-scenes
//! ```
//!
//! and look at every PNG before committing.

mod scenes;

use asterism_plugin_display_status::framebuffer::{HEIGHT, LEN, WIDTH};
use asterism_plugin_display_status::{render, Framebuffer};

fn golden(name: &str) -> Framebuffer {
    let path = format!("{}/tests/golden/{name}.pbm", env!("CARGO_MANIFEST_DIR"));
    let data = std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    let header = format!("P4\n{WIDTH} {HEIGHT}\n");
    assert!(
        data.starts_with(header.as_bytes()),
        "{path}: not a {WIDTH}x{HEIGHT} P4 PBM"
    );
    let body = &data[header.len()..];
    assert_eq!(body.len(), LEN, "{path}: wrong size");
    Framebuffer::from_bytes(body).unwrap()
}

#[test]
fn scenes_match_their_golden_images() {
    let mut failed = Vec::new();
    for s in scenes::all() {
        let got = render(&s.status, s.last_heard.as_deref());
        if got != golden(s.name) {
            failed.push(s.name);
        }
    }
    assert!(
        failed.is_empty(),
        "rendering changed for {failed:?}; if intended, run \
         `cargo run -p asterism-plugin-display-status --example render-scenes` \
         and look at the PNGs in docs/images/display/"
    );
}

/// No scene puts ink within 4 px of the panel edge.
#[test]
fn scenes_keep_a_four_pixel_margin() {
    for s in scenes::all() {
        let f = render(&s.status, s.last_heard.as_deref());
        for y in 0..HEIGHT {
            for x in 0..WIDTH {
                let edge = x < 4 || y < 4 || x >= WIDTH - 4 || y >= HEIGHT - 4;
                assert!(!(edge && f.is_ink(x, y)), "{}: ink at ({x}, {y})", s.name);
            }
        }
    }
}
