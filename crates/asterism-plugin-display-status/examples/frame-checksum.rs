//! Renders a scene line as logged by the device (`display: … scene …`, see
//! `asterism_plugin_display_status::scene`) and prints the frame checksum
//! the device should have logged for it, so a frame sent to a real panel can
//! be checked against the host render without seeing the panel.
//!
//! ```sh
//! cargo run -p asterism-plugin-display-status --example frame-checksum -- \
//!   'callsign=- node=123456 state=online reg=registered address=192.0.2.10 legs=- heard=-'
//! ```
//!
//! With `--pbm FILE` it also writes the frame as a PBM image.

use std::io::Write;

use asterism_plugin_display_status::framebuffer::{HEIGHT, WIDTH};
use asterism_plugin_display_status::{render, scene};

fn main() {
    let mut args = std::env::args().skip(1);
    let mut line = None;
    let mut pbm = None;
    while let Some(a) = args.next() {
        if a == "--pbm" {
            pbm = args.next();
        } else {
            line = Some(a);
        }
    }
    let Some(line) = line else {
        eprintln!("usage: frame-checksum '<scene line>' [--pbm FILE]");
        std::process::exit(2);
    };
    let Some((status, heard)) = scene::parse(&line) else {
        eprintln!("frame-checksum: not a scene line");
        std::process::exit(2);
    };
    let frame = render(&status, heard.as_deref());
    println!("fnv1a 0x{:08x}", frame.checksum());
    if let Some(path) = pbm {
        let mut f = std::fs::File::create(&path).expect("create PBM");
        write!(f, "P4\n{WIDTH} {HEIGHT}\n").expect("write PBM");
        f.write_all(frame.as_bytes()).expect("write PBM");
    }
}
