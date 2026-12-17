mod signals;

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use phenidate_analysis::{Analyzer, Config};

struct Counting;

static ARMED: AtomicBool = AtomicBool::new(false);
static ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if ARMED.load(Ordering::Relaxed) {
            ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        }
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

#[test]
fn push_does_not_allocate_in_steady_state() {
    let (signal, _) = signals::drum_track(128.0, 20.0, 9, 0.0);
    let mut analyzer = Analyzer::new(Config::new(signals::SR));
    let (warmup, rest) = signal.split_at(signals::SR as usize * 2);
    let mut bpm = 0.0;
    analyzer.push(warmup, |_| {});
    ARMED.store(true, Ordering::Relaxed);
    for chunk in rest.chunks(512) {
        analyzer.push(chunk, |f| bpm = f.tempo.bpm);
    }
    ARMED.store(false, Ordering::Relaxed);
    assert_eq!(ALLOCATIONS.load(Ordering::Relaxed), 0);
    assert!(bpm > 0.0, "tempo estimation must have run while armed");
}
