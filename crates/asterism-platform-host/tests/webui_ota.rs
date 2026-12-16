//! The firmware page's upload route over real HTTP on asterism-host, with
//! the update stand-in running the real update session: signed packages
//! accepted, others refused, the override, oversize, a wrong CSRF token,
//! the default-password gate, never while logged out, and an upload cut off
//! mid-way.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::{Arc, Mutex};

use asterism_platform_host::webui::{spawn, WebUiSettings};
use asterism_platform_host::webui_ota::BOARD;
use asterism_plugin_ota::image::CHIP_ID_ESP32S3;
use asterism_plugin_ota::manifest::{public_key_for, Manifest};
use asterism_plugin_ota::Version;
use sha2::{Digest, Sha256};

const SEED: [u8; 32] = [0x5a; 32];
const OTHER: [u8; 32] = [0x6b; 32];
const NEW_ADMIN: &str = "example-admin-pass-42";

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn app_image(len: usize) -> Vec<u8> {
    let mut img: Vec<u8> = (0..len).map(|i| (i * 31 % 251) as u8).collect();
    img[0] = 0xE9;
    img[1] = 5;
    img[12..14].copy_from_slice(&CHIP_ID_ESP32S3.to_le_bytes());
    img
}

fn package(seed: &[u8; 32], version: &str, image: &[u8]) -> Vec<u8> {
    // The image says it is the version it is signed as (a board refuses a
    // package whose image's app descriptor names another): magic word and
    // version where ESP-IDF puts them.
    let mut image = image.to_vec();
    image[32..36].copy_from_slice(&0xABCD_5432u32.to_le_bytes());
    image[48..80].fill(0);
    image[48..48 + version.len()].copy_from_slice(version.as_bytes());
    let image = &image[..];
    let sha: [u8; 32] = Sha256::digest(image).into();
    let m = Manifest::new(
        BOARD,
        &Version::parse(version).unwrap(),
        image.len() as u32,
        &sha,
        &public_key_for(seed),
    )
    .unwrap()
    .sign(seed);
    let mut p = m.as_bytes().to_vec();
    p.extend_from_slice(image);
    p
}

struct Client {
    addr: SocketAddr,
    cookies: Vec<(String, String)>,
}

struct Reply {
    status: u16,
    body: String,
}

impl Client {
    fn new(addr: SocketAddr) -> Self {
        Client {
            addr,
            cookies: vec![],
        }
    }

    fn request(
        &mut self,
        method: &str,
        path: &str,
        extra: &[(&str, String)],
        body: &[u8],
        cut_after: Option<usize>,
    ) -> Option<Reply> {
        let mut s = TcpStream::connect(self.addr).unwrap();
        let mut head = format!(
            "{method} {path} HTTP/1.1\r\nHost: {}\r\nContent-Length: {}\r\n",
            self.addr,
            body.len()
        );
        if !self.cookies.is_empty() {
            let c: Vec<String> = self
                .cookies
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect();
            head.push_str(&format!("Cookie: {}\r\n", c.join("; ")));
        }
        for (k, v) in extra {
            head.push_str(&format!("{k}: {v}\r\n"));
        }
        head.push_str("\r\n");
        s.write_all(head.as_bytes()).unwrap();
        let n = cut_after.unwrap_or(body.len()).min(body.len());
        // The server may answer (and close) before the body is sent.
        let _ = s.write_all(&body[..n]);
        if cut_after.is_some() {
            let _ = s.shutdown(std::net::Shutdown::Write);
        }
        let mut out = Vec::new();
        let _ = s.read_to_end(&mut out);
        let text = String::from_utf8_lossy(&out).into_owned();
        let (h, b) = text.split_once("\r\n\r\n")?;
        let status = h.split_whitespace().nth(1)?.parse().ok()?;
        for line in h
            .lines()
            .filter(|l| l.to_ascii_lowercase().starts_with("set-cookie:"))
        {
            let v = line.split_once(':').unwrap().1.trim();
            let (kv, attrs) = v.split_once(';').unwrap();
            let (k, val) = kv.split_once('=').unwrap();
            self.cookies.retain(|(n, _)| n != k);
            if !attrs.contains("Max-Age=0") {
                self.cookies.push((k.into(), val.into()));
            }
        }
        Some(Reply {
            status,
            body: b.to_string(),
        })
    }

