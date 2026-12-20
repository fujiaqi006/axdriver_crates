 # ArceOS 内存块设备的按需分配实现与内存开销分析

   ## 实验概述

   本实验围绕 ArceOS 块设备驱动组件 `axdriver_block`（`axdriver_crates` v0.2.0）展开，分析其内置内存盘 `RamDisk` 的存储结构与读写接口，在此基础上设计并实现采用二级索引按需分配空间的稀疏内存盘 `SparseRamDisk`（未写入块读取返回全零）。实验在 Windows x86_64 宿主机（AMD Ryzen 7 7435H、`x86_64-pc-windows-msvc`、Rust 1.89.0、2024 edition）上通过 Rust 组件级集成测试、单线程堆内存统计与多场景读写基准完成验证。

---

   ## 一、原版工作原理与改进动机

   `axdriver_block` 中的块设备需实现 `BaseDriverOps` 与 `BlockDriverOps` 两个 trait，提供块大小、总块数以及按块号读写的接口。原版 `RamDisk` 固定块大小 `BLOCK_SIZE` 为 512 B，支持 `Heap` 和 `Static` 两种后端，本实验以 `RamDisk::new(size_hint)` 创建的 `Heap` 版本作为基线对照。

   `RamDisk::new` 首先将请求容量向上对齐到 512 B 的整数倍。对于非零容量，驱动程序在初始化阶段即调用 `alloc_zeroed` 申请一整段连续的堆内存，并在 `Drop` 时整体释放。此外，`RamDisk` 实现了 `Deref` 与 `DerefMut`，允许调用方将整盘直接视作连续字节切片 `[u8]`。在 `read_block` 与 `write_block` 中，驱动验证缓冲区长度与偏移合法性后，通过 `block_id * 512` 直接计算字节偏移并执行切片拷贝。

   这种预分配策略定位时间为 $O(1)$，但空间利用率完全取决于逻辑容量：即使在一个 100 MiB 的内存盘上仅写入单个 512 B 数据块，驱动仍会在初始化时立即占用 100 MiB 堆空间。对于逻辑容量较大、实际写入稀疏的场景，内存浪费显著。

---

   ## 二、稀疏存储设计与实现

   ### 1. 类型分离与接口复用

   为保留原版作为基线对照，`src/ramdisk/sparse.rs` 中新增独立结构体 `SparseRamDisk` 并在 `ramdisk.rs` 导出。`SparseRamDisk` 同样基于 `no_std` 与 `alloc` 实现，完整复用 `BaseDriverOps` 与 `BlockDriverOps`，从而可使用同一套块设备测试用例验证功能等价性。由于未写入区域不存在连续的内存映射，`SparseRamDisk` 不提供 `Deref`/`DerefMut` 整盘切片接口。

   ### 2. 二级索引结构与读写路径

   `SparseRamDisk` 将“逻辑容量”与“已分配块数”解耦，采用固定分组大小 `GROUP = 64`（每张二级表覆盖 32 KiB 逻辑空间）的二级索引定位数据块：一级目录 `tables` 将逻辑块号按 `id / 64` 映射到二级表，二级表按 `id % 64` 索引独立分配的 512 B 堆缓冲区。建盘时仅记录总块数 `capacity_blocks` 与空 `Vec`，不产生堆分配；额外提供 `allocated_blocks()` 返回已分配块数。核心实现如下：

   ```rust
   const GROUP: usize = 64;
   type Block = Box<[u8; BLOCK_SIZE]>;
   type BlockTable = Box<[Option<Block>; GROUP]>;
   
   pub struct SparseRamDisk {
       capacity_blocks: u64,
       tables: Vec<Option<BlockTable>>,
       allocated: usize,
   }
   
   impl SparseRamDisk {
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
   ```

   块读写通过按 512 B 切分缓冲区（`chunks_exact` / `chunks_exact_mut`）逐块处理，支持单次请求跨越已写与未写区域：

   ```rust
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
   ```

   读取时一级目录或二级表项任一缺失即直接将输出缓冲区对应切片填零；首次有效非空写入时分配一级目录，之后二级表与 512 B 数据块均通过 `get_or_insert_with` 延迟分配，重复写入原地覆盖。向未写入块写入全零同样会分配并保留该块；`flush` 直接返回 `Ok(())`。

   ### 3. 边界校验与时空复杂度

   `check_range` 要求请求长度为 512 B 的整数倍，并利用短路求值先检查 `start <= capacity_blocks`，再比较请求块数与剩余可用块数 `capacity_blocks - start`，避免 `start + count` 溢出或减法下溢；越界请求在进入遍历前原子返回 `DevError::InvalidParam`。在时空开销上，设总块数为 $N$、已写不同块数为 $k$、触及分组数为 $g$，64 位下非空盘数据与索引共占 $8\lceil N/64\rceil + 512g + 512k$ 字节，单块定位为 $O(1)$ 固定数组访存。由于未实现块回收，空间占用仍取决于历史写入过的不同块和分组。

