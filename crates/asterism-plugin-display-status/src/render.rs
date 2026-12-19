//! Draws a [`Status`] into a [`Framebuffer`].
//!
//! Layout (landscape, 296 x 128, 4 px margin all round):
//!
//! ```text
//! N0CALL                 123456     callsign and node number, large
//! ✓ Registered       192.0.2.10     registration (symbol + word), address
//! ──────────────────────────────
//! ⇄ T 1999         ← R 1998         links: symbol + mode letter + name,
//! ⇄ T N0CALL-P     +5 more          two columns, "+N more" when full
//! Last heard 1999                   the leg last seen talking
//! ```
//!
//! While the web UI runs, a QR code of its address (`HTTP://192.0.2.10`)
//! sits bottom right below the rule, and the links stay left of it.//!
//! Text is ProFont (MIT). Names that do not fit end in an ellipsis drawn
//! as three dots in one character cell, never a clipped glyph.

use alloc::format;
use alloc::string::String;

use embedded_graphics::mono_font::{MonoFont, MonoTextStyle};
use embedded_graphics::pixelcolor::BinaryColor;
use embedded_graphics::prelude::*;
use embedded_graphics::primitives::{Line, PrimitiveStyle, Rectangle, Triangle};
use embedded_graphics::text::{Alignment, Baseline, Text, TextStyleBuilder};
use profont::{PROFONT_12_POINT, PROFONT_14_POINT, PROFONT_24_POINT};
use qrcodegen_no_heap::{QrCode, QrCodeEcc, Version};

use crate::framebuffer::{HEIGHT, WIDTH};
use crate::{Framebuffer, Leg, Mode, Registration, State, Status};

const INK: BinaryColor = BinaryColor::On;
/// Clear space between any text or symbol and the panel edge.
const MARGIN: i32 = 4;
const RIGHT: i32 = WIDTH as i32 - MARGIN;
const BOTTOM: i32 = HEIGHT as i32 - MARGIN;

type Font = &'static MonoFont<'static>;

const LARGE: Font = &PROFONT_24_POINT;
const MEDIUM: Font = &PROFONT_14_POINT;
const SMALL: Font = &PROFONT_12_POINT;

/// Height of capitals and digits above the baseline, per font (measured
/// from the glyphs).
fn cap_height(font: Font) -> i32 {
    match font.character_size.height {
        29 => 19,
        17 => 11,
        _ => 9,
    }
}

/// Where capitals really sit in the glyph cell, from its top. ProFont 14
/// and 12 draw one row below the baseline they declare; this puts every font's
/// capitals on the same baseline.
fn glyph_baseline(font: Font) -> i32 {
    match font.character_size.height {
        17 | 15 => font.baseline as i32 + 1,
        _ => font.baseline as i32,
    }
}

/// Below the baseline, for descenders.
fn descent(font: Font) -> i32 {
    font.character_size.height as i32 - glyph_baseline(font)
}

/// Baseline that puts the top of capitals at `top`.
fn baseline_for_cap_top(font: Font, top: i32) -> i32 {
    top + cap_height(font)
}

/// Horizontal advance per character.
fn advance(font: Font) -> i32 {
    (font.character_size.width + font.character_spacing) as i32
}

/// Width of `n` characters.
fn text_width(font: Font, n: usize) -> i32 {
    if n == 0 {
        0
    } else {
        n as i32 * advance(font) - font.character_spacing as i32
    }
}

/// Characters of `s` (ASCII stand-ins for anything else).
fn printable(s: &str) -> String {
    s.chars()
        .map(|c| if (' '..='~').contains(&c) { c } else { '?' })
        .collect()
}

/// Draws `s` with its baseline at `y`, left edge at `x`, cut to at most
/// `max_w` pixels: if it does not fit, as many whole characters as fit
/// followed by an ellipsis. Returns the width drawn.
fn text_fit(fb: &mut Framebuffer, s: &str, x: i32, y: i32, font: Font, max_w: i32) -> i32 {
    let s = printable(s);
    let n = s.chars().count();
    if text_width(font, n) <= max_w {
        text_left(fb, &s, x, y, font);
        return text_width(font, n);
    }
    let fit = (max_w / advance(font) - 1).max(0) as usize;
    let head: String = s.chars().take(fit).collect();
    text_left(fb, &head, x, y, font);
    let ex = x + fit as i32 * advance(font);
    ellipsis(fb, ex, y, font);
    text_width(font, fit + 1)
}

