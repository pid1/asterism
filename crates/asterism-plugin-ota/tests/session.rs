//! The update session end to end: packages built and signed here, fed in
//! chunks into a memory "slot", with every refusal the board relies on.

use asterism_plugin_ota::image::CHIP_ID_ESP32S3;
use asterism_plugin_ota::manifest::{self, public_key_for, Manifest, ManifestError};
use asterism_plugin_ota::session::MIN_IMAGE;
use asterism_plugin_ota::{
    preflight, Error, Gate, Options, Policy, Refusal, Session, Signed, Sink, SinkError, Source,
    Version,
};
use proptest::prelude::*;
use sha2::{Digest, Sha256};

const OWN_SEED: [u8; 32] = [0x11; 32];
const OTHER_SEED: [u8; 32] = [0x22; 32];
const BOARD: &str = "esp32s3-generic";
const SLOT: u32 = 64 * 1024;

const ADMIN: Gate = Gate {
    admin_logged_in: true,
    admin_password_is_default: false,
};

/// The "slot": what was written, and an optional failure.
#[derive(Default)]
struct Slot {
    data: Vec<u8>,
    fail_after: Option<usize>,
}

impl Sink for Slot {
    fn write(&mut self, data: &[u8]) -> Result<(), SinkError> {
        if let Some(n) = self.fail_after {
            if self.data.len() + data.len() > n {
                return Err(SinkError(0x105));
            }
        }
        self.data.extend_from_slice(data);
        Ok(())
    }
}

/// A plausible app image: an ESP32-S3 header and filler.
fn app_image(len: usize, chip: u16) -> Vec<u8> {
    let mut img: Vec<u8> = (0..len).map(|i| (i * 31 % 251) as u8).collect();
    img[0] = 0xE9;
    img[1] = 5;
    img[12..14].copy_from_slice(&chip.to_le_bytes());
    set_image_version(&mut img, "0.0.0");
    img
}

/// Writes an app descriptor (magic word and version) where ESP-IDF puts it.
fn set_image_version(img: &mut [u8], v: &str) {
    if img.len() < 80 {
        return;
    }
    img[32..36].copy_from_slice(&0xABCD_5432u32.to_le_bytes());
    img[48..80].fill(0);
    img[48..48 + v.len()].copy_from_slice(v.as_bytes());
}

fn package_with(
    seed: &[u8; 32],
    board: &str,
    version: &str,
    image: &[u8],
    declared: Option<u32>,
) -> Vec<u8> {
    // The image says it is the version it is signed as (a release build's
    // app descriptor carries the crate version).
    let mut image = image.to_vec();
    set_image_version(&mut image, version);
    let image = &image[..];
    let sha: [u8; 32] = Sha256::digest(image).into();
    let m = Manifest::new(
        board,
        &Version::parse(version).unwrap(),
        declared.unwrap_or(image.len() as u32),
        &sha,
        &public_key_for(seed),
    )
    .unwrap()
    .sign(seed);
    let mut p = m.as_bytes().to_vec();
    p.extend_from_slice(image);
    p
}

fn package(version: &str, image: &[u8]) -> Vec<u8> {
    package_with(&OWN_SEED, BOARD, version, image, None)
}

fn policy(source: Source, options: Options) -> Policy {
    Policy {
        board: BOARD.into(),
        chip_id: CHIP_ID_ESP32S3,
        running: Version::parse("0.2.0").unwrap(),
        public_key: public_key_for(&OWN_SEED),
        slot_size: SLOT,
        source,
        options,
    }
}

/// Feeds `bytes` in `chunk`-sized pieces, then finishes.
fn run(
    p: Policy,
    gate: Gate,
    bytes: &[u8],
    chunk: usize,
    slot: &mut Slot,
) -> Result<asterism_plugin_ota::Verified, Error> {
    let mut s = Session::new(p, gate)?;
    for c in bytes.chunks(chunk.max(1)) {
        s.feed(c, slot)?;
    }
    s.finish()
}

