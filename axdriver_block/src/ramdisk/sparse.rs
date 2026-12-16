use super::{
    BLOCK_SIZE, BaseDriverOps, BlockDriverOps, DevError, DevResult, DeviceType,
    alloc::{boxed::Box, collections::BTreeMap},
};

/// A RAM disk that allocates a block on its first write.
/// Unwritten blocks read as zero. Writing zeros retains the allocation.
pub struct SparseRamDisk {
    capacity_blocks: u64,
    blocks: BTreeMap<u64, Box<[u8; BLOCK_SIZE]>>,
}

impl SparseRamDisk {
    /// Rounds the requested capacity in bytes up to a whole block.
    pub fn new(size_hint: usize) -> Self {
        Self {
            capacity_blocks: size_hint.div_ceil(BLOCK_SIZE) as u64,
            blocks: BTreeMap::new(),
        }
    }

    /// Returns the number of blocks with allocated data buffers.
    pub fn allocated_blocks(&self) -> usize {
        self.blocks.len()
    }

    // Validate the entire transfer before modifying the disk or the caller's buffer.
    fn check_range(&self, start: u64, len: usize) -> DevResult {
        if !len.is_multiple_of(BLOCK_SIZE)
            || start > self.capacity_blocks
            || (len / BLOCK_SIZE) as u64 > self.capacity_blocks - start
        {
            return Err(DevError::InvalidParam);
        }
        Ok(())
    }
}

impl BaseDriverOps for SparseRamDisk {
    fn device_name(&self) -> &str {
        "sparse-ramdisk"
    }

    fn device_type(&self) -> DeviceType {
        DeviceType::Block
    }
}

impl BlockDriverOps for SparseRamDisk {
    fn num_blocks(&self) -> u64 {
        self.capacity_blocks
    }

    fn block_size(&self) -> usize {
        BLOCK_SIZE
    }

    fn read_block(&mut self, block_id: u64, buf: &mut [u8]) -> DevResult {
        self.check_range(block_id, buf.len())?;
        for (id, chunk) in (block_id..).zip(buf.chunks_exact_mut(BLOCK_SIZE)) {
            match self.blocks.get(&id) {
                Some(block) => chunk.copy_from_slice(block.as_ref()),
                None => chunk.fill(0),
            }
        }
        Ok(())
    }

    fn write_block(&mut self, block_id: u64, buf: &[u8]) -> DevResult {
        self.check_range(block_id, buf.len())?;
        for (id, chunk) in (block_id..).zip(buf.chunks_exact(BLOCK_SIZE)) {
            let block = self
                .blocks
                .entry(id)
                .or_insert_with(|| Box::new([0; BLOCK_SIZE]));
            block.copy_from_slice(chunk);
        }
        Ok(())
    }

    fn flush(&mut self) -> DevResult {
        Ok(())
    }
}