/// Three dots in one character cell, sitting on the baseline.
fn ellipsis(fb: &mut Framebuffer, x: i32, y: i32, font: Font) {
    let w = font.character_size.width as i32;
    let dot = (w / 5).max(2);
    let gap = ((w - 3 * dot) / 2).clamp(1, dot);
    let total = 3 * dot + 2 * gap;
    let x0 = x + (w - total) / 2;
    for i in 0..3 {
        fill(fb, x0 + i * (dot + gap), y - dot, dot, dot);
    }
}

fn style(font: Font) -> MonoTextStyle<'static, BinaryColor> {
    MonoTextStyle::new(font, INK)
}

fn draw_text(fb: &mut Framebuffer, s: &str, x: i32, y: i32, font: Font, align: Alignment) {
    let ts = TextStyleBuilder::new()
        .alignment(align)
        .baseline(Baseline::Alphabetic)
        .build();
    let y = y - (glyph_baseline(font) - font.baseline as i32);
    let _ = Text::with_text_style(s, Point::new(x, y), style(font), ts).draw(fb);
}

fn text_left(fb: &mut Framebuffer, s: &str, x: i32, y: i32, font: Font) {
    draw_text(fb, s, x, y, font, Alignment::Left);
}

fn fill(fb: &mut Framebuffer, x: i32, y: i32, w: i32, h: i32) {
    let _ = Rectangle::new(Point::new(x, y), Size::new(w as u32, h as u32))
        .into_styled(PrimitiveStyle::with_fill(INK))
        .draw(fb);
}

fn clear(fb: &mut Framebuffer, x: i32, y: i32, w: i32, h: i32) {
    let _ = Rectangle::new(Point::new(x, y), Size::new(w as u32, h as u32))
        .into_styled(PrimitiveStyle::with_fill(BinaryColor::Off))
        .draw(fb);
}

fn line(fb: &mut Framebuffer, a: (i32, i32), b: (i32, i32), width: u32) {
    let _ = Line::new(Point::new(a.0, a.1), Point::new(b.0, b.1))
        .into_styled(PrimitiveStyle::with_stroke(INK, width))
        .draw(fb);
}

fn triangle(fb: &mut Framebuffer, a: (i32, i32), b: (i32, i32), c: (i32, i32)) {
    let _ = Triangle::new(
        Point::new(a.0, a.1),
        Point::new(b.0, b.1),
        Point::new(c.0, c.1),
    )
    .into_styled(PrimitiveStyle::with_fill(INK))
    .draw(fb);
}

// ---------------------------------------------------------------------------
// Symbols. Each fits an `s` x `s` box whose top-left corner is (x, y).
// ---------------------------------------------------------------------------

/// Draws a symbol: `(fb, x, y, s)`.
type Symbol = fn(&mut Framebuffer, i32, i32, i32);

/// Line width for a symbol of size `s`: heavier for larger symbols, so
/// they match the weight of the text beside them.
fn stroke(s: i32) -> u32 {
    (s / 7).max(2) as u32
}

/// A tick: registered.
fn sym_check(fb: &mut Framebuffer, x: i32, y: i32, s: i32) {
    let w = stroke(s);
    line(fb, (x + 1, y + s / 2), (x + s * 2 / 5, y + s - 2), w);
    line(fb, (x + s * 2 / 5, y + s - 2), (x + s - 1, y + 1), w);
}

/// A cross: not registered, not provisioned.
fn sym_cross(fb: &mut Framebuffer, x: i32, y: i32, s: i32) {
    let w = stroke(s);
    line(fb, (x + 1, y + 1), (x + s - 2, y + s - 2), w);
    line(fb, (x + 1, y + s - 2), (x + s - 2, y + 1), w);
}

