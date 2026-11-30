//! Renders every scene in `tests/scenes` with the same code that drives the
//! panel, and writes:
//!
//! - `tests/golden/<scene>.pbm`: the framebuffer, for the golden tests;
//! - `docs/images/display/<scene>.png`: at panel resolution, 296 x 128;
//! - `docs/images/display/<scene>@3x.png`: 3x nearest-neighbour, for docs.
//!
//! ```sh
//! cargo run -p asterism-plugin-display-status --example render-scenes
//! ```

#[path = "../tests/scenes/mod.rs"]
mod scenes;

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;

use asterism_plugin_display_status::framebuffer::{HEIGHT, WIDTH};
use asterism_plugin_display_status::{render, Framebuffer};

/// Paper and ink as an e-ink panel shows them (greyscale).
const PAPER: u8 = 0xff;
const INK: u8 = 0x00;

fn write_png(path: &Path, f: &Framebuffer, scale: u32) -> std::io::Result<()> {
    let (w, h) = (WIDTH * scale, HEIGHT * scale);
    let mut data = Vec::with_capacity((w * h) as usize);
    for y in 0..h {
        for x in 0..w {
            data.push(if f.is_ink(x / scale, y / scale) {
                INK
            } else {
                PAPER
            });
        }
    }
    let mut enc = png::Encoder::new(BufWriter::new(File::create(path)?), w, h);
    enc.set_color(png::ColorType::Grayscale);
    enc.set_depth(png::BitDepth::Eight);
    let mut writer = enc.write_header().map_err(std::io::Error::other)?;
    writer
        .write_image_data(&data)
        .map_err(std::io::Error::other)?;
    Ok(())
}

fn main() -> std::io::Result<()> {
    let crate_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let golden = crate_dir.join("tests/golden");
    let images = crate_dir.join("../../docs/images/display");
    std::fs::create_dir_all(&golden)?;
    std::fs::create_dir_all(&images)?;
    for s in scenes::all() {
        let f = render(&s.status, s.last_heard.as_deref());
        let mut pbm = File::create(golden.join(format!("{}.pbm", s.name)))?;
        write!(pbm, "P4\n{WIDTH} {HEIGHT}\n")?;
        pbm.write_all(f.as_bytes())?;
        write_png(&images.join(format!("{}.png", s.name)), &f, 1)?;
        write_png(&images.join(format!("{}@3x.png", s.name)), &f, 3)?;
        println!("{:<16} {}", s.name, s.caption);
    }
    Ok(())
}
