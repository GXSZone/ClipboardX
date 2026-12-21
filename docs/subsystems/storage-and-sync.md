# 存储、检索与同步契约 (`docs/subsystems/storage-and-sync.md`)

> 本文档定义 ClipboardX 持久化存储、内存热索引、冷搜索、密码保险箱及 E2EE WebDAV 同步的核心不变量与边界契约。

---

## 1. 置顶顺序与写入

- 活动记录的置顶序号从 `1` 连续递增。相同输入顺序下，移动只改变源和目标之间的序号，其他记录相对顺序保持；空位移（目标槽位等于原槽位）直接返回且不产生额外写盘或 `sync_oplog` 记录。
- 单删和批删复用同一路径。[本地写入](../../crates/cbx-storage/src/history_maintenance.rs) 与 [逐条远端写入](../../crates/cbx-storage/src/history_sync.rs) 在事务中使用 `shift_pin_neighbors`；冲突合并须释放被替代项的槽位。该契约不假设并发多端编辑自动收敛。
- [迁移](../../crates/cbx-storage/src/migrations.rs) 通过 `compact_pin_orders` 按旧序号和 ID 压实重复、稀疏与极大序号，并幂等维护带前导 `lifecycle_state` 的覆盖部分索引 `idx_items_pin_order` 与 `idx_items_unpinned_updated`（不依赖硬 `INDEXED BY` 提示），分别支持置顶列表/重排与 [record_paste_usage](../../crates/cbx-storage/src/history_repo.rs) 提升时间戳的 O(1) 短路查询。
- [性质与回归](../../crates/cbx-storage/tests/historical_bug_properties.rs) 使用独立向量核对操作序列、双向移动、旧库与哈希冲突。手工 5 万条基准命令：

```powershell
cargo test -p cbx-storage --test historical_bug_properties benchmark_pin_and_paste_moves_in_50k_history -- --ignored --nocapture
```

---

## 2. 热索引与分页

- [HotIndex](../../crates/cbx-engine/src/hot_index.rs) 保持 ID、槽位与排序表一一对应；重复 ID 以后一次输入为准，置顶、收藏、带分组或标签的项受保护且可超过软上限。批量装载先选取保留集合再建立掩码和排序表；单项更新用二分定位，交换删除时同步修正槽位；`HotIndex::upsert_batch` 在批量分组变更与置顶序号同步时只重排一次，时间线定位缓存按 tab 延迟构建并在相关变更后失效。
- [引擎](../../crates/cbx-engine/src/engine/mod.rs) 从 SQLite 排序前缀和全部受保护记录构造部分镜像。`cold_ceiling` 保守地限制遗漏记录的最大时间与 ID 排序键；执行 `clear_unpinned` 清空未保护项时同步清空 `cold_ceiling`，避免陈旧上界阻断后续快速路径。仅空查询、未指定分组且非收藏页可走部分镜像快速路径（须取满一页且末项置顶或严格新于冷记录上界），无法确认时回退 SQLite。
- [微基准](../../crates/cbx-engine/tests/perf_benchmarks.rs) 计量 5000 条更新/删除及 25000 条候选装载耗时（不含 SQL 与 UI）：

```powershell
cargo test --release -p cbx-engine --test perf_benchmarks perf_hot_mutations -- --ignored --nocapture
```

---

## 3. 冷搜索候选

- [HistoryStore::query_direct_candidates](../../crates/cbx-storage/src/history_queries.rs)（`query_search_candidates` 直接委托至同一路径）只返回直接候选，避免把最近窗口的模糊命中当成全库结果。
- [冷查询搜索服务](../../crates/cbx-engine/src/cold_query.rs) 保留结构过滤，普通文本无直接命中且长度不超过 24 个字符时流式扫描所有符合过滤条件的行（最坏遍历全库）；直接命中和长词不走此回退。
- [冷热差分测试](../../crates/cbx-engine/tests/invariants_formal.rs) 对比冷热查询结果并验证窗口两端的子序列命中；该测试不保证任意长词或混合直接与模糊命中时的全局等价。

---

## 4. 存储一致性、保险箱与解码边界