/// A warning sign (a solid triangle with the exclamation mark knocked out
/// in white): no network. Not a struck-through circle, which would look
/// like ProFont's slashed zero.
fn sym_none(fb: &mut Framebuffer, x: i32, y: i32, s: i32) {
    let w = stroke(s) as i32;
    // The mark is centred only if the triangle's width and the mark's
    // differ by an even number of pixels.
    let s = if (s - w) % 2 == 1 { s - 1 } else { s };
    let (top, bottom) = (y, y + s - 1);
    let (left, right) = (x, x + s - 1);
    triangle(
        fb,
        ((left + right) / 2, top),
        (left, bottom),
        (right, bottom),
    );
    if (left + right) % 2 == 1 {
        triangle(
            fb,
            ((left + right) / 2 + 1, top),
            (left, bottom),
            (right, bottom),
        );
    }
    let bx = x + (s - w) / 2;
    // Dot one row above the base; bar from about 40% of the way down to
    // one row clear of the dot.
    let dot_y = bottom - 1 - w;
    let bar_y = top + s * 2 / 5;
    clear(fb, bx, dot_y, w, w);
    clear(fb, bx, bar_y, w, dot_y - 1 - bar_y);
}

/// Arrows both ways: transceive.
fn sym_transceive(fb: &mut Framebuffer, x: i32, y: i32, s: i32) {
    let head = s / 3;
    // Upper arrow pointing right, lower arrow pointing left.
    let y1 = y + s / 4;
    let y2 = y + s - 1 - s / 4;
    line(fb, (x, y1), (x + s - head, y1), 2);
    triangle(
        fb,
        (x + s - head, y1 - head + 1),
        (x + s, y1),
        (x + s - head, y1 + head - 1),
    );
    line(fb, (x + head, y2), (x + s, y2), 2);
    triangle(
        fb,
        (x + head, y2 - head + 1),
        (x, y2),
        (x + head, y2 + head - 1),
    );
}

/// One arrow pointing in: monitor (receive only).
fn sym_monitor(fb: &mut Framebuffer, x: i32, y: i32, s: i32) {
    let head = s / 3;
    let ym = y + s / 2;
    line(fb, (x + head, ym), (x + s, ym), 2);
    triangle(
        fb,
        (x + head + 1, ym - head - 1),
        (x, ym),
        (x + head + 1, ym + head + 1),
    );
}

// ---------------------------------------------------------------------------
// Screens
// ---------------------------------------------------------------------------

/// Renders `status`; `last_heard` is the leg last seen talking.
pub fn render(status: &Status, last_heard: Option<&str>) -> Framebuffer {
    let mut fb = Framebuffer::new();
    match &status.state {
        State::NotProvisioned => not_provisioned(&mut fb, status),
        State::Starting => {
            let y = header(&mut fb, status);
            message(&mut fb, y, None, "Starting", "Joining Wi-Fi");
        }
        State::NoWifi => {
            let y = header(&mut fb, status);
            message(&mut fb, y, Some(sym_none), "No Wi-Fi", "Reconnecting");
        }
        State::Passkey(p) => passkey(&mut fb, &p.text()),
        State::Saved => {
            let y = header(&mut fb, status);
            message(
                &mut fb,
                y,
                Some(sym_check),
                "Settings saved",
                "Restarting with them",
            );
        }
        State::Bluetooth { name } => {
            let y = header(&mut fb, status);
            message(
                &mut fb,
                y,
                None,
                "Bluetooth setup",
                &format!("Connect to {}", printable(name)),
            );
            let b = BOTTOM - descent(SMALL);
            text_fit(
                &mut fb,
                "New calls wait until setup ends",
                MARGIN,
                b,
                SMALL,
                RIGHT - MARGIN,
            );
        }
        State::Online {
            registration,
            address,
            web_ui,
            legs,
        } => {
            let y = header(&mut fb, status);
            let y = network_row(&mut fb, y, *registration, address);
            let right = if *web_ui {
                web_ui_qr(&mut fb, y, address)
            } else {
                RIGHT
            };
            links(&mut fb, y, right, legs, last_heard);
        }
    }
    fb
}

