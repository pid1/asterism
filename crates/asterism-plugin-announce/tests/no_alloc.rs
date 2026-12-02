//! Steady state allocates nothing: once an announcement has started, every
//! 20 ms frame (speech, tones or CW) is rendered without touching the heap.
//! (Starting one may allocate, once.) Counted with a global allocator.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

use asterism_core::announce::{Announcement, Voice};
use asterism_core::jitter::FRAME_SAMPLES;
use asterism_core::LegRole;
use asterism_plugin_announce::{bank, AnnounceVoice, PhraseBank};

struct Counting;

static ALLOCS: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCS.fetch_add(1, Ordering::SeqCst);
        // SAFETY: forwards to the system allocator with the same layout.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: `ptr` came from `alloc` above with this layout.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

fn play(v: &mut dyn Voice, what: &Announcement) -> (usize, usize) {
    v.start(what);
    let before = ALLOCS.load(Ordering::SeqCst);
    let mut f = [0u8; FRAME_SAMPLES];
    let mut n = 0;
    while v.next_frame(&mut f) {
        n += 1;
    }
    (n, ALLOCS.load(Ordering::SeqCst) - before)
}

#[test]
fn frames_do_not_allocate() {
    let status = Announcement::Status {
        node: "123456".into(),
        links: vec![
            (LegRole::Transceive, "1998".into()),
            (LegRole::MonitorOnly, "1999".into()),
        ],
    };
    let connected = Announcement::Connected {
        node: "123456".into(),
    };
    let mut cw = AnnounceVoice::tones_and_cw();
    let mut speech = AnnounceVoice::new(Some(PhraseBank::parse(bank::synthetic_bank()).unwrap()));
    for v in [&mut cw as &mut dyn Voice, &mut speech] {
        for what in [&status, &connected] {
            let (frames, allocs) = play(v, what);
            assert!(frames > 50, "{frames} frames");
            assert_eq!(allocs, 0, "{allocs} allocations while playing");
        }
    }
}