fn upload(
    bytes: &[u8],
    options: Options,
    slot: &mut Slot,
) -> Result<asterism_plugin_ota::Verified, Error> {
    run(policy(Source::Upload, options), ADMIN, bytes, 4096, slot)
}

#[test]
fn good_signature_installs_and_writes_exactly_the_image() {
    let mut img = app_image(20_000, 9);
    set_image_version(&mut img, "0.3.0");
    for chunk in [1, 7, 183, 184, 185, 4096, 1 << 20] {
        let mut slot = Slot::default();
        let v = run(
            policy(Source::Upload, Options::default()),
            ADMIN,
            &package("0.3.0", &img),
            chunk,
            &mut slot,
        )
        .unwrap_or_else(|e| panic!("chunk {chunk}: {e}"));
        assert_eq!(slot.data, img, "chunk {chunk}");
        assert_eq!(v.size, img.len() as u32);
        assert_eq!(v.accepted.signed, Signed::OwnKey);
        assert_eq!(v.accepted.version.unwrap().as_str(), "0.3.0");
        assert!(!v.accepted.downgrade);
        assert_eq!(v.sha256, <[u8; 32]>::from(Sha256::digest(&img)));
    }
}

#[test]
fn same_version_reinstalls_manually() {
    let mut slot = Slot::default();
    assert!(upload(
        &package("0.2.0", &app_image(5000, 9)),
        Options::default(),
        &mut slot
    )
    .is_ok());
}

#[test]
fn bad_signature_is_refused_before_any_write() {
    let mut p = package("0.3.0", &app_image(5000, 9));
    p[manifest::BODY_LEN + 5] ^= 0x40; // corrupt the signature
    let mut slot = Slot::default();
    let e = upload(&p, Options::default(), &mut slot).unwrap_err();
    assert!(
        matches!(e, Error::NotSigned(Signed::NotOwnKey { .. })),
        "{e:?}"
    );
    assert!(slot.data.is_empty());
    // A changed body byte (here the size) breaks it the same way.
    let mut p = package("0.3.0", &app_image(5000, 9));
    p[12] ^= 0x01;
    let e = upload(&p, Options::default(), &mut Slot::default()).unwrap_err();
    assert!(matches!(e, Error::NotSigned(_)), "{e:?}");
}

#[test]
fn wrong_key_is_refused_and_named() {
    let p = package_with(&OTHER_SEED, BOARD, "0.3.0", &app_image(5000, 9), None);
    let mut slot = Slot::default();
    let e = upload(&p, Options::default(), &mut slot).unwrap_err();
    let package_key = manifest::key_id(&public_key_for(&OTHER_SEED));
    let board_key = manifest::key_id(&public_key_for(&OWN_SEED));
    assert_eq!(
        e,
        Error::NotSigned(Signed::NotOwnKey {
            key_id: package_key,
            trusted: board_key,
        })
    );
    // Says plainly which key the package names and which the board trusts.
    let short = asterism_plugin_ota::session::short_key_id;
    assert_eq!(
        e.to_string(),
        format!(
            "the package is signed with key {}; this board accepts only key {} (installing it anyway needs the admin override)",
            short(&package_key),
            short(&board_key)
        )
    );
    assert!(slot.data.is_empty());
    // A package that names this board's key but does not verify.
    let mut p = package("0.3.0", &app_image(5000, 9));
    p[manifest::BODY_LEN + 3] ^= 0x10;
    let e = upload(&p, Options::default(), &mut Slot::default()).unwrap_err();
    assert!(
        e.to_string().contains("names this board's key")
            && e.to_string().contains("damaged or forged"),
        "{e}"
    );
}