/// Top of the header's large text.
const HEADER_TOP: i32 = MARGIN;

/// Callsign (left) and node number (right) in large type. Returns the y
/// just below the header.
fn header(fb: &mut Framebuffer, status: &Status) -> i32 {
    let base = baseline_for_cap_top(LARGE, HEADER_TOP);
    let node = status.node_number.as_deref().map(printable);
    let node_w = node
        .as_ref()
        .map_or(0, |n| text_width(LARGE, n.chars().count()));
    match (&status.callsign, &node) {
        (Some(call), Some(node)) => {
            draw_text(fb, node, RIGHT, base, LARGE, Alignment::Right);
            let room = RIGHT - MARGIN - node_w - advance(LARGE);
            text_fit(fb, call, MARGIN, base, LARGE, room);
        }
        (Some(call), None) => {
            text_fit(fb, call, MARGIN, base, LARGE, RIGHT - MARGIN);
        }
        (None, Some(node)) => {
            let label = "Node ";
            text_left(fb, label, MARGIN, base, LARGE);
            let x = MARGIN + text_width(LARGE, label.len()) + LARGE.character_spacing as i32;
            text_fit(fb, node, x, base, LARGE, RIGHT - x);
        }
        (None, None) => {
            text_left(fb, "Asterism", MARGIN, base, LARGE);
        }
    }
    base
}

/// Registration symbol and word (left), address (right). `above` is the
/// header's baseline. Returns the y of the rule below the row.
fn network_row(fb: &mut Framebuffer, above: i32, reg: Registration, address: &str) -> i32 {
    let top = above + 9;
    let base = baseline_for_cap_top(MEDIUM, top);
    let s = cap_height(MEDIUM) + 2;
    let sy = top - 1;
    let (sym, word): (Symbol, &str) = match reg {
        Registration::Registered => (sym_check, "Registered"),
        Registration::NotRegistered => (sym_cross, "Not registered"),
        Registration::NoNetwork => (sym_none, "No network"),
    };
    sym(fb, MARGIN, sy, s);
    let x = MARGIN + s + 6;
    let used = text_fit(fb, word, x, base, MEDIUM, RIGHT - x);
    let addr_room = RIGHT - (x + used) - advance(SMALL);
    let addr = printable(address);
    let addr_w = text_width(SMALL, addr.chars().count());
    if addr_w <= addr_room {
        draw_text(fb, &addr, RIGHT, base, SMALL, Alignment::Right);
    } else {
        text_fit(fb, &addr, RIGHT - addr_room, base, SMALL, addr_room);
    }
    let rule = base + descent(MEDIUM) + 3;
    fill(fb, MARGIN, rule, RIGHT - MARGIN, 1);
    rule
}

/// Side of one QR module, pixels.
const QR_MODULE: i32 = 3;
/// Blank modules kept round the QR code.
const QR_QUIET: i32 = 2;
/// The QR code is version 1 (21 x 21 modules): `HTTP://` and any IPv4
/// address fit it in alphanumeric mode at the lowest error correction.
const QR_VERSION: Version = Version::new(1);

/// The web UI's address as a QR code, bottom right below the rule at
/// `rule`. The URL is upper case so it fits version 1 in alphanumeric
/// mode; phones treat the scheme and an IP address case-insensitively.
/// Returns the x the links must stay left of: [`RIGHT`] when no code was
/// drawn (an address too long for version 1, or no room).
fn web_ui_qr(fb: &mut Framebuffer, rule: i32, address: &str) -> i32 {
    let url = format!("HTTP://{}", printable(address).to_ascii_uppercase());
    let mut temp = [0u8; QR_VERSION.buffer_len()];
    let mut out = [0u8; QR_VERSION.buffer_len()];
    let Ok(qr) = QrCode::encode_text(
        &url,
        &mut temp,
        &mut out,
        QrCodeEcc::Low,
        QR_VERSION,
        QR_VERSION,
        None,
        true,
    ) else {
        return RIGHT;
    };
    let quiet = QR_QUIET * QR_MODULE;
    let side = qr.size() * QR_MODULE;
    let x0 = WIDTH as i32 - quiet - side;
    let y0 = HEIGHT as i32 - quiet - side;
    if y0 - quiet < rule {
        return RIGHT;
    }
    for my in 0..qr.size() {
        for mx in 0..qr.size() {
            if qr.get_module(mx, my) {
                fill(
                    fb,
                    x0 + mx * QR_MODULE,
                    y0 + my * QR_MODULE,
                    QR_MODULE,
                    QR_MODULE,
                );
            }
        }
    }
    x0 - quiet - QR_MODULE
}

