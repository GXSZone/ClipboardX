# 存储、同步、运行时与自更新契约 (`docs/subsystems/data-and-runtime.md`)

> 适用范围：`cbx-storage`、`cbx-engine`、`cbx-sync`、`cbx-ipc`、`cbx-runtime`、`cbx-daemon`、`cbx-updater`、`cbx-ocr`。
> 修改任一外部落盘格式、线协议或并发边界时，须同步更新对应 `compat_*` 金样夹具与本文档。

---

## 1. 置顶顺序、热索引与冷搜索

- **置顶顺序与迁移**：活动记录置顶序号从 `1` 连续递增；空位移直接返回不写盘也不记 `sync_oplog`。单删与批删复用同一路径；[本地写入](../../crates/cbx-storage/src/history_maintenance.rs) 与 [远端写入](../../crates/cbx-storage/src/history_sync.rs) 在事务内用 `shift_pin_neighbors`；[migrations.rs](../../crates/cbx-storage/src/migrations.rs) 负责压实异常置顶序、维护部分覆盖索引，并在修改表结构前对未来/损坏 `schema_meta.version` 执行 Fail-Closed（历史库上限 `v4`，保险箱上限 `v2`）。
- **热索引与部分镜像**：[HotIndex](../../crates/cbx-engine/src/hot_index.rs) 维持 ID、槽位与排序表一一对应，置顶/收藏/带分组或标签项受保护且可超软上限；`upsert_batch` 批量变更仅重排一次。[引擎](../../crates/cbx-engine/src/engine/mod.rs) 以 `cold_ceiling` 约束遗漏记录上界，执行 `clear_unpinned` 时同步清空 `cold_ceiling`；仅空查询、未指定分组且非收藏页可走部分镜像快速路径，无法确认时回退 SQLite。
- **冷搜索回退**：[HistoryStore::query_direct_candidates](../../crates/cbx-storage/src/history_queries.rs) 仅返回直接候选；[cold_query.rs](../../crates/cbx-engine/src/cold_query.rs) 在普通文本无直接命中且长度 ≤ 24 字符时流式扫描过滤后的行，长词不走该回退。

---

## 2. 存储并发安全、保险箱与 WebDAV 同步

- **CAS Blob 并发删除安全**：[history_maintenance.rs](../../crates/cbx-storage/src/history_maintenance.rs) 的 GC 与孤立清理在连接锁内执行，并通过 [BlobStore::lock_blob_lifecycle](../../crates/cbx-storage/src/crypto.rs) 获取 `<blob_root>/.gc.lock` 跨进程独占锁（同线程嵌套可重入，外层有界等待默认 `10s`，超时返回 `StorageError::BlobIo`）。[BlobStore::put_bytes](../../crates/cbx-storage/src/crypto.rs) 先写 `.pending/<hash>.pending` 标记（600s 宽限）再原子落盘，入库提交后调用 `mark_blobs_committed` 清除标记再触发 GC，避免并发窗口误删。
- **OTP 与远端同步事务**：`purge_expired_otp` 在同一 `IMMEDIATE` 事务内完成查询、保护列复验与 tombstone；`apply_remote_sync_event` 仅在 LWW 守卫通过后物化远端 inline 图像 CAS；组名统一经 `validate_group_name` 校验。
- **密码保险箱与主密钥**：[VaultStore::init_with_passphrase](../../crates/cbx-storage/src/vault.rs) 初始化或信封写失败时清理新建 `vault.db`/WAL/SHM；[aead_envelope.rs](../../crates/cbx-storage/src/aead_envelope.rs) 口令下限 8 字节；[fs_atomic.rs](../../crates/cbx-storage/src/fs_atomic.rs) 在 Unix 用 `0o600`、Windows 用 owner-only ACL。[FileMasterKeyMigration::resolve](../../crates/cbx-storage/src/keyring.rs) 以 create-if-absent 发布 `.master.key`，并发失败方重读获胜密钥而不覆盖；凭据清除失败必须向上报错（`NotFound` 视为已清除）。
- **图像解码与查询上限**：图像解码统一走 `image::Limits`（最大边 `16384`、最大分配 `256 MiB`）；[history_queries.rs](../../crates/cbx-storage/src/history_queries.rs) 后置过滤使用有界 overfetch；[history_sync_export.rs](../../crates/cbx-storage/src/history_sync_export.rs) 批量预加载避免 N+1 查询。
- **WebDAV 同步与凭据保存**：
  - [WebDavTransport::list_dir_entries](../../crates/cbx-sync/src/webdav.rs) 仅在 `404`/`405`/`501` 时回退根清单，限流、鉴权失败或读体失败严禁折为空目录；不缓存进程期 `ensured_dirs` 跳过 `MKCOL`；`test_connection` 执行真实写探测并清理；
  - [verify_existing_repository_meta](../../crates/cbx-sync/src/engine.rs) 在 `repo_meta.json` 存在而 `key_check.cxs` 缺失时，先认证已有加密对象证明口令，再以 `put_bytes_if_absent` 补写；`compact_local_batches_if_needed` 错误严禁吞掉；
  - [sync_card.rs](../../crates/cbx-ui-settings/src/sync_card.rs) 在连接测试或手动同步成功后持久化有效凭据并通知后台 worker 重载，连接测试表单口令为空时保留旧值。

