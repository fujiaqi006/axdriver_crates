#![cfg(feature = "ramdisk")]

use axdriver_block::{
    BlockDriverOps, DevError,
    ramdisk::{RamDisk, SparseRamDisk},
};

const BLOCK: usize = 512;

#[test]
fn rounds_capacity_up_and_reads_unwritten_blocks_as_zero() {
    check_empty(RamDisk::new(BLOCK + 1));
    check_empty(SparseRamDisk::new(BLOCK + 1));
}

fn check_empty(mut disk: impl BlockDriverOps) {
    assert_eq!(disk.block_size(), BLOCK);
    assert_eq!(disk.num_blocks(), 2);
    // 预填非零值，避免读取函数未写入缓冲区时误判为读零成功。
    let mut data = [0xff; BLOCK * 2];
    disk.read_block(0, &mut data).unwrap();
    assert_eq!(data, [0; BLOCK * 2]);
}

#[test]
fn overwrite_preserves_neighboring_blocks() {
    check_overwrite(RamDisk::new(3 * BLOCK));
    check_overwrite(SparseRamDisk::new(3 * BLOCK));
}

fn check_overwrite(mut disk: impl BlockDriverOps) {
    disk.write_block(1, &[1; 2 * BLOCK]).unwrap();
    disk.write_block(2, &[2; BLOCK]).unwrap();
    disk.flush().unwrap();
    let mut data = [0xff; 3 * BLOCK];
    disk.read_block(0, &mut data).unwrap();
    assert_eq!(data[..BLOCK], [0; BLOCK]);
    assert_eq!(data[BLOCK..2 * BLOCK], [1; BLOCK]);
    assert_eq!(data[2 * BLOCK..], [2; BLOCK]);
}

#[test]
fn rejects_invalid_requests_before_modifying_data() {
    check_invalid(RamDisk::new(2 * BLOCK));
    check_invalid(SparseRamDisk::new(2 * BLOCK));
}

fn check_invalid(mut disk: impl BlockDriverOps) {
    disk.write_block(1, &[7; BLOCK]).unwrap();
    for (start, len) in [
        (0, BLOCK - 1),
        (1, 2 * BLOCK),
        (2, BLOCK),
        (u64::MAX, BLOCK),
    ] {
        let mut buf = vec![9; len];
        assert!(matches!(
            disk.write_block(start, &buf),
            Err(DevError::InvalidParam)
        ));
        assert!(matches!(
            disk.read_block(start, &mut buf),
            Err(DevError::InvalidParam)
        ));
        assert_eq!(buf, vec![9; len]);
    }
    let mut data = [0; BLOCK];
    disk.read_block(1, &mut data).unwrap();
    assert_eq!(data, [7; BLOCK]);
}

#[test]
fn only_first_writes_allocate_blocks() {
    let mut disk = SparseRamDisk::new(100 * BLOCK);
    let mut buf = [0xff; 3 * BLOCK];
    disk.read_block(97, &mut buf).unwrap();
    assert_eq!(disk.allocated_blocks(), 0);
    disk.write_block(98, &[5; BLOCK]).unwrap();
    disk.write_block(98, &[6; BLOCK]).unwrap();
    assert_eq!(disk.allocated_blocks(), 1);
    // 连读第 97～99 块，仅中间的第 98 块有数据。
    buf.fill(0xff);
    disk.read_block(97, &mut buf).unwrap();
    assert_eq!(buf[..BLOCK], [0; BLOCK]);
    assert_eq!(buf[BLOCK..2 * BLOCK], [6; BLOCK]);
    assert_eq!(buf[2 * BLOCK..], [0; BLOCK]);
    assert!(disk.write_block(99, &buf).is_err());
    assert_eq!(disk.allocated_blocks(), 1);
    disk.write_block(97, &[0; 3 * BLOCK]).unwrap();
    assert_eq!(disk.allocated_blocks(), 3);
}

#[test]
fn crosses_table_boundary_and_handles_partial_last_table() {
    let mut disk = SparseRamDisk::new(129 * BLOCK);
    disk.write_block(128, &[3; BLOCK]).unwrap();
    let mut buf = [0xff; 2 * BLOCK];
    disk.read_block(63, &mut buf).unwrap();
    assert_eq!(buf, [0; 2 * BLOCK]);
    buf[..BLOCK].fill(1);
    buf[BLOCK..].fill(2);
    disk.write_block(63, &buf).unwrap();
    let mut result = [0; 2 * BLOCK];
    disk.read_block(63, &mut result).unwrap();
    assert_eq!(result, buf);
    disk.read_block(128, &mut result[..BLOCK]).unwrap();
    assert_eq!(result[..BLOCK], [3; BLOCK]);
    assert_eq!(disk.allocated_blocks(), 3);
}

#[test]
fn zero_capacity_accepts_only_empty_requests_at_zero() {
    fn check(mut disk: impl BlockDriverOps) {
        disk.read_block(0, &mut []).unwrap();
        disk.write_block(0, &[]).unwrap();
        assert!(disk.read_block(1, &mut []).is_err());
        assert!(disk.write_block(0, &[1; BLOCK]).is_err());
    }
    check(RamDisk::new(0));
    check(SparseRamDisk::new(0));
}
