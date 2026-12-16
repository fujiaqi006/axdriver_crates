#![cfg(feature = "ramdisk")]

use axdriver_block::{BlockDriverOps, DevError, ramdisk::RamDisk};

const BLOCK: usize = 512;

#[test]
fn rounds_capacity_up_and_reads_unwritten_blocks_as_zero() {
    let mut disk = RamDisk::new(BLOCK + 1);
    assert_eq!(disk.block_size(), BLOCK);
    assert_eq!(disk.num_blocks(), 2);
    let mut data = [0xff; BLOCK * 2];
    disk.read_block(0, &mut data).unwrap();
    assert_eq!(data, [0; BLOCK * 2]);
}

#[test]
fn overwrite_preserves_neighboring_blocks() {
    let mut disk = RamDisk::new(3 * BLOCK);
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
    let mut disk = RamDisk::new(2 * BLOCK);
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