#[test]
fn override_installs_other_key_and_unsigned_only_for_an_admin_upload_or_fetch() {
    let other = package_with(&OTHER_SEED, BOARD, "0.3.0", &app_image(5000, 9), None);
    let bare = app_image(5000, 9);
    let over = Options {
        allow_unsigned: true,
        allow_older: false,
        replace_pending: false,
    };
    let v = upload(&other, over, &mut Slot::default()).unwrap();
    assert!(matches!(v.accepted.signed, Signed::NotOwnKey { .. }));
    // A bare image has no version: it also needs the downgrade confirmation.
    assert!(matches!(
        upload(&bare, over, &mut Slot::default()),
        Err(Error::Older { image: None, .. })
    ));
    let both = Options {
        allow_unsigned: true,
        allow_older: true,
        replace_pending: false,
    };
    let mut slot = Slot::default();
    let v = upload(&bare, both, &mut slot).unwrap();
    assert_eq!(v.accepted.signed, Signed::Unsigned);
    assert!(v.accepted.downgrade);
    assert_eq!(slot.data, bare);
    // Without the override a bare image is refused.
    assert_eq!(
        upload(&bare, Options::default(), &mut Slot::default()).unwrap_err(),
        Error::NotSigned(Signed::Unsigned)
    );
    // The override never applies to unattended updates or the USB trigger.
    for src in [Source::Unattended, Source::LocalTrigger] {
        assert_eq!(
            run(
                policy(src, both),
                Gate::default(),
                &other,
                4096,
                &mut Slot::default()
            )
            .unwrap_err(),
            Error::Refused(Refusal::NotAllowedHere),
            "{src:?}"
        );
    }
    // Fetch with the override works like upload.
    assert!(run(
        policy(Source::Fetch, over),
        ADMIN,
        &other,
        512,
        &mut Slot::default()
    )
    .is_ok());
}

#[test]
fn override_still_checks_board_size_and_hash() {
    let over = Options {
        allow_unsigned: true,
        allow_older: true,
        replace_pending: false,
    };
    let p = package_with(&OTHER_SEED, "e290", "0.3.0", &app_image(5000, 9), None);
    assert!(matches!(
        upload(&p, over, &mut Slot::default()),
        Err(Error::WrongBoard { .. })
    ));
    let mut p = package_with(&OTHER_SEED, BOARD, "0.3.0", &app_image(5000, 9), None);
    let n = p.len() - 1;
    p[n] ^= 1;
    assert_eq!(
        upload(&p, over, &mut Slot::default()).unwrap_err(),
        Error::HashMismatch
    );
    assert!(matches!(
        upload(&app_image(SLOT as usize + 1, 9), over, &mut Slot::default()),
        Err(Error::TooLarge { .. })
    ));
    assert!(matches!(
        upload(&app_image(100, 9), over, &mut Slot::default()),
        Err(Error::TooSmall { size: 100 })
    ));
}

#[test]
fn gate_refusals() {
    let p = package("0.3.0", &app_image(5000, 9));
    for src in [Source::Upload, Source::Fetch] {
        let not_logged_in = Gate {
            admin_logged_in: false,
            admin_password_is_default: false,
        };
        let default_pw = Gate {
            admin_logged_in: true,
            admin_password_is_default: true,
        };
        assert_eq!(
            run(
                policy(src, Options::default()),
                not_logged_in,
                &p,
                99,
                &mut Slot::default()
            )
            .unwrap_err(),
            Error::Refused(Refusal::NotLoggedIn)
        );
        // The default password locks signed updates and the override alike.
        for o in [
            Options::default(),
            Options {
                allow_unsigned: true,
                allow_older: true,
                replace_pending: false,
            },
        ] {
            assert_eq!(
                run(policy(src, o), default_pw, &p, 99, &mut Slot::default()).unwrap_err(),
                Error::Refused(Refusal::DefaultPassword)
            );
        }
    }
    assert_eq!(
        asterism_plugin_ota::authorize_settings(Gate {
            admin_logged_in: true,
            admin_password_is_default: true
        }),
        Err(Refusal::DefaultPassword)
    );
    assert_eq!(asterism_plugin_ota::authorize_settings(ADMIN), Ok(()));
}