/// Height of one link row.
const ROW: i32 = 16;
/// Gap between the two link columns.
const COLUMN_GAP: i32 = 12;

/// The link grid and the last-heard line below the rule at `rule`, left
/// of `right`.
fn links(fb: &mut Framebuffer, rule: i32, right: i32, legs: &[Leg], last_heard: Option<&str>) {
    let first_top = rule + 7;
    let heard_base = BOTTOM - descent(SMALL);
    let grid_bottom = if last_heard.is_some() {
        heard_base - cap_height(SMALL) - 6
    } else {
        BOTTOM - descent(SMALL)
    };
    if let Some(name) = last_heard {
        let label = "Last heard ";
        text_left(fb, label, MARGIN, heard_base, SMALL);
        let x = MARGIN + text_width(SMALL, label.len()) + SMALL.character_spacing as i32;
        text_fit(fb, name, x, heard_base, SMALL, right - x);
    }
    if legs.is_empty() {
        let base = baseline_for_cap_top(SMALL, first_top);
        text_left(fb, "No links", MARGIN, base, SMALL);
        return;
    }
    // Rows whose capitals fit above grid_bottom.
    let rows = ((grid_bottom - first_top - cap_height(SMALL)) / ROW + 1).max(1) as usize;
    let slots = rows * 2;
    // One full-width column while the legs fit in it, so long names keep
    // more of their characters.
    let col_w = if legs.len() <= rows {
        right - MARGIN
    } else {
        (right - MARGIN - COLUMN_GAP) / 2
    };
    let shown = if legs.len() <= slots {
        legs.len()
    } else {
        slots - 1
    };
    for (i, leg) in legs.iter().take(shown).enumerate() {
        let (col, row) = (i / rows, i % rows);
        let x = MARGIN + col as i32 * (col_w + COLUMN_GAP);
        let top = first_top + row as i32 * ROW;
        link_cell(fb, x, top, col_w, leg);
    }
    if shown < legs.len() {
        let i = slots - 1;
        let (col, row) = (i / rows, i % rows);
        let x = MARGIN + col as i32 * (col_w + COLUMN_GAP);
        let base = baseline_for_cap_top(SMALL, first_top + row as i32 * ROW);
        let more = format!("+{} more", legs.len() - shown);
        text_fit(fb, &more, x, base, SMALL, col_w);
    }
}

/// One link: mode symbol, mode letter, name.
fn link_cell(fb: &mut Framebuffer, x: i32, top: i32, w: i32, leg: &Leg) {
    let base = baseline_for_cap_top(SMALL, top);
    let s = cap_height(SMALL) + 2;
    let (sym, letter): (Symbol, &str) = match leg.mode {
        Mode::Transceive => (sym_transceive, "T"),
        Mode::Monitor => (sym_monitor, "R"),
    };
    sym(fb, x, top - 1, s);
    let lx = x + s + 6;
    text_left(fb, letter, lx, base, SMALL);
    let nx = lx + advance(SMALL) + 5;
    text_fit(fb, &leg.name, nx, base, SMALL, x + w - nx);
}

