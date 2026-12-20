//! 运行时使用 release 模式。每次请求一个块，计时前生成访问序列。
use axdriver_block::{
    BlockDriverOps,
    ramdisk::{RamDisk, SparseRamDisk},
};
use std::{
    hint::black_box,
    sync::{Barrier, Mutex},
    thread,
    time::{Duration, Instant},
};

const SIZE: usize = 100 * 1024 * 1024;
const BLOCK: usize = 512;
const COUNT: usize = SIZE / BLOCK;
const ROUNDS: usize = 7;

fn shuffled_blocks() -> Vec<u64> {
    let mut order: Vec<_> = (0..COUNT as u64).collect();
    let mut state = 42u64;
    for i in (1..COUNT).rev() {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        order.swap(i, (state % (i as u64 + 1)) as usize);
    }
    order
}

fn transfer(disk: &mut dyn BlockDriverOps, ids: &[u64], write: bool) -> Duration {
    let mut buf = [0xa5; BLOCK];
    let start = Instant::now();
    for &id in ids {
        if write {
            disk.write_block(id, black_box(&buf)).unwrap();
        } else {
            disk.read_block(id, &mut buf).unwrap();
            black_box(&buf);
        }
    }
    start.elapsed()
}

// 每次请求单独加锁。所有工作线程就绪后开始计时，排除线程创建和回收。
fn shared(disk: &mut dyn BlockDriverOps, ids: &[u64], workers: usize) -> Duration {
    let disk = Mutex::new(disk);
    let ready = Barrier::new(workers + 1);
    let start = Barrier::new(workers + 1);
    let done = Barrier::new(workers + 1);
    thread::scope(|scope| {
        for chunk in ids.chunks_exact(COUNT / workers) {
            let (disk, ready, start, done) = (&disk, &ready, &start, &done);
            scope.spawn(move || {
                let mut buf = [0x5a; BLOCK];
                ready.wait();
                start.wait();
                for (i, &id) in chunk.iter().enumerate() {
                    if i % 2 == 0 {
                        disk.lock().unwrap().read_block(id, &mut buf).unwrap();
                        black_box(&buf);
                    } else {
                        disk.lock()
                            .unwrap()
                            .write_block(id, &[0x5a; BLOCK])
                            .unwrap();
                    }
                }
                done.wait();
            });
        }
        ready.wait();
        let now = Instant::now();
        start.wait();
        done.wait();
        now.elapsed()
    })
}

fn run<D: BlockDriverOps>(
    make: fn(usize) -> D,
    seq: &[u64],
    random: &[u64],
    batch: usize,
) -> Vec<(&'static str, Duration)> {
    let mut times = Vec::new();
    // 稀疏盘构造极快，批量计时以降低时钟分辨率的影响。
    let mut disks = Vec::with_capacity(batch);
    let now = Instant::now();
    for _ in 0..batch {
        disks.push(black_box(make(black_box(SIZE))));
    }
    times.push(("init", now.elapsed() / batch as u32));
    drop(disks);

    let mut disk = make(SIZE);
    transfer(&mut disk, &random[..COUNT / 100], true);
    times.push(("random_read_1pct", transfer(&mut disk, random, false)));
    // 再扫一遍，区分首次触页和重复访问的开销。
    times.push(("repeat_read_1pct", transfer(&mut disk, random, false)));
    drop(disk);

    let mut disk = make(SIZE);
    times.push(("first_random", transfer(&mut disk, random, true)));
    drop(disk);

    let mut disk = make(SIZE);
    times.push(("first_seq", transfer(&mut disk, seq, true)));
    times.push(("read_seq", transfer(&mut disk, seq, false)));
    times.push(("read_random", transfer(&mut disk, random, false)));
    times.push(("overwrite_seq", transfer(&mut disk, seq, true)));
    times.push(("overwrite_random", transfer(&mut disk, random, true)));
    for (label, workers) in [("mixed_1", 1), ("mixed_2", 2), ("mixed_4", 4)] {
        times.push((label, shared(&mut disk, random, workers)));
    }
    times
}

fn main() {
    let seq: Vec<_> = (0..COUNT as u64).collect();
    let random = shuffled_blocks();
    println!("round,device,case,ns_per_op,mib_per_s");
    for round in 0..=ROUNDS {
        for index in 0..2 {
            let (device, times) = if (round + index) % 2 == 0 {
                ("dense", run(RamDisk::new, &seq, &random, 1))
            } else {
                ("sparse", run(SparseRamDisk::new, &seq, &random, 4096))
            };
            if round == 0 {
                continue;
            }
            for (case, elapsed) in times {
                if case == "init" {
                    println!("{round},{device},{case},{},", elapsed.as_nanos());
                } else {
                    let seconds = elapsed.as_secs_f64();
                    let ns = seconds * 1e9 / COUNT as f64;
                    let rate = 100.0 / seconds;
                    println!("{round},{device},{case},{ns:.3},{rate:.3}");
                }
            }
        }
    }
}