#[test]
fn wrong_board_is_refused() {
    let p = package_with(&OWN_SEED, "e290", "0.3.0", &app_image(5000, 9), None);
    let e = upload(&p, Options::default(), &mut Slot::default()).unwrap_err();
    assert_eq!(
        e,
        Error::WrongBoard {
            image: "e290".into(),
            board: BOARD.into()
        }
    );
    // A hardened board refuses a normal build and the other way round.
    let p = package_with(
        &OWN_SEED,
        "esp32s3-generic-hardened",
        "0.3.0",
        &app_image(5000, 9),
        None,
    );
    assert!(matches!(
        upload(&p, Options::default(), &mut Slot::default()),
        Err(Error::WrongBoard { .. })
    ));
    // Likewise a Secure Boot build (its images also carry a Secure Boot
    // signature, which tests/secure_boot.rs checks).
    let p = package_with(
        &OWN_SEED,
        &asterism_plugin_ota::board_id(BOARD, asterism_plugin_ota::Hardening::SecureBoot),
        "0.3.0",
        &app_image(5000, 9),
        None,
    );
    assert!(matches!(
        upload(&p, Options::default(), &mut Slot::default()),
        Err(Error::WrongBoard { .. })
    ));
}

#[test]
fn wrong_chip_is_refused_before_any_write() {
    let p = package("0.3.0", &app_image(5000, 5));
    let mut slot = Slot::default();
    let e = upload(&p, Options::default(), &mut slot).unwrap_err();
    assert!(matches!(e, Error::Header(_)), "{e:?}");
    assert!(slot.data.is_empty());
}

#[test]
fn oversize_and_undersize() {
    // Declared larger than the slot: refused from the manifest alone.
    let img = app_image(5000, 9);
    let p = package_with(&OWN_SEED, BOARD, "0.3.0", &img, Some(SLOT + 1));
    let mut slot = Slot::default();
    assert_eq!(
        upload(&p, Options::default(), &mut slot).unwrap_err(),
        Error::TooLarge {
            size: u64::from(SLOT) + 1,
            max: SLOT
        }
    );
    assert!(slot.data.is_empty());
    let p = package_with(&OWN_SEED, BOARD, "0.3.0", &img, Some(MIN_IMAGE - 1));
    assert!(matches!(
        upload(&p, Options::default(), &mut Slot::default()),
        Err(Error::TooSmall { .. })
    ));
    // More bytes than declared.
    let mut p = package("0.3.0", &img);
    p.extend_from_slice(&[0; 10]);
    assert_eq!(
        upload(&p, Options::default(), &mut Slot::default()).unwrap_err(),
        Error::Overrun
    );
}

#[test]
fn truncated_streams() {
    let img = app_image(5000, 9);
    let p = package("0.3.0", &img);
    for cut in [
        0,
        1,
        100,
        manifest::LEN - 1,
        manifest::LEN,
        manifest::LEN + 10,
        p.len() - 1,
    ] {
        let e = upload(&p[..cut], Options::default(), &mut Slot::default()).unwrap_err();
        let ok = match cut {
            0 => e == Error::NotAnUpdate,
            c if c < manifest::LEN => e == Error::Manifest(ManifestError::Short),
            _ => matches!(e, Error::Truncated { expected: 5000, .. }),
        };
        assert!(ok, "cut {cut}: {e:?}");
    }
}

#[test]
fn downgrade_needs_confirmation() {
    let p = package("0.1.9", &app_image(5000, 9));
    let e = upload(&p, Options::default(), &mut Slot::default()).unwrap_err();
    assert!(matches!(e, Error::Older { image: Some(_), .. }), "{e:?}");
    assert!(e.to_string().contains("older"));
    let v = upload(
        &p,
        Options {
            allow_older: true,
            allow_unsigned: false,
            replace_pending: false,
        },
        &mut Slot::default(),
    )
    .unwrap();
    assert!(v.accepted.downgrade);
    // A pre-release of the running version is older too.
    let p = package("0.2.0-rc.1", &app_image(5000, 9));
    assert!(matches!(
        upload(&p, Options::default(), &mut Slot::default()),
        Err(Error::Older { .. })
    ));
}