    fn get(&mut self, path: &str) -> Reply {
        self.request("GET", path, &[], b"", None).unwrap()
    }

    fn post(&mut self, path: &str, form: &str) -> Reply {
        self.request(
            "POST",
            path,
            &[("Content-Type", "application/x-www-form-urlencoded".into())],
            form.as_bytes(),
            None,
        )
        .unwrap()
    }

    fn csrf(&mut self) -> String {
        let r = self.get("/firmware");
        let i = r.body.find("name=\"csrf\" value=\"").expect("csrf") + 19;
        r.body[i..i + 32].to_string()
    }

    fn login(&mut self, pw: &str) {
        self.get("/login");
        let t = self
            .cookies
            .iter()
            .find(|(k, _)| k == "login_csrf")
            .unwrap()
            .1
            .clone();
        assert_eq!(
            self.post("/login", &format!("csrf={t}&password={pw}"))
                .status,
            303
        );
    }

    fn change_password(&mut self) {
        let c = self.csrf();
        let r = self.post(
            "/password",
            &format!("csrf={c}&current=asterism&new={NEW_ADMIN}&confirm={NEW_ADMIN}"),
        );
        assert_eq!(r.status, 200);
    }

    fn upload(
        &mut self,
        query: &str,
        csrf: Option<&str>,
        body: &[u8],
        cut: Option<usize>,
    ) -> Option<Reply> {
        let mut extra = vec![("Content-Type", "application/octet-stream".to_string())];
        if let Some(c) = csrf {
            extra.push(("X-CSRF-Token", c.to_string()));
        }
        self.request(
            "POST",
            &format!("/firmware/upload{query}"),
            &extra,
            body,
            cut,
        )
    }
}

fn server() -> SocketAddr {
    let w = WebUiSettings {
        enable: true,
        port: 0,
        ota_public_key: Some(hex(&public_key_for(&SEED))),
        ..WebUiSettings::default()
    };
    spawn(
        &w,
        123456,
        4570,
        Arc::new(Mutex::new(None)),
        std::sync::mpsc::sync_channel(1).0,
        false,
        Default::default(),
    )
    .unwrap()
}

#[test]
fn signed_packages_install_and_others_are_refused() {
    let addr = server();
    let mut c = Client::new(addr);
    c.login("asterism");
    c.change_password();
    let csrf = c.csrf();
    let img = app_image(40_000);

    let r = c
        .upload("", Some(&csrf), &package(&SEED, "9.9.9", &img), None)
        .unwrap();
    assert_eq!(r.status, 200, "{}", r.body);
    assert!(r.body.contains("\"ok\":true") && r.body.contains("9.9.9"));
    let page = c.get("/firmware").body;
    assert!(
        page.contains("Installed"),
        "progress ends in the installed state"
    );

    // Installed and waiting for a restart: another upload is refused before
    // its body is read, and the page is asked to confirm a replacement.
    let r = c
        .upload("", Some(&csrf), &package(&SEED, "9.9.9", &img), None)
        .unwrap();
    assert_eq!(r.status, 409, "{}", r.body);
    assert!(r.body.contains("\"needs\":\"replace\""), "{}", r.body);
    assert!(r.body.contains("waiting for a restart"), "{}", r.body);

    // Another key: refused, the override is offered.
    let r = c
        .upload(
            "?replace=1",
            Some(&csrf),
            &package(&OTHER, "9.9.9", &img),
            None,
        )
        .unwrap();
    assert_eq!(r.status, 409);
    assert!(r.body.contains("\"needs\":\"unsigned\""), "{}", r.body);
    // Older: refused, the downgrade confirmation is offered, then accepted.
    let r = c
        .upload(
            "?replace=1",
            Some(&csrf),
            &package(&SEED, "0.0.1", &img),
            None,
        )
        .unwrap();
    assert!(r.body.contains("\"needs\":\"older\""), "{}", r.body);
    let r = c
        .upload(
            "?older=1&replace=1",
            Some(&csrf),
            &package(&SEED, "0.0.1", &img),
            None,
        )
        .unwrap();
    assert_eq!(r.status, 200, "{}", r.body);
    // A bare image with the override (and the downgrade confirmation, since
    // its version is unknown).
    let r = c
        .upload(
            "?older=1&unsigned=1&confirm_unsigned=1&replace=1",
            Some(&csrf),
            &img,
            None,
        )
        .unwrap();
    assert_eq!(r.status, 200, "{}", r.body);
    // Not an update at all.
    let r = c
        .upload("?replace=1", Some(&csrf), &vec![0u8; 5000], None)
        .unwrap();
    assert_eq!(r.status, 409);
}

