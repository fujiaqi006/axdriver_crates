//! Measure live heap requests in a single-threaded process, outside printing.
use axdriver_block::{
    BlockDriverOps,
    ramdisk::{RamDisk, SparseRamDisk},
};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    sync::atomic::{AtomicUsize, Ordering::Relaxed},
};

struct Meter;
static LIVE: AtomicUsize = AtomicUsize::new(0);

#[global_allocator]
static ALLOCATOR: Meter = Meter;

// SAFETY: all requests are forwarded unchanged to System. Accounting never allocates.
unsafe impl GlobalAlloc for Meter {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller supplies a valid nonzero layout.
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            LIVE.fetch_add(layout.size(), Relaxed);
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Relaxed);
        // SAFETY: ptr was allocated by System with this layout.
        unsafe { System.dealloc(ptr, layout) };
    }
}

const SIZE: usize = 100 * 1024 * 1024;
const PERCENT: [usize; 5] = [0, 1, 10, 50, 100];

fn measure<D: BlockDriverOps>(make: impl FnOnce(usize) -> D) -> [usize; 5] {
    let baseline = LIVE.load(Relaxed);
    let mut disk = make(SIZE);
    let mut written = 0;
    let results = PERCENT.map(|percent| {
        let end = disk.num_blocks() * percent as u64 / 100;
        for id in written..end {
            disk.write_block(id, &[0xa5; 512]).unwrap();
        }
        written = end;
        std::hint::black_box(&disk);
        LIVE.load(Relaxed) - baseline
    });
    drop(disk);
    assert_eq!(LIVE.load(Relaxed), baseline);
    results
}

fn main() {
    let dense = measure(RamDisk::new);
    let sparse = measure(SparseRamDisk::new);
    println!("percent,dense_bytes,sparse_bytes,index_bytes");
    for (i, percent) in PERCENT.iter().enumerate() {
        let index = sparse[i] - SIZE * percent / 100;
        println!("{percent},{},{},{index}", dense[i], sparse[i]);
    }
}