#[test]
fn unattended_installs_only_newer_signed_releases() {
    let gate = Gate::default(); // no web UI session behind an unattended update
    let new = package("0.3.0", &app_image(5000, 9));
    assert!(run(
        policy(Source::Unattended, Options::default()),
        gate,
        &new,
        4096,
        &mut Slot::default()
    )
    .is_ok());
    for v in ["0.2.0", "0.1.0"] {
        let p = package(v, &app_image(5000, 9));
        assert!(matches!(
            run(
                policy(Source::Unattended, Options::default()),
                gate,
                &p,
                4096,
                &mut Slot::default()
            ),
            Err(Error::NotNewer { .. })
        ));
    }
    let other = package_with(&OTHER_SEED, BOARD, "0.3.0", &app_image(5000, 9), None);
    assert!(matches!(
        run(
            policy(Source::Unattended, Options::default()),
            gate,
            &other,
            4096,
            &mut Slot::default()
        ),
        Err(Error::NotSigned(_))
    ));
    assert_eq!(
        run(
            policy(
                Source::Unattended,
                Options {
                    allow_older: true,
                    allow_unsigned: false,
                    replace_pending: false,
                }
            ),
            gate,
            &new,
            4096,
            &mut Slot::default()
        )
        .unwrap_err(),
        Error::Refused(Refusal::NotAllowedHere)
    );
}

#[test]
fn corrupted_manifests() {
    let p = package("0.3.0", &app_image(5000, 9));
    // Bad magic is refused on the first byte that differs.
    let mut q = p.clone();
    q[3] = b'X';
    let mut s = Session::new(policy(Source::Upload, Options::default()), ADMIN).unwrap();
    assert_eq!(
        s.feed(&q[..4], &mut Slot::default()),
        Err(Error::Manifest(ManifestError::Magic))
    );
    assert_eq!(s.feed(&q[4..], &mut Slot::default()), Err(Error::Done));
    // Reserved bytes, version and board fields.
    for (off, val, want) in [
        (9usize, 1u8, ManifestError::Reserved),
        (48, b'x', ManifestError::Version),
        (80, b'!', ManifestError::Board),
        (60, b'1', ManifestError::Padding),
    ] {
        let mut q = p.clone();
        q[off] = val;
        assert_eq!(
            upload(&q, Options::default(), &mut Slot::default()).unwrap_err(),
            Error::Manifest(want),
            "offset {off}"
        );
    }
    // Neither a manifest nor an image.
    assert_eq!(
        upload(
            b"<html>not found</html>",
            Options::default(),
            &mut Slot::default()
        )
        .unwrap_err(),
        Error::NotAnUpdate
    );
}

#[test]
fn hash_mismatch_is_caught_at_the_end() {
    let img = app_image(5000, 9);
    let mut p = package("0.3.0", &img);
    let n = p.len() - 100;
    p[n] ^= 0xff;
    assert_eq!(
        upload(&p, Options::default(), &mut Slot::default()).unwrap_err(),
        Error::HashMismatch
    );
}

#[test]
fn sink_errors_end_the_session() {
    let p = package("0.3.0", &app_image(20_000, 9));
    let mut slot = Slot {
        data: Vec::new(),
        fail_after: Some(8192),
    };
    assert_eq!(
        upload(&p, Options::default(), &mut slot).unwrap_err(),
        Error::Sink(SinkError(0x105))
    );
}