#[test]
fn refused_before_the_body_is_read() {
    let addr = server();
    let img = app_image(40_000);
    let pkg = package(&SEED, "9.9.9", &img);
    // Logged out.
    let mut anon = Client::new(addr);
    let r = anon
        .upload("?csrf=0123456789abcdef0123456789abcdef", None, &pkg, None)
        .unwrap();
    assert_eq!(r.status, 403);
    // Logged in, default password.
    let mut c = Client::new(addr);
    c.login("asterism");
    let csrf = c.csrf();
    let r = c.upload("", Some(&csrf), &pkg, None).unwrap();
    assert_eq!(r.status, 403);
    assert!(r.body.contains("default"), "{}", r.body);
    c.change_password();
    // Wrong token.
    let r = c
        .upload("", Some("0123456789abcdef0123456789abcdef"), &pkg, None)
        .unwrap();
    assert_eq!(r.status, 403);
    // Oversize: refused from the declared length alone.
    let csrf = c.csrf();
    let mut s = TcpStream::connect(addr).unwrap();
    let cookies: Vec<String> = c.cookies.iter().map(|(k, v)| format!("{k}={v}")).collect();
    write!(
        s,
        "POST /firmware/upload HTTP/1.1\r\nHost: {addr}\r\nCookie: {}\r\nX-CSRF-Token: {csrf}\r\nContent-Length: 999999999\r\n\r\n",
        cookies.join("; ")
    )
    .unwrap();
    let mut out = String::new();
    let _ = s.read_to_string(&mut out);
    assert!(out.starts_with("HTTP/1.1 413"), "{out}");
}

#[test]
fn an_upload_cut_off_midway_installs_nothing() {
    let addr = server();
    let mut c = Client::new(addr);
    c.login("asterism");
    c.change_password();
    let csrf = c.csrf();
    let pkg = package(&SEED, "9.9.9", &app_image(60_000));
    let r = c.upload("", Some(&csrf), &pkg, Some(20_000));
    if let Some(r) = r {
        assert_ne!(r.status, 200);
    }
    let page = c.get("/firmware/live").body;
    assert!(!page.contains("Installed"), "{page}");
    // The service is free again.
    let r = c.upload("", Some(&csrf), &pkg, None).unwrap();
    assert_eq!(r.status, 200, "{}", r.body);
}

/// Sends an upload without reading the reply; returns the open connection.
fn upload_unanswered(c: &Client, query: &str, csrf: &str, body: &[u8]) -> TcpStream {
    let mut s = TcpStream::connect(c.addr).unwrap();
    let cookies: Vec<String> = c.cookies.iter().map(|(k, v)| format!("{k}={v}")).collect();
    let head = format!(
        "POST /firmware/upload{query} HTTP/1.1\r\nHost: {}\r\nContent-Length: {}\r\nCookie: {}\r\nContent-Type: application/octet-stream\r\nX-CSRF-Token: {csrf}\r\n\r\n",
        c.addr,
        body.len(),
        cookies.join("; ")
    );
    s.write_all(head.as_bytes()).unwrap();
    s.write_all(body).unwrap();
    s
}

