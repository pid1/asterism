//! `asterism-ota-tool`: update packages on a computer.
//!
//! ```text
//! asterism-ota-tool keygen  --private KEY.pem --public KEY.pub.pem
//! asterism-ota-tool sign    --key KEY.pem --board B --version V --image APP.bin
//!                           --manifest OUT.manifest --package OUT-ota.bin [--slot-size N]
//!                           [--secure-boot-digest DIGEST.bin]...
//! asterism-ota-tool body    --public KEY.pub.pem --board B --version V --image APP.bin --out BODY
//!                           [--slot-size N] [--secure-boot-digest DIGEST.bin]...
//! asterism-ota-tool attach  --public KEY.pub.pem --body BODY --signature SIG --image APP.bin
//!                           --manifest OUT.manifest --package OUT-ota.bin
//!                           [--secure-boot-digest DIGEST.bin]...
//! asterism-ota-tool verify  --public KEY.pub.pem --board B --running V --package P [--chip esp32s3|esp32s2]
//!                           [--source upload|fetch|unattended|local] [--allow-older]
//!                           [--allow-unsigned] [--default-password] [--not-logged-in]
//!                           [--slot-size N] [--out-image FILE] [--secure-boot-digest DIGEST.bin]...
//! asterism-ota-tool inspect --package P
//! asterism-ota-tool check-key --image APP.bin --expect KEY.pub.pem [--forbid OTHER.pub.pem]...
//! ```
//!
//! `body` and `attach` split signing so the private key never meets this
//! tool: the release job signs the 120-byte body with `openssl pkeyutl
//! -sign -rawin`, and `attach` checks that signature before assembling.
//! `verify` runs exactly the session a board runs (same crate, same
//! checks) against a file, so it is the test harness for packages before a
//! board has a web UI. Private keys are never printed.
//!
//! Secure Boot: a board id ending in `-hardened-sb` (`harden build
//! --secure-boot`) runs only images signed with its owner's Secure Boot
//! key, and ESP-IDF on the board refuses any other update. For such a
//! board `sign`, `body`, `attach` and `verify` need `--secure-boot-digest`
//! (the key digest the board has in eFuse, 32 bytes, as `harden keys`
//! writes it to `firmware/hardening.local/secure-boot-key-digest.bin`) and
//! refuse an image without a valid Secure Boot v2 signature by that key
//! (`asterism_plugin_ota::secure_boot`), or one not padded the way
//! `harden build` pads it. So an update for such a board carries both
//! signatures: Secure Boot over the image, Ed25519 over the manifest
//! that holds the signed image's SHA-256.
//!
//! The app slot an image must fit defaults to the chip's: 3 MB on the
//! ESP32-S3 boards (firmware/partitions.csv), 1984 KiB on the ESP32-S2
//! MagTag (firmware/partitions-4mb.csv). `sign` and `body` read the chip
//! from the image; `verify` takes it from `--chip`. `--slot-size` overrides.

use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::process::ExitCode;

use asterism_plugin_ota::image::{CHIP_ID_ESP32S2, CHIP_ID_ESP32S3};
use asterism_plugin_ota::manifest::{self, public_key_for, Manifest};
use asterism_plugin_ota::secure_boot;
use asterism_plugin_ota::{
    pem, Gate, Options, Policy, Session, Signed, Sink, SinkError, Source, Version,
};
use sha2::{Digest, Sha256};

/// `ota_0`/`ota_1` in firmware/partitions.csv (the ESP32-S3 boards).
const SLOT_SIZE_ESP32S3: u32 = 3 * 1024 * 1024;
/// `ota_0`/`ota_1` in firmware/partitions-4mb.csv (the ESP32-S2 MagTag).
const SLOT_SIZE_ESP32S2: u32 = 0x1F_0000;

/// The app slot size for a chip's boards.
fn default_slot_size(chip_id: u16) -> u32 {
    if chip_id == CHIP_ID_ESP32S2 {
        SLOT_SIZE_ESP32S2
    } else {
        SLOT_SIZE_ESP32S3
    }
}