#[test]
fn progress_is_reported() {
    let img = app_image(5000, 9);
    let p = package("0.3.0", &img);
    let mut s = Session::new(policy(Source::Upload, Options::default()), ADMIN).unwrap();
    let mut slot = Slot::default();
    assert_eq!(s.expected_total(), None);
    s.feed(&p[..300], &mut slot).unwrap();
    assert_eq!(s.received(), 300);
    assert_eq!(s.expected_total(), Some(p.len() as u64));
    assert_eq!(s.accepted().unwrap().image_size, Some(5000));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2000))]

    // Arbitrary bytes, in arbitrary chunks, with every option: never a
    // panic, and never a write unless the session accepted something.
    #[test]
    fn malformed_input_never_panics(
        data in proptest::collection::vec(any::<u8>(), 0..2048),
        chunk in 1usize..300,
        allow_unsigned in any::<bool>(),
        allow_older in any::<bool>(),
    ) {
        let o = Options { allow_unsigned, allow_older, replace_pending: false };
        let mut s = Session::new(policy(Source::Upload, o), ADMIN).unwrap();
        let mut slot = Slot::default();
        for c in data.chunks(chunk) {
            if s.feed(c, &mut slot).is_err() {
                break;
            }
        }
        if s.accepted().is_none() {
            prop_assert!(slot.data.is_empty());
        }
        let _ = s.finish();
    }

    // A valid package with random bytes flipped: refused or, if a flip
    // lands only in ignored places (none exist), identical. Never panics,
    // and never accepted with a changed image.
    #[test]
    fn mutated_packages_are_refused(
        flips in proptest::collection::vec((0usize..(manifest::LEN + 3000), any::<u8>()), 1..4),
    ) {
        let img = app_image(3000, 9);
        let mut p = package("0.3.0", &img);
        let orig = p.clone();
        for (i, x) in flips {
            p[i] ^= x | 1;
        }
        prop_assume!(p != orig);
        let mut slot = Slot::default();
        let r = upload(&p, Options::default(), &mut slot);
        prop_assert!(r.is_err(), "mutated package accepted");
    }

    // Manifest::parse on any 184 bytes never panics.
    #[test]
    fn manifest_parse_never_panics(raw in proptest::collection::vec(any::<u8>(), 0..300)) {
        if let Ok(m) = Manifest::parse(&raw) {
            let _ = m.verify(&public_key_for(&OWN_SEED));
            let _ = m.board();
            let _ = m.version().as_str();
        }
    }

    #[test]
    fn version_parse_never_panics(s in "\\PC{0,40}") {
        if let Ok(v) = Version::parse(&s) {
            prop_assert_eq!(Version::parse(v.as_str()).unwrap(), v);
        }
    }

    #[test]
    fn redirect_checks_never_panic(s in "\\PC{0,120}", n in 0usize..10) {
        let _ = asterism_plugin_ota::fetch::check_redirect(&s, n, asterism_plugin_ota::fetch::RedirectPolicy::GitHub);
        let _ = asterism_plugin_ota::pem::parse_public_key(&s);
        let _ = asterism_plugin_ota::pem::base64_decode(&s);
    }
}

#[test]
fn a_pending_update_is_replaced_only_on_an_admins_confirmation() {
    use asterism_plugin_ota::check_pending;
    let replace = Options {
        replace_pending: true,
        ..Options::default()
    };
    // Nothing pending: always fine.
    for src in [
        Source::Upload,
        Source::Fetch,
        Source::Unattended,
        Source::LocalTrigger,
    ] {
        assert_eq!(check_pending(src, false, Options::default()), Ok(()));
    }
    // Pending: refused, with a message that says what to do...
    let e = check_pending(Source::Upload, true, Options::default()).unwrap_err();
    assert_eq!(e, Refusal::PendingInstall);
    assert!(e.to_string().contains("waiting for a restart"), "{e}");
    // ...unless an admin's upload or fetch confirms the replacement.
    assert_eq!(check_pending(Source::Upload, true, replace), Ok(()));
    assert_eq!(check_pending(Source::Fetch, true, replace), Ok(()));
    // Unattended updates and the USB trigger never replace one, and may
    // not even ask to.
    for src in [Source::Unattended, Source::LocalTrigger] {
        assert_eq!(
            check_pending(src, true, Options::default()),
            Err(Refusal::PendingInstall)
        );
        assert_eq!(
            asterism_plugin_ota::authorize(src, Gate::default(), replace),
            Err(Refusal::NotAllowedHere)
        );
    }
}