fn reply_of(mut s: TcpStream) -> Reply {
    let mut out = Vec::new();
    s.read_to_end(&mut out).unwrap();
    let text = String::from_utf8_lossy(&out).into_owned();
    let (h, b) = text.split_once("\r\n\r\n").expect("a reply");
    Reply {
        status: h.split_whitespace().nth(1).unwrap().parse().unwrap(),
        body: b.to_string(),
    }
}

#[test]
fn a_second_upload_before_the_first_is_answered() {
    let addr = server();
    let mut c = Client::new(addr);
    c.login("asterism");
    c.change_password();
    let csrf = c.csrf();
    let img = app_image(40_000);
    // The first upload is sent whole; its reply is not read yet.
    let first = upload_unanswered(&c, "", &csrf, &package(&SEED, "9.9.9", &img));
    // The second starts at once.
    let second = c
        .upload("", Some(&csrf), &package(&SEED, "9.9.8", &img), None)
        .expect("the second upload is answered");
    // Both get an answer: the first installed, the second refused because
    // an update now waits for a restart (and the page is told to confirm).
    let first = reply_of(first);
    assert_eq!(first.status, 200, "{}", first.body);
    assert!(first.body.contains("\"ok\":true"), "{}", first.body);
    assert_eq!(second.status, 409, "{}", second.body);
    assert!(
        second.body.contains("\"needs\":\"replace\""),
        "{}",
        second.body
    );
    // Confirmed, the replacement goes in.
    let third = c
        .upload(
            "?replace=1",
            Some(&csrf),
            &package(&SEED, "9.9.8", &img),
            None,
        )
        .unwrap();
    assert_eq!(third.status, 200, "{}", third.body);
}

#[test]
fn every_refusal_says_why_and_what_would_allow_it() {
    let addr = server();
    let mut c = Client::new(addr);
    c.login("asterism");
    c.change_password();
    let csrf = c.csrf();
    let img = app_image(40_000);
    let mut cases: Vec<(&str, Vec<u8>, &str, &str)> = vec![
        (
            "other key",
            package(&OTHER, "9.9.9", &img),
            "this board accepts only key",
            "\"unsigned\"",
        ),
        (
            "older",
            package(&SEED, "0.0.1", &img),
            "older than the running",
            "\"older\"",
        ),
        ("unsigned", img.clone(), "unsigned", "\"unsigned\""),
        (
            "not an update",
            vec![0u8; 5000],
            "not an Asterism update",
            "null",
        ),
    ];
    // Another board's package.
    {
        let mut im = img.clone();
        im[32..36].copy_from_slice(&0xABCD_5432u32.to_le_bytes());
        im[48..53].copy_from_slice(b"9.9.9");
        let sha: [u8; 32] = Sha256::digest(&im).into();
        let m = Manifest::new(
            "esp32s3-generic",
            &Version::parse("9.9.9").unwrap(),
            im.len() as u32,
            &sha,
            &public_key_for(&SEED),
        )
        .unwrap()
        .sign(&SEED);
        let mut p = m.as_bytes().to_vec();
        p.extend_from_slice(&im);
        cases.push(("other board", p, "built for board esp32s3-generic", "null"));
    }
    // A damaged image (hash).
    {
        let mut p = package(&SEED, "9.9.9", &img);
        let n = p.len() - 10;
        p[n] ^= 0xff;
        cases.push(("bad hash", p, "SHA-256 does not match", "null"));
    }
    for (what, body, reason, needs) in cases {
        let r = c.upload("", Some(&csrf), &body, None).unwrap();
        assert_eq!(r.status, 409, "{what}: {}", r.body);
        assert!(r.body.contains(reason), "{what}: {}", r.body);
        assert!(
            r.body.contains(&format!("\"needs\":{needs}")),
            "{what}: {}",
            r.body
        );
    }
}