/// `--slot-size` if given, otherwise the chip's slot.
fn slot_size(a: &Args, chip_id: u16) -> Res<u32> {
    match a.opt("--slot-size") {
        Some(s) => s
            .parse()
            .map_err(|_| "--slot-size must be a number".to_string()),
        None => Ok(default_slot_size(chip_id)),
    }
}

type Res<T> = Result<T, String>;

struct Args {
    flags: HashMap<String, Vec<String>>,
    switches: Vec<String>,
}

const SWITCHES: &[&str] = &[
    "--allow-older",
    "--allow-unsigned",
    "--default-password",
    "--not-logged-in",
];

impl Args {
    fn parse(argv: &[String]) -> Res<Args> {
        let mut flags: HashMap<String, Vec<String>> = HashMap::new();
        let mut switches = Vec::new();
        let mut it = argv.iter();
        while let Some(a) = it.next() {
            if SWITCHES.contains(&a.as_str()) {
                switches.push(a.clone());
            } else if a.starts_with("--") {
                let v = it.next().ok_or_else(|| format!("{a} needs a value"))?;
                flags.entry(a.clone()).or_default().push(v.clone());
            } else {
                return Err(format!("unexpected argument {a:?}"));
            }
        }
        Ok(Args { flags, switches })
    }

    fn get(&self, name: &str) -> Res<&str> {
        self.opt(name).ok_or_else(|| format!("{name} is required"))
    }

    fn opt(&self, name: &str) -> Option<&str> {
        self.flags
            .get(name)
            .and_then(|v| v.last())
            .map(String::as_str)
    }

    fn all(&self, name: &str) -> &[String] {
        self.flags.get(name).map_or(&[], Vec::as_slice)
    }

    fn has(&self, name: &str) -> bool {
        self.switches.iter().any(|s| s == name)
    }
}

fn read(path: &str) -> Res<Vec<u8>> {
    fs::read(path).map_err(|e| format!("{path}: {e}"))
}

fn read_text(path: &str) -> Res<String> {
    fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))
}

fn write(path: &str, data: &[u8]) -> Res<()> {
    fs::write(path, data).map_err(|e| format!("{path}: {e}"))
}

/// Writes a private key readable by its owner only, refusing to overwrite.
fn write_private(path: &str, data: &[u8]) -> Res<()> {
    let mut o = fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    let mut f = o.open(path).map_err(|e| format!("{path}: {e}"))?;
    f.write_all(data).map_err(|e| format!("{path}: {e}"))
}

fn public_key(path: &str) -> Res<[u8; 32]> {
    pem::parse_public_key(&read_text(path)?).map_err(|e| format!("{path}: {e}"))
}