#[test]
fn the_image_must_be_the_version_its_manifest_signs() {
    // One image (it says 0.1.0) signed as 0.3.1: refused before any write,
    // so the version checked against the running one is the version that
    // will run.
    let mut img = app_image(5000, 9);
    set_image_version(&mut img, "0.1.0");
    let sha: [u8; 32] = Sha256::digest(&img).into();
    let m = Manifest::new(
        BOARD,
        &Version::parse("0.3.1").unwrap(),
        img.len() as u32,
        &sha,
        &public_key_for(&OWN_SEED),
    )
    .unwrap()
    .sign(&OWN_SEED);
    let mut p = m.as_bytes().to_vec();
    p.extend_from_slice(&img);
    let mut slot = Slot::default();
    let e = upload(&p, Options::default(), &mut slot).unwrap_err();
    assert_eq!(
        e,
        Error::VersionMismatch {
            manifest: Version::parse("0.3.1").unwrap(),
            image: "0.1.0".into()
        }
    );
    assert!(e.to_string().contains("signed as version 0.3.1"), "{e}");
    assert!(
        e.to_string().contains("image inside it is version 0.1.0"),
        "{e}"
    );
    assert!(slot.data.is_empty());
    // An image with no app descriptor has no version of its own: refused.
    let mut img = app_image(5000, 9);
    img[32..36].fill(0);
    let sha: [u8; 32] = Sha256::digest(&img).into();
    let m = Manifest::new(
        BOARD,
        &Version::parse("0.3.1").unwrap(),
        5000,
        &sha,
        &public_key_for(&OWN_SEED),
    )
    .unwrap()
    .sign(&OWN_SEED);
    let mut p = m.as_bytes().to_vec();
    p.extend_from_slice(&img);
    assert!(matches!(
        upload(&p, Options::default(), &mut Slot::default()),
        Err(Error::Header(
            asterism_plugin_ota::image::HeaderError::NoAppDescriptor
        ))
    ));
    // A bare image (override) reports the version its descriptor holds.
    let mut bare = app_image(5000, 9);
    set_image_version(&mut bare, "0.1.7");
    let both = Options {
        allow_unsigned: true,
        allow_older: true,
        replace_pending: false,
    };
    let v = upload(&bare, both, &mut Slot::default()).unwrap();
    assert_eq!(v.accepted.version.unwrap().as_str(), "0.1.7");
}