/// A full-width message below the header: symbol and title in medium type,
/// detail in small type.
fn message(fb: &mut Framebuffer, above: i32, sym: Option<Symbol>, title: &str, detail: &str) {
    let top = above + 22;
    let base = baseline_for_cap_top(LARGE, top);
    let mut x = MARGIN;
    if let Some(sym) = sym {
        let s = cap_height(LARGE) + 2;
        sym(fb, x, top - 1, s);
        x += s + 8;
    }
    text_fit(fb, title, x, base, LARGE, RIGHT - x);
    let dbase = baseline_for_cap_top(MEDIUM, base + 14);
    text_fit(fb, detail, MARGIN, dbase, MEDIUM, RIGHT - MARGIN);
}

/// Draws into a [`Framebuffer`] at an integer scale: each pixel becomes a
/// `k` x `k` block, offset by `(x, y)`. Used to blow up ProFont's largest
/// size for the passkey.
struct Scaled<'a> {
    fb: &'a mut Framebuffer,
    k: i32,
    x: i32,
    y: i32,
}

impl OriginDimensions for Scaled<'_> {
    fn size(&self) -> Size {
        Size::new(WIDTH, HEIGHT)
    }
}

impl DrawTarget for Scaled<'_> {
    type Color = BinaryColor;
    type Error = core::convert::Infallible;

    fn draw_iter<I>(&mut self, pixels: I) -> Result<(), Self::Error>
    where
        I: IntoIterator<Item = Pixel<BinaryColor>>,
    {
        for Pixel(p, c) in pixels {
            if c == INK {
                fill(
                    self.fb,
                    self.x + p.x * self.k,
                    self.y + p.y * self.k,
                    self.k,
                    self.k,
                );
            }
        }
        Ok(())
    }
}

/// The instruction under the passkey.
pub(crate) const PASSKEY_INSTRUCTION: &str = "Type this passkey to pair";
/// Clear space between the passkey and the instruction.
const PASSKEY_GAP: i32 = 10;

/// The largest integer scale of [`LARGE`] at which `n` characters fit
/// across the panel and their capitals fit in `height` pixels.
pub(crate) fn passkey_scale(n: usize, height: i32) -> i32 {
    let fits =
        |k: i32| text_width(LARGE, n) * k <= RIGHT - MARGIN && cap_height(LARGE) * k <= height;
    let mut k = 1;
    while fits(k + 1) {
        k += 1;
    }
    k
}

/// Room for the passkey's capitals: from the top margin to the
/// instruction line, less the gap.
fn passkey_room() -> i32 {
    let ibase = BOTTOM - descent(MEDIUM);
    ibase - cap_height(MEDIUM) - PASSKEY_GAP - MARGIN
}

/// The pairing screen: the passkey as large as it fits, centred, and one
/// line of instruction.
fn passkey(fb: &mut Framebuffer, digits: &str) {
    let room = passkey_room();
    let k = passkey_scale(digits.len(), room);
    let w = text_width(LARGE, digits.len()) * k;
    let x = (WIDTH as i32 - w) / 2;
    let cap_top = MARGIN + (room - cap_height(LARGE) * k) / 2;
    // The glyph cell's top sits above the capitals by the font's ascent
    // less its cap height.
    let ascent = glyph_baseline(LARGE) - cap_height(LARGE);
    let mut target = Scaled {
        fb,
        k,
        x,
        y: cap_top - ascent * k,
    };
    let ts = TextStyleBuilder::new().baseline(Baseline::Top).build();
    let _ = Text::with_text_style(digits, Point::zero(), style(LARGE), ts).draw(&mut target);
    let ibase = BOTTOM - descent(MEDIUM);
    let iw = text_width(MEDIUM, PASSKEY_INSTRUCTION.len());
    text_left(
        fb,
        PASSKEY_INSTRUCTION,
        (WIDTH as i32 - iw) / 2,
        ibase,
        MEDIUM,
    );
}