fn private_key(path: &str) -> Res<[u8; 32]> {
    // The error names the file, never its contents.
    pem::parse_private_key(&read_text(path)?).map_err(|e| format!("{path}: {e}"))
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn image_and_version(a: &Args) -> Res<(Vec<u8>, Version, String)> {
    let image = read(a.get("--image")?)?;
    let version = Version::parse(a.get("--version")?).map_err(|e| format!("--version: {e}"))?;
    let board = a.get("--board")?.to_string();
    if !manifest::valid_board(&board) {
        return Err("--board must be 1 to 32 characters of a-z, 0-9 and -".into());
    }
    // The same header check a board runs before writing, for the chip the
    // image says it is for (the boards are ESP32-S3s and the S2 MagTag).
    let chip = match asterism_plugin_ota::image::chip_id(&image) {
        Some(c @ (CHIP_ID_ESP32S3 | CHIP_ID_ESP32S2)) => c,
        _ => CHIP_ID_ESP32S3,
    };
    asterism_plugin_ota::image::check_header(&image, chip).map_err(|e| format!("--image: {e}"))?;
    // A board refuses a package whose image says it is another version.
    let own =
        asterism_plugin_ota::image::app_version(&image).map_err(|e| format!("--image: {e}"))?;
    if Version::parse(own).ok() != Some(version) {
        return Err(format!(
            "--image says it is version {own}, not --version {version}: sign each build only as its own version"
        ));
    }
    secure_boot_check(a, &board, &image).map_err(|e| format!("--image: {e}"))?;
    let slot = slot_size(a, chip)?;
    if image.len() as u64 > u64::from(slot) {
        return Err(format!(
            "--image is {} bytes, the slot holds {slot}",
            image.len()
        ));
    }
    Ok((image, version, board))
}

/// The Secure Boot key digests given with `--secure-boot-digest`.
fn secure_boot_digests(a: &Args) -> Res<Vec<secure_boot::KeyDigest>> {
    a.all("--secure-boot-digest")
        .iter()
        .map(|p| {
            read(p)?.try_into().map_err(|_| {
                format!("{p}: a Secure Boot key digest is 32 bytes (`espsecure digest_sbv2_public_key`)")
            })
        })
        .collect()
}

/// For a Secure Boot board (or whenever `--secure-boot-digest` is given):
/// the image must carry a Secure Boot v2 signature by a trusted key, as
/// ESP-IDF checks on the board, and be padded as `harden build` pads it.
fn secure_boot_check(a: &Args, board: &str, image: &[u8]) -> Res<()> {
    let trusted = secure_boot_digests(a)?;
    if trusted.is_empty() {
        if asterism_plugin_ota::needs_secure_boot(board) {
            return Err(format!(
                "board {board} has Secure Boot: give its key digest with --secure-boot-digest \
                 (firmware/hardening.local/secure-boot-key-digest.bin)"
            ));
        }
        return Ok(());
    }
    let block = secure_boot::verify(image, &trusted).map_err(|e| e.to_string())?;
    if !secure_boot::padded(image) {
        return Err(
            "the signed image does not end on a 64 KiB boundary: build it with \
                    `harden build --secure-boot`, which pads it (elf2image --secure-pad-v2)"
                .into(),
        );
    }
    println!(
        "Secure Boot: signature block {block} verifies with trusted key digest {}",
        hex(&secure_boot::block_key_digest(
            &image[image.len() - secure_boot::SECTOR + block * secure_boot::BLOCK_LEN..]
                [..secure_boot::BLOCK_LEN]
        ))
    );
    Ok(())
}

fn unsigned_manifest(a: &Args, signer: &[u8; 32]) -> Res<(Manifest, Vec<u8>)> {
    let (image, version, board) = image_and_version(a)?;
    let sha: [u8; 32] = Sha256::digest(&image).into();
    let m = Manifest::new(&board, &version, image.len() as u32, &sha, signer)
        .map_err(|e| e.to_string())?;
    Ok((m, image))
}

fn write_outputs(a: &Args, m: &Manifest, image: &[u8]) -> Res<()> {
    write(a.get("--manifest")?, m.as_bytes())?;
    let mut p = m.as_bytes().to_vec();
    p.extend_from_slice(image);
    write(a.get("--package")?, &p)?;
    println!(
        "signed: board {} version {} image {} bytes sha256 {} key {}",
        m.board(),
        m.version(),
        m.image_size(),
        hex(m.image_sha256()),
        hex(&m.key_id())
    );
    Ok(())
}

fn cmd_keygen(a: &Args) -> Res<()> {
    let mut seed = [0u8; 32];
    getrandom::fill(&mut seed).map_err(|e| format!("random: {e}"))?;
    let public = public_key_for(&seed);
    write_private(a.get("--private")?, pem::private_key_pem(&seed).as_bytes())?;
    write(a.get("--public")?, pem::public_key_pem(&public).as_bytes())?;
    println!(
        "wrote {} (private, mode 600) and {} (public); key id {}",
        a.get("--private")?,
        a.get("--public")?,
        hex(&manifest::key_id(&public))
    );
    Ok(())
}

fn cmd_sign(a: &Args) -> Res<()> {
    let seed = private_key(a.get("--key")?)?;
    let (m, image) = unsigned_manifest(a, &public_key_for(&seed))?;
    let m = m.sign(&seed);
    write_outputs(a, &m, &image)
}

fn cmd_body(a: &Args) -> Res<()> {
    let public = public_key(a.get("--public")?)?;
    let (m, _) = unsigned_manifest(a, &public)?;
    write(a.get("--out")?, m.body())
}

fn cmd_attach(a: &Args) -> Res<()> {
    let public = public_key(a.get("--public")?)?;
    let (m, image) = unsigned_manifest(a, &public)?;
    let body = read(a.get("--body")?)?;
    if body != m.body() {
        return Err("--body does not match the manifest for this image, board and version".into());
    }
    let sig: [u8; 64] = read(a.get("--signature")?)?
        .try_into()
        .map_err(|_| "--signature must be 64 bytes (a raw Ed25519 signature)".to_string())?;
    let m = m.with_signature(&sig);
    if !m.verify(&public) {
        return Err("the signature does not verify with --public".into());
    }
    write_outputs(a, &m, &image)
}

/// Collects the image (if asked) and counts bytes.
struct FileSink(Option<Vec<u8>>, u64);

impl Sink for FileSink {
    fn write(&mut self, data: &[u8]) -> Result<(), SinkError> {
        if let Some(v) = &mut self.0 {
            v.extend_from_slice(data);
        }
        self.1 += data.len() as u64;
        Ok(())
    }
}

fn cmd_verify(a: &Args) -> Res<()> {
    let source = match a.opt("--source").unwrap_or("upload") {
        "upload" => Source::Upload,
        "fetch" => Source::Fetch,
        "unattended" => Source::Unattended,
        "local" => Source::LocalTrigger,
        s => {
            return Err(format!(
                "--source {s:?}: upload, fetch, unattended or local"
            ))
        }
    };
    let chip_id = match a.opt("--chip") {
        None | Some("esp32s3") => CHIP_ID_ESP32S3,
        Some("esp32s2") => CHIP_ID_ESP32S2,
        Some(other) => return Err(format!("--chip must be esp32s3 or esp32s2, not {other}")),
    };
    let slot_size = slot_size(a, chip_id)?;
    let policy_board = a.get("--board")?.to_string();
    let policy = Policy {
        board: policy_board.clone(),
        chip_id,
        running: Version::parse(a.get("--running")?).map_err(|e| format!("--running: {e}"))?,
        public_key: public_key(a.get("--public")?)?,
        slot_size,
        source,
        options: Options {
            allow_older: a.has("--allow-older"),
            allow_unsigned: a.has("--allow-unsigned"),
            replace_pending: false,
        },
    };
    let gate = Gate {
        admin_logged_in: !a.has("--not-logged-in"),
        admin_password_is_default: a.has("--default-password"),
    };
    let data = read(a.get("--package")?)?;
    let secure_boot = asterism_plugin_ota::needs_secure_boot(&policy_board)
        || a.opt("--secure-boot-digest").is_some();
    let keep_image = secure_boot || a.opt("--out-image").is_some();
    let mut sink = FileSink(keep_image.then(Vec::new), 0);
    let mut s = Session::new(policy, gate).map_err(|e| format!("refused: {e}"))?;
    // Feed in 4 KiB pieces, as a board's slot writer does.
    for c in data.chunks(4096) {
        s.feed(c, &mut sink).map_err(|e| format!("refused: {e}"))?;
    }
    let v = s.finish().map_err(|e| format!("refused: {e}"))?;
    // What ESP-IDF's esp_ota_end checks on a Secure Boot board, after the
    // session's checks and before the slot can be selected.
    if secure_boot {
        let image = sink.0.as_deref().unwrap_or_default();
        secure_boot_check(a, &policy_board, image).map_err(|e| format!("refused: {e}"))?;
    }
    let signed = match v.accepted.signed {
        Signed::OwnKey => "signed with this board's key".to_string(),
        Signed::NotOwnKey { key_id, .. } => format!(
            "NOT signed with this board's key (names key {})",
            hex(&key_id)
        ),
        Signed::Unsigned => "UNSIGNED".to_string(),
    };
    println!(
        "accepted: version {}, {signed}, {} bytes, sha256 {}{}",
        v.accepted
            .version
            .map_or_else(|| "unknown".to_string(), |v| v.to_string()),
        v.size,
        hex(&v.sha256),
        if v.accepted.downgrade {
            ", downgrade confirmed"
        } else {
            ""
        }
    );
    if let (Some(path), Some(img)) = (a.opt("--out-image"), sink.0) {
        write(path, &img)?;
    }
    Ok(())
}

fn cmd_inspect(a: &Args) -> Res<()> {
    let data = read(a.get("--package")?)?;
    let m = Manifest::parse(&data).map_err(|e| e.to_string())?;
    let image = &data[manifest::LEN.min(data.len())..];
    let sha: [u8; 32] = Sha256::digest(image).into();
    println!("board      {}", m.board());
    println!("version    {}", m.version());
    println!(
        "image size {} (package holds {})",
        m.image_size(),
        image.len()
    );
    println!(
        "sha256     {} ({})",
        hex(m.image_sha256()),
        if &sha == m.image_sha256() {
            "matches"
        } else {
            "DOES NOT MATCH"
        }
    );
    println!(
        "key id     {} (claimed; `verify` checks it)",
        hex(&m.key_id())
    );
    Ok(())
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

fn cmd_check_key(a: &Args) -> Res<()> {
    let image = read(a.get("--image")?)?;
    let expect = public_key(a.get("--expect")?)?;
    if !contains(&image, &expect) {
        return Err(format!(
            "the image does not contain the expected public key ({}, id {})",
            a.get("--expect")?,
            hex(&manifest::key_id(&expect))
        ));
    }
    for f in a.all("--forbid") {
        let k = public_key(f)?;
        if k == expect {
            return Err(format!("--expect and --forbid {f} are the same key"));
        }
        if contains(&image, &k) {
            return Err(format!("the image contains the forbidden public key {f}"));
        }
    }
    println!(
        "ok: the image holds key {} and none of the {} forbidden key(s)",
        hex(&manifest::key_id(&expect)),
        a.all("--forbid").len()
    );
    Ok(())
}

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let Some((cmd, rest)) = argv.split_first() else {
        eprintln!("usage: asterism-ota-tool keygen|sign|body|attach|verify|inspect|check-key ... (see the crate docs)");
        return ExitCode::from(2);
    };
    let run = || -> Res<()> {
        let a = Args::parse(rest)?;
        match cmd.as_str() {
            "keygen" => cmd_keygen(&a),
            "sign" => cmd_sign(&a),
            "body" => cmd_body(&a),
            "attach" => cmd_attach(&a),
            "verify" => cmd_verify(&a),
            "inspect" => cmd_inspect(&a),
            "check-key" => cmd_check_key(&a),
            c => Err(format!("unknown command {c:?}")),
        }
    };
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("asterism-ota-tool {cmd}: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The slot sizes match the partition tables the boards are flashed with.
    #[test]
    fn slot_sizes_match_the_partition_tables() {
        let fw = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../firmware");
        let ota0 = |file: &str| -> u32 {
            let csv = std::fs::read_to_string(fw.join(file)).unwrap();
            let line = csv.lines().find(|l| l.starts_with("ota_0,")).unwrap();
            let size = line.split(',').nth(4).unwrap().trim();
            match size.strip_suffix('M') {
                Some(m) => m.parse::<u32>().unwrap() * 1024 * 1024,
                None => u32::from_str_radix(size.trim_start_matches("0x"), 16).unwrap(),
            }
        };
        assert_eq!(ota0("partitions.csv"), default_slot_size(CHIP_ID_ESP32S3));
        assert_eq!(
            ota0("partitions-4mb.csv"),
            default_slot_size(CHIP_ID_ESP32S2)
        );
    }

    #[test]
    fn slot_size_flag_overrides_the_chip() {
        let argv = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let none = Args::parse(&argv(&[])).unwrap();
        assert_eq!(slot_size(&none, CHIP_ID_ESP32S2).unwrap(), 0x1F_0000);
        assert_eq!(slot_size(&none, CHIP_ID_ESP32S3).unwrap(), 3 * 1024 * 1024);
        let set = Args::parse(&argv(&["--slot-size", "4096"])).unwrap();
        assert_eq!(slot_size(&set, CHIP_ID_ESP32S2).unwrap(), 4096);
        let bad = Args::parse(&argv(&["--slot-size", "big"])).unwrap();
        assert!(slot_size(&bad, CHIP_ID_ESP32S3).is_err());
    }

    #[test]
    fn contains_finds_subslices() {
        assert!(contains(b"abcdef", b"cde"));
        assert!(!contains(b"abcdef", b"cdf"));
        assert!(!contains(b"ab", b"abc"));
    }

    /// Secure Boot boards: the fixtures of asterism-plugin-ota's
    /// tests/secure_boot.rs (an image signed with a throwaway RSA-3072 key
    /// whose private half was deleted) and the public development update key.
    mod secure_boot_boards {
        use super::super::*;
        use std::path::PathBuf;

        fn data(name: &str) -> PathBuf {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../asterism-plugin-ota/tests/data/secure-boot")
                .join(name)
        }

        fn dev_key(ext: &str) -> String {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join(format!("../../firmware/keys/ota-dev-DO-NOT-USE.{ext}"))
                .display()
                .to_string()
        }

        /// make_fixtures.py's `image()`.
        fn image() -> Vec<u8> {
            let mut b = vec![0u8; 0x10000];
            b[0] = 0xE9;
            b[1] = 1;
            b[12] = 9;
            b[32..36].copy_from_slice(&0xABCD_5432u32.to_le_bytes());
            b[48..53].copy_from_slice(b"1.2.3");
            for (i, x) in b.iter_mut().enumerate().skip(80) {
                *x = (i % 251) as u8;
            }
            b
        }

        struct Tmp(PathBuf);
        impl Tmp {
            fn new(tag: &str) -> Tmp {
                let mut r = [0u8; 8];
                getrandom::fill(&mut r).unwrap();
                let d = std::env::temp_dir().join(format!("asterism-ota-tool-{tag}-{}", hex(&r)));
                fs::create_dir(&d).unwrap();
                Tmp(d)
            }
            fn file(&self, name: &str, data: &[u8]) -> String {
                let p = self.0.join(name);
                fs::write(&p, data).unwrap();
                p.display().to_string()
            }
            fn path(&self, name: &str) -> String {
                self.0.join(name).display().to_string()
            }
        }
        impl Drop for Tmp {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }

        fn args(v: &[&str]) -> Args {
            Args::parse(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>()).unwrap()
        }

        fn sign(t: &Tmp, board: &str, image: &str, digest: Option<&str>) -> Res<()> {
            let (m, p) = (t.path("out.manifest"), t.path("out-ota.bin"));
            let key = dev_key("pem");
            let mut v = vec![
                "--key",
                &key,
                "--board",
                board,
                "--version",
                "1.2.3",
                "--image",
                image,
                "--manifest",
                &m,
                "--package",
                &p,
            ];
            if let Some(d) = digest {
                v.extend(["--secure-boot-digest", d]);
            }
            cmd_sign(&args(&v))
        }

        fn verify(t: &Tmp, board: &str, digest: Option<&str>) -> Res<()> {
            let (p, pubkey) = (t.path("out-ota.bin"), dev_key("pub.pem"));
            let mut v = vec![
                "--public",
                &pubkey,
                "--board",
                board,
                "--running",
                "1.0.0",
                "--package",
                &p,
            ];
            if let Some(d) = digest {
                v.extend(["--secure-boot-digest", d]);
            }
            cmd_verify(&args(&v))
        }

        fn signed_image(t: &Tmp) -> String {
            let mut img = image();
            img.extend_from_slice(&read(&data("key-a.sig").display().to_string()).unwrap());
            t.file("signed.bin", &img)
        }

        #[test]
        fn signs_and_verifies_a_doubly_signed_image() {
            let t = Tmp::new("sb-ok");
            let a = data("key-a.digest").display().to_string();
            let img = signed_image(&t);
            sign(&t, "e290-hardened-sb", &img, Some(&a)).unwrap();
            verify(&t, "e290-hardened-sb", Some(&a)).unwrap();
        }

        #[test]
        fn needs_the_digest_for_a_secure_boot_board() {
            let t = Tmp::new("sb-nodigest");
            let img = signed_image(&t);
            let e = sign(&t, "e290-hardened-sb", &img, None).unwrap_err();
            assert!(e.contains("--secure-boot-digest"), "{e}");
        }

        #[test]
        fn refuses_an_image_without_a_secure_boot_signature() {
            let t = Tmp::new("sb-unsigned");
            let a = data("key-a.digest").display().to_string();
            let mut bare = image();
            bare.extend_from_slice(&[0xFF; 4096]);
            let img = t.file("bare.bin", &bare);
            let e = sign(&t, "e290-hardened-sb", &img, Some(&a)).unwrap_err();
            assert!(e.contains("no Secure Boot v2 signature"), "{e}");
            // Signed for a board without Secure Boot, then offered to one
            // with it: the board (ESP-IDF) would refuse it after writing.
            sign(&t, "e290-hardened", &img, None).unwrap();
            let e = verify(&t, "e290-hardened-sb", Some(&a)).unwrap_err();
            assert!(e.starts_with("refused:"), "{e}");
        }

        #[test]
        fn refuses_another_secure_boot_key() {
            let t = Tmp::new("sb-otherkey");
            let b = data("key-b.digest").display().to_string();
            let img = signed_image(&t);
            let e = sign(&t, "e290-hardened-sb", &img, Some(&b)).unwrap_err();
            assert!(e.contains("does not trust"), "{e}");
        }

        #[test]
        fn verify_needs_the_digest_and_checks_it() {
            let t = Tmp::new("sb-verify");
            let a = data("key-a.digest").display().to_string();
            let b = data("key-b.digest").display().to_string();
            let img = signed_image(&t);
            sign(&t, "nanit-hardened-sb", &img, Some(&a)).unwrap();
            assert!(verify(&t, "nanit-hardened-sb", None)
                .unwrap_err()
                .contains("--secure-boot-digest"));
            assert!(verify(&t, "nanit-hardened-sb", Some(&b))
                .unwrap_err()
                .contains("does not trust"));
            verify(&t, "nanit-hardened-sb", Some(&a)).unwrap();
        }

        #[test]
        fn refuses_an_unpadded_image() {
            // Validly signed with the trusted key, but the signed part ends
            // at 60 KiB, not on a 64 KiB boundary: not what `harden build
            // --secure-boot` makes, and its last mapped page would hold
            // bytes the signature does not cover.
            let t = Tmp::new("sb-pad");
            let a = data("key-a.digest").display().to_string();
            let mut img = image()[..0xF000].to_vec();
            img.extend_from_slice(&read(&data("key-a-short.sig").display().to_string()).unwrap());
            assert!(secure_boot::verify(&img, &[read(&a).unwrap().try_into().unwrap()]).is_ok());
            let img = t.file("short.bin", &img);
            let e = sign(&t, "e290-hardened-sb", &img, Some(&a)).unwrap_err();
            assert!(e.contains("64 KiB"), "{e}");
        }

        #[test]
        fn rejects_a_malformed_digest_file() {
            let t = Tmp::new("sb-digestfile");
            let bad = t.file("bad.digest", &[0u8; 31]);
            let img = signed_image(&t);
            let e = sign(&t, "e290-hardened-sb", &img, Some(&bad)).unwrap_err();
            assert!(e.contains("32 bytes"), "{e}");
        }
    }

    #[test]
    fn paths_exist() {
        // The dev key pair the firmware embeds by default.
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../firmware/keys");
        assert!(root.join("ota-dev-DO-NOT-USE.pub.pem").exists());
    }
}