- **CAS Blob 并发删除安全**：[HistoryStore::gc_blobs_if_unreferenced](../../crates/cbx-storage/src/history_maintenance.rs) 与 `RetentionRepo::sweep_orphan_blobs` 在连接锁持有期间完成引用复检与 blob 删除，并在同一临界区通过 [BlobStore::lock_blob_lifecycle](../../crates/cbx-storage/src/crypto.rs) 获取 `<blob_root>/.gc.lock` 跨进程独占锁；[BlobStore::put_bytes](../../crates/cbx-storage/src/crypto.rs) 在锁内先写 `.pending/<hash>.pending` 标记再原子落盘，GC 对未被引用但带未过期（600s 宽限）pending 标记的 blob 跳过删除；入库提交（`ingest_record_inner` 与 `apply_remote_sync_event`）后调用 `mark_blobs_committed` 清除标记再触发 GC，从而堵住「先落盘后入库」窗口内被另一进程误删的 TOCTOU。崩溃残留标记在 600s 宽限期后自动失效。 `lock_blob_lifecycle` 对同一线程、同一 blob 根的嵌套获取是可重入的（外层租约持有 OS 锁，嵌套租约只递增线程本地深度，最外层释放时清空深度并关闭句柄）；其他线程/进程始终竞争 OS 锁；外层获取以 `try_lock` 短退避轮询实现有界等待（默认 `BLOB_LIFECYCLE_LOCK_TIMEOUT = 10s`，也可用 `lock_blob_lifecycle_with_timeout` 指定），超时记录 `tracing::warn!` 并返回带 `timed out` 说明的 `StorageError::BlobIo`，不再无限阻塞。`mark_blob_pending` 在同一文件句柄上完成创建与 `set_modified` 并将失败向上返回；`mark_blobs_committed` 对删除失败（非 `NotFound`）记录 `tracing::warn!` 计数而不吞错；`BlobStore::remove_if_exists` 的锁契约要求与 staging 竞争的调用方必须持有生命周期租约。
- **OTP 与远端同步事务性**：`purge_expired_otp` 的候选查询、保护列复验与 tombstone 合并进同一 `IMMEDIATE` 事务；`apply_remote_sync_event` 仅在 LWW 守卫通过后才物化远端 inline 图像 CAS；同步组名统一经 `validate_group_name` 校验。
- **密码保险箱与加密边界**：[VaultStore::init_with_passphrase](../../crates/cbx-storage/src/vault.rs) 在 `open_with_dek` 或 envelope 写失败时均清理本次新建的 `vault.db`、WAL 与 SHM；`toggle_auto_submit` 与 `delete_entry` 对不存在条目返回 `NotFound`；[aead_envelope.rs](../../crates/cbx-storage/src/aead_envelope.rs) 的 AEAD 口令下限为 8 字节；[fs_atomic.rs](../../crates/cbx-storage/src/fs_atomic.rs) 在 Unix 使用 `0o600`、在 Windows 使用 owner-only ACL。
- **本地主密钥与凭据清除**：[FileMasterKeyMigration::resolve](../../crates/cbx-storage/src/keyring.rs) 以 create-if-absent（`hard_link` 优先、`O_EXCL` 回退）发布 `.master.key`，并发首启的失败方重读获胜密钥而不覆盖；`clear_vault_trusted_dek` 与 `clear_sync_credentials` 的删除失败向上返回错误（NotFound 视为已清除）。
- **查询与解码上限**：图像解码统一经 `image::Limits`（最大边 `16384`、最大分配 `256 MiB`）的有界 helper，覆盖 `optimize_image_bytes`、`put_optimized_image_with_thumbnail` 与 Ditto 的 PNG/BMP 解码；[history_queries.rs](../../crates/cbx-storage/src/history_queries.rs) 的 Rust 后置过滤分支使用有界 overfetch `LIMIT`；[history_sync_export.rs](../../crates/cbx-storage/src/history_sync_export.rs) 批量预加载 items、tags 与 canonical formats，避免逐 UUID N+1 查询。

---

## 5. WebDAV 节点发现、同步与凭据保存契约

- [WebDavTransport::list_dir_entries](../../crates/cbx-sync/src/webdav.rs) 用 `PROPFIND Depth: 1` 列出远端节点。集合不存在（`404`）或服务器不支持该方法（`405`、`501`）时回退至根清单；限流、授权失败、其他非成功响应及响应体读取失败均向上报告，严禁折为空目录。
- [webdav.rs](../../crates/cbx-sync/src/webdav.rs) 不保留进程期 `ensured_dirs` 缓存跳过 `MKCOL`，远端目录被清空后可重新建立；`test_connection` 执行真实写探测并清理；`extract_child_filename_from_href` 校验父级目录段等于 `current_dir_leaf`。
- [verify_existing_repository_meta](../../crates/cbx-sync/src/engine.rs) 在 `repo_meta.json` 存在但 `key_check.cxs` 缺失时，先对已有加密仓库对象（`manifest.cxs` 或节点清单）认证以证明口令，再以 `put_bytes_if_absent` 补写 verifier；口令不符返回 `InvalidPassphrase` 且不写入任何对象。
- `compact_local_batches_if_needed` 的错误必须向上传播，不得静默吞错。
- [sync_card.rs](../../crates/cbx-app/src/settings/sync_card.rs) 在连接测试或手动同步成功后，将当前实际使用的 WebDAV 密码与有效 E2EE 主口令写回凭据存储并通知后台 worker 重新加载；连接测试时若表单 E2EE 主口令为空则保留已保存值；未变化的凭据不重复写入；成功提示明确区分凭据已保存与保存失败。