---

   ## 三、设计与优化中的关键问题及解决

   1. **稀疏存储与连续内存接口的兼容问题**：直接替换 `RamDisk` 内部存储会使 `Deref`/`DerefMut` 无法返回整盘连续切片，临时补齐又会破坏按需分配。本实现选择独立定义 `SparseRamDisk` 并复用 `BlockDriverOps`，通过通用测试函数与输出缓冲预填 `0xff` 校验两者在块接口与读零行为上完全一致；代价是放弃了整盘切片借用接口。
   2. **多块读写的越界污染与整数溢出风险**：若边写边检查或直接计算 `start + count`，跨界请求（如 100 块盘从块 99 写 3 块）会先污染末块，且在 `u64::MAX` 附近溢出。采用循环前 `check_range` 统一校验剩余块数，经四类非法用例及跨二级表边界测试验证，越界请求不会修改原有数据或分配计数；代价是该原子性仅覆盖范围错误，不包含写入中 `NoMemory` 分配失败时的回滚。
   3. **堆内存开销的准确测量与口径验证**：仅按 $512k$ 估算会漏计索引结构，直接观测进程 RSS 又会混入运行时与系统触页干扰。采用自定义全局分配器 `Meter` 统计存活堆请求字节数（排除栈对象、分配器元数据与对齐填充），并用理论公式 $25,600 + 512g + 512k$ B 对 100 MiB 盘顺序 1%（1,090,560 B）与间隔 100 块写 1%（2,122,752 B）交叉验证，实测与理论值完全吻合。
   4. **树索引查询开销过高及二级索引调优**：初版采用 `BTreeMap` 映射块号时，满盘随机读受 $O(\log k)$ 树查找及节点离散影响吞吐偏低（约为原版的五分之一）。改用 `GROUP = 64` 的二级数组索引后，定位降至 $O(1)$，满盘随机读提升至原版的 78.8%，满盘索引开销由约 6.70 MiB 降至 1.59 MiB；代价是首次非空写需初始化 $\lceil N/64\rceil$ 个一级目录槽（随逻辑容量线性增长），且 `GROUP = 64` 未做参数扫描调优。

