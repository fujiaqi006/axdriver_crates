use super::{
    BLOCK_SIZE, BaseDriverOps, BlockDriverOps, DevError, DevResult, DeviceType,
    alloc::{boxed::Box, vec::Vec},
};

const GROUP: usize = 64;
type Block = Box<[u8; BLOCK_SIZE]>;
type BlockTable = Box<[Option<Block>; GROUP]>;

/// 稀疏内存盘只为写过的块分配空间。未写入的块读作全零，写零也会占用空间。
pub struct SparseRamDisk {
    capacity_blocks: u64,
    tables: Vec<Option<BlockTable>>,
    allocated: usize,
}

impl SparseRamDisk {
    /// 将字节容量向上取整到整块，建盘时只记录逻辑块数。
    pub fn new(size_hint: usize) -> Self {
        Self {
            capacity_blocks: size_hint.div_ceil(BLOCK_SIZE) as u64,
            tables: Vec::new(),
            allocated: 0,
        }
    }

    /// 返回已分配数据缓冲区的块数，重复写入同一块只计一次。
    pub fn allocated_blocks(&self) -> usize {
        self.allocated
    }

    // 先校验整个请求，避免跨界时只读写了一部分。用剩余块数比较，避免起点加长度溢出。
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
            let id = id as usize;
            let block = self
                .tables
                .get(id / GROUP)
                .and_then(Option::as_ref)
                .and_then(|table| table[id % GROUP].as_ref());
            match block {
                Some(block) => chunk.copy_from_slice(block.as_ref()),
                None => chunk.fill(0),
            }
        }
        Ok(())
    }

    fn write_block(&mut self, block_id: u64, buf: &[u8]) -> DevResult {
        self.check_range(block_id, buf.len())?;
        // 首次非空写入时创建一级目录，二级表和数据块按需分配。
        if self.tables.is_empty() && !buf.is_empty() {
            let groups = (self.capacity_blocks as usize).div_ceil(GROUP);
            self.tables
                .try_reserve_exact(groups)
                .map_err(|_| DevError::NoMemory)?;
            self.tables.resize_with(groups, || None);
        }
        for (id, chunk) in (block_id..).zip(buf.chunks_exact(BLOCK_SIZE)) {
            let id = id as usize;
            let table =
                self.tables[id / GROUP].get_or_insert_with(|| Box::new([const { None }; GROUP]));
            let block = table[id % GROUP].get_or_insert_with(|| {
                self.allocated += 1;
                Box::new([0; BLOCK_SIZE])
            });
            block.copy_from_slice(chunk);
        }
        Ok(())
    }

    fn flush(&mut self) -> DevResult {
        Ok(())
    }
}