---

## 3. 声明式 CLI、双进程 IPC v2 与配置落盘

- **声明式 CLI 与薄入口**：[paths.rs](../../crates/cbx-engine/src/paths.rs) 由 [ALL_CLI_OPTION_SPECS](../../crates/cbx-domain/src/cli_spec.rs) 唯一驱动；数据目录取最后一个非空覆盖值，主程序（[startup.rs](../../crates/cbx-ui-shell/src/startup.rs)）与守护进程（[daemon/mod.rs](../../crates/cbx-daemon/src/daemon/mod.rs)、[launch.rs](../../crates/cbx-daemon/src/daemon/launch.rs)）共享解析规则；`cbx-app/src` 仅保留 `main.rs` 与 `daemon_main.rs`，无头一次性任务位于 [cli_ops.rs](../../crates/cbx-runtime/src/cli_ops.rs)，原生冒烟流程位于 [smoke.rs](../../crates/cbx-ui-shell/src/smoke.rs)。
- **IPC v2 线协议与非阻塞写通道**：[ipc.rs](../../crates/cbx-ipc/src/ipc.rs) 统一经 `read_next_ipc_frame` 按原始字节扫描（上限 `32 MiB`，退出前零化缓冲），抗驱动非 UTF-8 噪声；消息拆分为强制回执 `Command`、被动查询 `QueryVaultDek` 与单向 `Notice`（协议版本 `2`）。[ipc_dispatch.rs](../../crates/cbx-daemon/src/daemon/ipc_dispatch.rs) 对 `!is_current` 陈旧 worker 直接返回并在唯一出口回 `Ack`。[worker_bridge.rs](../../crates/cbx-runtime/src/daemon/worker_bridge.rs) 与 [worker_process.rs](../../crates/cbx-daemon/src/daemon/worker_process.rs) 采用有界写队列与独立 writer thread，ACK 或写帧超时统一按 `AckUncertain` 处理。
- **受管线程、自愈与配置一致性**：
  - [worker_supervisor.rs](../../crates/cbx-runtime/src/runtime/worker_supervisor.rs) 提供 `spawn_named_worker`、`spawn_tracked_task` 与 `SelfHealingActor`，生产代码禁止丢弃线程创建错误；
  - 单进程周期更新检查并入 [maintenance_worker.rs](../../crates/cbx-runtime/src/runtime/maintenance_worker.rs) 统一调度器，经外壳心跳静置自愈；机密剪贴板写入前须过 `ensure_running()` 门禁（Fail-Closed）；
  - [config_reload.rs](../../crates/cbx-daemon/src/daemon/config_reload.rs) 热键重载与启动保持同构，不在 daemon 主循环执行阻塞 Wayland portal D-Bus；[sync_worker.rs](../../crates/cbx-runtime/src/runtime/sync_worker.rs) 并发同步阻塞等待不自旋；
  - [ConfigPersister](../../crates/cbx-runtime/src/runtime/config_persister.rs) 仅在配置落盘与自启同步均成功后清除待办；[HostClient::sync_config_reloaded](../../crates/cbx-runtime/src/runtime/host_client.rs) 区分 `PersistFailed`（[runtime/mod.rs](../../crates/cbx-runtime/src/runtime/mod.rs) 回滚内存）与 `AckUncertain`（保留与磁盘一致的新快照并提示）；
  - [config.rs](../../crates/cbx-engine/src/config.rs) 的 `load_existing_readonly_for_os` 缺失返回 `Ok(None)`、损坏返回 `ErrorCode::Config` 且不改写文件（Fail-Closed）；`load_or_default` 损坏先备份 `.bak` 再重置；`window-state.toml` 与 `config.toml` 独立隔离。

---

## 4. 自更新原子替换与 OCR 归档安全闸门

- **自更新与 Clean-Room 重启**：
  - [github.rs](../../crates/cbx-updater/src/github.rs) 拒绝缺顶层 `manifest_signature_hex` 的 schema v1 manifest；
  - [dual_tar.rs](../../crates/cbx-updater/src/dual_tar.rs) 支持 Linux `.tar.gz` 双二进制成对校验与累计提取预算，按**先守护进程后 UI** 顺序原子覆盖，`.old` 备份延后至同版本/同协议 `Ready` 握手后清理；
  - [installer.rs](../../crates/cbx-updater/src/installer.rs) 快照优先 `hard_link`、回退复制时 `remove_source = false` 绝不删活二进制；原地替换统一返回 `UpdateApplyOutcome::SwappedPendingExitRelaunch`，依次释放 `startup_guard`、`log_guard`、`instance_guard` 后经 [launch.rs](../../crates/cbx-daemon/src/daemon/launch.rs) 剥离 `.cbx-prev` 并 Clean-Room 重启。
- **OCR 插件与归档闸门**：
  - [validate_plugin_id](../../crates/cbx-ocr/src/catalog.rs) 仅允许单个 `Component::Normal` 且不含路径分隔符或保留设备名；
  - [normalized_archive_relative_components](../../crates/cbx-ocr/src/archive_gate.rs) 是 ZIP/7z/tar 唯一路径入口，拒绝绝对路径、`..`、控制字符、保留名及大小写归一化重复条目；7z/tar 解压走有界超时与 stdout 上限；OCR worker 以独立进程组运行，失败时终止整个进程组。