---

   ## 四、正确性与开销实测

   在仓库根目录依次执行以下命令可复现全部功能测试、空间测量与性能基准：

   ```sh
   cargo test --locked -p axdriver_block --features ramdisk --tests
   cargo run --locked --release -p axdriver_block --features ramdisk --example ramdisk_memory
   cargo run --locked --release -p axdriver_block --features ramdisk --example ramdisk_perf
   ```

   ### 1. 正确性测试结果

   集成测试（`tests/ramdisk.rs`）输出为 `6 passed; 0 failed`（其中 4 项同时验证原版与稀疏版，2 项专门校验稀疏分配与跨表边界）：

   | 测试用例     | 验证方法与通过条件                                           |
   | ------------ | ------------------------------------------------------------ |
   | 容量与初值   | 申请 513 B 向上取整为 2 块，读取至预填 `0xff` 的缓冲区后结果全零 |
   | 多块写及覆盖 | 向块 1～2 写入值 1，再将块 2 覆写为值 2，`flush` 后连读 3 块依次全为 0、1、2 |
   | 非法请求     | 511 B 非对齐长度、末块跨界、起点等于容量且非空、`u64::MAX` 起点均返回 `InvalidParam`，读缓冲与原数据未改 |
   | 按需分配     | 100 块盘空读后已分配数为 0；两次写块 98 后为 1；连读 97～99 得“零、数据、零”；越界失败后仍为 1；末三块写零后为 3 |
   | 跨表与末组   | 129 块盘先写末块 128，再跨块 63、64 写入不同数据，读回一致且末块未受影响 |
   | 零容量       | 容量为 0 时，起点为 0 的空读写成功，起点为 1 的空读与非空写均失败 |

   ### 2. 内存开销实测结果

   在 100 MiB（204,800 块）逻辑盘上从块 0 开始顺序写入 `0xA5`（1 MiB = 1,048,576 B；索引开销 = 稀疏版总分配量 $- 512k$；节省比例 = $(\text{原版} - \text{稀疏版}) / \text{原版}$）：

   | 已写比例 | 不同块数 ($k$) |   原版分配 (B / MiB) | 稀疏版总分配 (B / MiB) | 索引开销 (B) | 节省比例 |
   | -------: | -------------: | -------------------: | ---------------------: | -----------: | -------: |
   |       0% |              0 | 104,857,600 / 100.00 |               0 / 0.00 |            0 |  100.00% |
   |       1% |          2,048 | 104,857,600 / 100.00 |       1,090,560 / 1.04 |       41,984 |   98.96% |
   |      10% |         20,480 | 104,857,600 / 100.00 |     10,675,200 / 10.18 |      189,440 |   89.82% |
   |      50% |        102,400 | 104,857,600 / 100.00 |     53,273,600 / 50.81 |      844,800 |   49.19% |
   |     100% |        204,800 | 104,857,600 / 100.00 |   106,521,600 / 101.59 |    1,664,000 |   -1.59% |

   在独立的分散写实验中（每隔 100 块写 1 块，共 1%），因每次写入落入不同分组（$g = 2,048$），二级索引与目录共占 1,074,176 B，总分配 2,122,752 B（约 2.02 MiB），仍可节省 97.98%。写满 100% 时，稀疏版额外索引开销仅为 1,664,000 B（比原版多占 1.59%）。

   ### 3. 读写性能实测结果

   在 Release 模式下对 100 MiB 盘执行单次 512 B、每趟 204,800 次请求测试（随机访问使用固定种子 42 生成无放回排列；1 轮预热后交替顺序测 7 轮）。下表为 7 轮中位数，格式为 **MiB/s / ns每请求**：

   | 访问场景              | 原版 `RamDisk` | 稀疏版 `SparseRamDisk` |
   | --------------------- | -------------: | ---------------------: |
   | 满盘顺序读            | 14214.0 / 34.4 |          7920.9 / 61.6 |
   | 满盘随机读            | 4638.8 / 105.3 |         3656.4 / 133.5 |
   | 满盘顺序覆盖写        |  8290.5 / 58.9 |          5124.5 / 95.3 |
   | 满盘随机覆盖写        | 4388.7 / 111.3 |         1991.0 / 245.2 |
   | 新盘首次顺序写        | 2871.5 / 170.0 |         1458.7 / 334.7 |
   | 新盘首次随机写        | 1365.5 / 357.6 |         1169.2 / 417.6 |
   | 1% 首轮随机读         | 1612.2 / 302.9 |         16461.7 / 29.7 |
   | 1% 第二轮随机读       | 4837.9 / 100.9 |         20316.5 / 24.0 |
   | 混合 1 线程（外部锁） | 3483.3 / 140.2 |         2451.6 / 199.2 |
   | 混合 2 线程（外部锁） | 2665.4 / 183.2 |         1685.8 / 289.6 |
   | 混合 4 线程（外部锁） | 1784.8 / 273.6 |         1321.1 / 369.6 |

   * **初始化与稀疏读优势**：原版建盘需清零 100 MiB，耗时 30.7 μs；稀疏版（批量构造 4,096 个取均值）仅需 27 ns。在 1% 低占用率下扫描全盘时，99% 未写块直接填零，无需触发大量未分配内存页的首次触页，稀疏版第二轮随机读吞吐达到原版的 4.20 倍。
   * **满盘与并发表现**：二级索引在满盘随机读下达到原版的 78.8%，随机写与首次随机写分别为原版的 45.4% 与 85.6%；在外部 `Mutex` 共享访问（每请求加锁、读写各半，ns 为总墙钟时间摊至单请求）下，1/2/4 线程吞吐量维持在原版的 70%～74%。

   ### 4. 适用场景总结

   1. **稀疏盘（`SparseRamDisk`）**：适合逻辑容量大而长期仅写入少量不同块（无论集中还是分散）的场景，如大型稀疏镜像挂载、文件系统功能原型验证、高并发或频繁建盘销毁的测试环境。低写入比例下可节省 97%～99% 堆内存且空洞读取极快，写满时额外内存代价也仅 1.59%。
   2. **连续盘（`RamDisk`）**：适合最终写满全部空间、对满盘顺序读写吞吐要求极高，或上层必须通过 `Deref`/`DerefMut` 直接借用整盘连续字节切片的场景。