/// The preflight gives the upload's own decision from the first bytes.
#[test]
fn preflight_decides_as_the_upload_does() {
    use asterism_plugin_ota::session::{direct_verify, PREFLIGHT_LEN};
    let img = app_image(5000, 9);
    let mut versioned = img.clone();
    set_image_version(&mut versioned, "0.1.0");
    let mismatch = {
        let sha: [u8; 32] = Sha256::digest(&versioned).into();
        let m = Manifest::new(
            BOARD,
            &Version::parse("0.3.1").unwrap(),
            versioned.len() as u32,
            &sha,
            &public_key_for(&OWN_SEED),
        )
        .unwrap()
        .sign(&OWN_SEED);
        let mut p = m.as_bytes().to_vec();
        p.extend_from_slice(&versioned);
        p
    };
    let over = Options {
        allow_unsigned: true,
        allow_older: false,
        replace_pending: false,
    };
    let both = Options {
        allow_unsigned: true,
        allow_older: true,
        replace_pending: false,
    };
    let older = Options {
        allow_older: true,
        ..Options::default()
    };
    let default_pw = Gate {
        admin_logged_in: true,
        admin_password_is_default: true,
    };
    let cases: Vec<(&str, Vec<u8>, Options, Gate)> = vec![
        ("good", package("0.3.0", &img), Options::default(), ADMIN),
        (
            "same version",
            package("0.2.0", &img),
            Options::default(),
            ADMIN,
        ),
        (
            "other key",
            package_with(&OTHER_SEED, BOARD, "0.3.0", &img, None),
            Options::default(),
            ADMIN,
        ),
        (
            "other key, override",
            package_with(&OTHER_SEED, BOARD, "0.3.0", &img, None),
            over,
            ADMIN,
        ),
        (
            "other board",
            package_with(&OWN_SEED, "e290", "0.3.0", &img, None),
            Options::default(),
            ADMIN,
        ),
        ("older", package("0.1.0", &img), Options::default(), ADMIN),
        ("older, confirmed", package("0.1.0", &img), older, ADMIN),
        ("bare", img.clone(), Options::default(), ADMIN),
        ("bare, override", img.clone(), over, ADMIN),
        ("bare, override and older", img.clone(), both, ADMIN),
        ("version mismatch", mismatch, Options::default(), ADMIN),
        (
            "wrong chip",
            package("0.3.0", &app_image(5000, 5)),
            Options::default(),
            ADMIN,
        ),
        ("not an update", vec![0u8; 5000], Options::default(), ADMIN),
        (
            "default password",
            package("0.3.0", &img),
            Options::default(),
            default_pw,
        ),
        (
            "declared too large",
            package_with(&OWN_SEED, BOARD, "0.3.0", &img, Some(SLOT + 1)),
            Options::default(),
            ADMIN,
        ),
        (
            "bare too large",
            app_image(SLOT as usize + 10, 9),
            both,
            ADMIN,
        ),
    ];
    for (what, file, options, gate) in cases {
        let up = run(
            policy(Source::Upload, options),
            gate,
            &file,
            4096,
            &mut Slot::default(),
        );
        let pre = preflight(
            policy(Source::Upload, options),
            gate,
            &file[..file.len().min(PREFLIGHT_LEN)],
            file.len() as u64,
            direct_verify,
        );
        match (&up, &pre) {
            (Ok(v), Ok(a)) => assert_eq!(&v.accepted, a, "{what}"),
            (Err(e1), Err(e2)) => assert_eq!(e1, e2, "{what}"),
            _ => panic!("{what}: upload {up:?}, preflight {pre:?}"),
        }
    }
    // What needs the whole image is left to the upload: a damaged image
    // passes the preflight and fails at the end of the upload.
    let mut damaged = package("0.3.0", &img);
    let n = damaged.len() - 10;
    damaged[n] ^= 0xff;
    assert!(preflight(
        policy(Source::Upload, Options::default()),
        ADMIN,
        &damaged[..PREFLIGHT_LEN],
        damaged.len() as u64,
        direct_verify
    )
    .is_ok());
    assert_eq!(
        upload(&damaged, Options::default(), &mut Slot::default()).unwrap_err(),
        Error::HashMismatch
    );
    // A size that does not match the manifest is refused up front.
    let p = package("0.3.0", &img);
    assert!(matches!(
        preflight(
            policy(Source::Upload, Options::default()),
            ADMIN,
            &p[..PREFLIGHT_LEN],
            p.len() as u64 - 1,
            direct_verify
        ),
        Err(Error::Truncated { .. })
    ));
    assert_eq!(
        preflight(
            policy(Source::Upload, Options::default()),
            ADMIN,
            &p[..PREFLIGHT_LEN],
            p.len() as u64 + 1,
            direct_verify
        ),
        Err(Error::Overrun)
    );
    // Too few bytes to decide: refused, never waved through.
    assert!(preflight(
        policy(Source::Upload, Options::default()),
        ADMIN,
        &p[..100],
        p.len() as u64,
        direct_verify
    )
    .is_err());
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1000))]

    #[test]
    fn preflight_never_panics(
        data in proptest::collection::vec(any::<u8>(), 0..400),
        total in 0u64..10_000_000,
        allow_unsigned in any::<bool>(),
        allow_older in any::<bool>(),
    ) {
        let o = Options { allow_unsigned, allow_older, replace_pending: false };
        let _ = preflight(
            policy(Source::Upload, o),
            ADMIN,
            &data,
            total,
            asterism_plugin_ota::session::direct_verify,
        );
    }
}