impl Client {
    /// The firmware page's preflight: the file's first 264 bytes, its size
    /// and the same flags as the upload.
    fn check(&mut self, query: &str, csrf: &str, file: &[u8]) -> Reply {
        let sep = if query.is_empty() { "?" } else { "&" };
        let path = format!("/firmware/check{query}{sep}size={}&csrf={csrf}", file.len());
        self.request(
            "POST",
            &path,
            &[("Content-Type", "application/octet-stream".to_string())],
            &file[..file.len().min(264)],
            None,
        )
        .unwrap()
    }
}

/// The preflight answers exactly what the upload of the same file would:
/// status, message and `needs`, for every decision that needs no body.
#[test]
fn the_preflight_answers_as_the_upload_does() {
    let addr = server();
    let mut c = Client::new(addr);
    c.login("asterism");
    // The default password: both refused the same way.
    let csrf = c.csrf();
    let img = app_image(40_000);
    let good = package(&SEED, "9.9.9", &img);
    let pre = c.check("", &csrf, &good);
    let up = c.upload("", Some(&csrf), &good, None).unwrap();
    assert_eq!((pre.status, &pre.body), (up.status, &up.body));
    c.change_password();
    let csrf = c.csrf();
    let other_board = {
        let mut im = img.clone();
        im[32..36].copy_from_slice(&0xABCD_5432u32.to_le_bytes());
        im[48..53].copy_from_slice(b"9.9.9");
        let sha: [u8; 32] = Sha256::digest(&im).into();
        let m = Manifest::new(
            "esp32s3-generic",
            &Version::parse("9.9.9").unwrap(),
            im.len() as u32,
            &sha,
            &public_key_for(&SEED),
        )
        .unwrap()
        .sign(&SEED);
        let mut p = m.as_bytes().to_vec();
        p.extend_from_slice(&im);
        p
    };
    let cases: Vec<(&str, Vec<u8>, &str)> = vec![
        ("other key", package(&OTHER, "9.9.9", &img), ""),
        ("older", package(&SEED, "0.0.1", &img), ""),
        ("unsigned", img.clone(), ""),
        (
            "unsigned, override, not older",
            img.clone(),
            "?unsigned=1&confirm_unsigned=1",
        ),
        ("not an update", vec![0u8; 5000], ""),
        ("other board", other_board, ""),
    ];
    for (what, file, query) in cases {
        let pre = c.check(query, &csrf, &file);
        let up = c.upload(query, Some(&csrf), &file, None).unwrap();
        assert_eq!(pre.status, up.status, "{what}: {} / {}", pre.body, up.body);
        assert_eq!(pre.body, up.body, "{what}");
        assert!(pre.status >= 400, "{what} should be refused: {}", pre.body);
    }
    // Accepted: the preflight says so and names the version; the upload
    // then installs it.
    let pre = c.check("", &csrf, &good);
    assert_eq!(pre.status, 200, "{}", pre.body);
    assert!(
        pre.body.contains("\"ok\":true") && pre.body.contains("9.9.9"),
        "{}",
        pre.body
    );
    let up = c.upload("", Some(&csrf), &good, None).unwrap();
    assert_eq!(up.status, 200, "{}", up.body);
    // Pending now: both ask to confirm the replacement.
    let pre = c.check("", &csrf, &good);
    let up = c.upload("", Some(&csrf), &good, None).unwrap();
    assert_eq!((pre.status, &pre.body), (up.status, &up.body));
    assert!(pre.body.contains("\"needs\":\"replace\""), "{}", pre.body);
    // The preflight is advisory: a wrong size it would pass is still caught
    // by the upload (here, a short body is refused by the preflight too).
    let pre = c
        .request(
            "POST",
            &format!(
                "/firmware/check?replace=1&size={}&csrf={csrf}",
                good.len() - 1
            ),
            &[],
            &good[..264],
            None,
        )
        .unwrap();
    assert_eq!(pre.status, 409, "{}", pre.body);
    // Not logged in: refused before anything.
    let mut stranger = Client::new(addr);
    let r = stranger.check("", "0", &good);
    assert_eq!(r.status, 403, "{}", r.body);
}
