//! 单线程统计尚未释放的堆分配字节数。采样结束后再打印，避免输出缓冲区影响结果。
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

// SAFETY: 分配和释放都原样转交给 System，原子计数不会递归分配内存。
unsafe impl GlobalAlloc for Meter {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: 调用方保证布局有效且大小非零。
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            LIVE.fetch_add(layout.size(), Relaxed);
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Relaxed);
        // SAFETY: ptr 由 System 按相同布局分配。
        unsafe { System.dealloc(ptr, layout) };
    }
}

const SIZE: usize = 100 * 1024 * 1024;
const PERCENT: [usize; 5] = [0, 1, 10, 50, 100];

fn measure<D: BlockDriverOps>(make: impl FnOnce(usize) -> D) -> [usize; 5] {
    // 建盘前取基线，使统计包含建盘开销，同时扣除进程已有的分配。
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
        // 扣除已写块的数据大小，剩余部分为两级索引的分配量。
        let index = sparse[i] - SIZE * percent / 100;
        println!("{percent},{},{},{index}", dense[i], sparse[i]);
    }
    // 每隔 100 块写一个块，让每次写入都落在不同的二级表中。
    let baseline = LIVE.load(Relaxed);
    let mut disk = SparseRamDisk::new(SIZE);
    for id in (0..disk.num_blocks()).step_by(100) {
        disk.write_block(id, &[0xa5; 512]).unwrap();
    }
    std::hint::black_box(&disk);
    let spread = LIVE.load(Relaxed) - baseline;
    drop(disk);
    assert_eq!(LIVE.load(Relaxed), baseline);
    eprintln!("spread_1pct_bytes={spread}");
}