/// The not-provisioned screen: what is wrong and what to do.
fn not_provisioned(fb: &mut Framebuffer, status: &Status) {
    let s = cap_height(LARGE) + 2;
    let top = HEADER_TOP + 1; // the symbol reaches one row above the capitals
    sym_cross(fb, MARGIN, top - 1, s);
    let x = MARGIN + s + 8;
    let base = baseline_for_cap_top(LARGE, top);
    text_fit(fb, "Not provisioned", x, base, LARGE, RIGHT - x);
    let b1 = baseline_for_cap_top(MEDIUM, base + 14);
    text_fit(
        fb,
        "Settings missing or invalid.",
        MARGIN,
        b1,
        MEDIUM,
        RIGHT - MARGIN,
    );
    let b2 = b1 + 20;
    text_fit(
        fb,
        "Set up by Bluetooth or USB.",
        MARGIN,
        b2,
        MEDIUM,
        RIGHT - MARGIN,
    );
    let ident = match (&status.callsign, &status.node_number) {
        (Some(c), Some(n)) => Some(format!("{c}  node {n}")),
        (None, Some(n)) => Some(format!("Node {n}")),
        (Some(c), None) => Some(c.clone()),
        (None, None) => None,
    };
    if let Some(ident) = ident {
        let b = BOTTOM - descent(SMALL);
        text_fit(fb, &ident, MARGIN, b, SMALL, RIGHT - MARGIN);
    }
}

#[cfg(test)]
mod tests {

    /// Ink in the QR code's area, bottom right below the rule.
    fn qr_ink(f: &Framebuffer) -> usize {
        (227..290)
            .flat_map(|x| (59..122).map(move |y| (x, y)))
            .filter(|&(x, y)| f.is_ink(x, y))
            .count()
    }

    fn online(address: &str, web_ui: bool) -> Status {
        Status {
            callsign: Some("N0CALL".into()),
            node_number: Some("123456".into()),
            state: State::Online {
                registration: Registration::Registered,
                address: address.into(),
                web_ui,
                legs: alloc::vec![],
            },
        }
    }

    #[test]
    fn qr_code_only_with_the_web_ui() {
        assert!(qr_ink(&render(&online("192.0.2.10", true), None)) > 500);
        assert_eq!(qr_ink(&render(&online("192.0.2.10", false), None)), 0);
        // The longest IPv4 address still fits version 1.
        assert!(qr_ink(&render(&online("255.255.255.255", true), None)) > 500);
    }

    use super::*;

    /// Rows of ink (top, bottom inclusive) of `s` drawn with its baseline
    /// at y = 64.
    fn ink_rows(s: &str, font: Font) -> (i32, i32) {
        let mut fb = Framebuffer::new();
        text_left(&mut fb, s, 10, 64, font);
        let rows: alloc::vec::Vec<i32> = (0..HEIGHT as i32)
            .filter(|&y| (0..WIDTH).any(|x| fb.is_ink(x, y as u32)))
            .collect();
        (rows[0], *rows.last().unwrap())
    }

    #[test]
    fn passkey_is_as_large_as_fits() {
        let room = passkey_room();
        let k = passkey_scale(6, room);
        assert!(k >= 3, "scale {k}");
        let next = k + 1;
        assert!(
            text_width(LARGE, 6) * next > RIGHT - MARGIN || cap_height(LARGE) * next > room,
            "scale {next} would also fit"
        );
        // The digits' ink is exactly k times the font's capitals.
        let f = render(
            &Status {
                callsign: None,
                node_number: None,
                state: State::Passkey(crate::Passkey::new(888_888)),
            },
            None,
        );
        let ink_rows: alloc::vec::Vec<u32> = (0..HEIGHT)
            .filter(|&y| (0..WIDTH).any(|x| f.is_ink(x, y)))
            .collect();
        let first = ink_rows[0] as i32;
        let digits_bottom = (first..HEIGHT as i32)
            .take_while(|&y| (0..WIDTH).any(|x| f.is_ink(x, y as u32)))
            .last()
            .unwrap();
        assert_eq!(digits_bottom - first + 1, cap_height(LARGE) * k);
    }

    #[test]
    fn cap_heights_match_the_glyphs() {
        for font in [LARGE, MEDIUM, SMALL] {
            let (top, bottom) = ink_rows("HNT", font);
            assert_eq!(
                (top, bottom),
                (64 - cap_height(font), 63),
                "{:?}",
                font.character_size
            );
        }
    }
}
