# ClipboardX 外部兼容性矩阵

> 基线：`main` `c8a86a4`（v0.8.23）。本表冻结重构期间不可破坏的外部契约。内部 crate/模块/API 允许破坏式替换，但本表所列磁盘格式、线协议、CLI 与用户可见行为必须保持兼容。

| 契约域 | 版本/格式基线 | 关键落盘或协议位置 | 兼容要求 | 验证锚点 |
| :--- | :--- | :--- | :--- | :--- |
| 二进制与 CLI | `clipboardx`、`clipboardx-daemon`；声明式 CLI 标志 | `crates/cbx-app/src/main.rs`、`crates/cbx-app/src/daemon_main.rs`、`crates/cbx-ui-shell/src/startup.rs`、`crates/cbx-ui-shell/src/smoke.rs`、`crates/cbx-runtime/src/cli_ops.rs`、`crates/cbx-daemon/src/daemon/mod.rs`、`crates/cbx-daemon/src/daemon/launch.rs`、`crates/cbx-updater/src/lifecycle.rs`、`crates/cbx-engine/src/paths.rs` | 二进制名、参数优先级、`--help`/`--version`、`--smoke-test`、`--diagnose`、`--toggle`、`--minimized`/`--silent`/`--background`、`--data-dir`、`--ui-worker`、`--daemon-smoke-test`、`--paste-slot`、`--check-update-once`、`--sync-webdav-once`、更新 helper 参数与退出码不变 | `crates/cbx-daemon/src/daemon/mod.rs` 单测、`--smoke-test` CI、`logging_tests.rs` |
| 数据目录布局 | 默认根目录 + `--data-dir`/`CLIPBOARDX_DATA_DIR`/portable 检测 | `crates/cbx-engine/src/paths.rs`、`crates/cbx-runtime/src/daemon/shared.rs` | `config.toml`、`history.db`、`vault.db`、`blobs/`、`thumbs/`、`logs/`、`updates/` 与迁移指针文件路径与解析优先级不变 | `paths.rs` 单测、`storage_migration_tests.rs` |
| 配置 TOML | `AppConfig`：`portable` / `local` / `window` 三段；`normalize_legacy_fields` | `crates/cbx-model/src/settings.rs`、`crates/cbx-runtime/src/runtime/config_persister.rs` | 既有键名、默认值、枚举序列化、旧字段归一化、未知/损坏配置 Fail-Closed、`load_existing_readonly_for_os` 零副作用语义不变 | `settings.rs` 单测、`runtime/config_characterization_tests.rs` |
| 历史数据库 | `history.db` schema v1→v2→v3→v4 无损迁移 | `crates/cbx-storage/src/migrations.rs`、`history_repo.rs`、`history_queries.rs`、`history_maintenance.rs` | 所有 v1/v2/v3/v4 数据可读；置顶序、标签、收藏、置顶标记、格式/预览/blob 引用与 UUIDv7/HLC/墓碑/同步字段无损；迁移幂等、失败回滚 | `migrations.rs` 单测、`history_*_tests.rs`、新增兼容金样测试 |
| 保险箱数据库与加密信封 | `vault.db` v1→v2；AEAD 信封与 legacy 迁移 | `crates/cbx-storage/src/migrations.rs`、`aead_envelope.rs`、`crypto.rs`、`vault_envelope.rs`、`vault.rs` | 旧信封/旧密码路径可迁移；`VaultSessionGate` 主动/被动语义、30s 自毁、零明文日志不变；错误版本/损坏 Fail-Closed | `vault_tests.rs`、`vault_session_invariants.rs`、`vault_encryption.rs` |
| 存储迁移指针 | `POINTER_SCHEMA_VERSION = 1` + `.cbx-migration-in-progress` | `crates/cbx-engine/src/storage_migration.rs` | 中断 sentinel 可恢复/回滚、目标不完整拒绝挂载、自动清扫瞬态目录（`logs`/`updates` 等）语义不变 | `storage_migration_tests.rs`、`ditto_migration_regression.rs` |
| 系统凭据与同步凭据 | `SyncCredentialsStore`（OS keyring 或 `.sync_credentials.enc`） | `crates/cbx-runtime/src/host/storage_worker.rs`、`crates/cbx-storage/src/keyring.rs`、`runtime/config_persister.rs` | 凭据隔离于 `config.toml`，读取失败不覆写/不重建；手工同步/测试连接成功后的持久化语义与 #70 修复保持一致；敏感字节 `Zeroizing` | storage/worker 单测、设置页同步凭据测试 |
| IPC v2 线协议 | `WORKER_IPC_PROTOCOL_VERSION = 2`、`CBX_IPC_V1:` 行帧、32 MiB 上限、JSON-RPC 语义 | `crates/cbx-ipc/src/ipc.rs`、`crates/cbx-daemon/src/daemon/{ipc_dispatch,worker_process}.rs`、`crates/cbx-runtime/src/daemon/worker_bridge.rs` | 消息类型/字段/序列化名、帧前缀、最大帧限制、抗非 UTF-8 分帧、版本/应用版本不匹配拒绝、Clean-Room 重启与 `.cbx-prev` 清理语义逐字节/行为兼容 | `cbx-ipc` 单测与 IPC 金样测试、`worker_bridge.rs` 单测 |
| WebDAV E2EE 同步 | `Argon2id` + `XChaCha20-Poly1305`；目录 `repo_meta.json`、`key_check.cxs`、`manifest.cxs`、`nodes/*.cxs`、`batches/*.cxs`；`webdav_sync_cache.json`、`webdav_sync_status.json` | `crates/cbx-sync/src/{engine,engine_repo,e2ee,cache,status,webdav}.rs` | 远端目录/文件命名、AAD 域分隔、salt/密钥校验、HLC/UUIDv7 `sync_oplog` 合并、冲突/墓碑/缓存格式与多端收敛语义不变；HTTPS-only 与 SSRF 防护不变 | `e2ee_multi_device_sync.rs`、`engine_stage_characterization.rs`、新增同步金样测试 |
| 局域网扫码秒传 | 按需随机端口 + 一次性 Token 会话 | `crates/cbx-sync/src/lan_drop/` | 会话建立/失效、二维码载荷、上传下载端点与大小限制行为不变 | `lan_drop` 单测、headless 相关测试 |
| 自更新清单/归档 | `clipboardx-manifest.json`、Ed25519 签名、SHA-256、ZIP/`.tar.gz`、`.cbx-prev`、原子交换/重启 | `crates/cbx-updater/src/{manifest,installer,lifecycle,dual_tar}.rs` | 清单字段/验签、归档路径防穿越与大小上限、`0o0777` 去特权位、`SwappedPendingExitRelaunch`、macOS `.app` 整包交换与超时行为不变 | `installer_characterization.rs`、`dual_tar.rs`、`lifecycle.rs` 单测 |
| OCR 插件与归档闸门 | 插件清单/签名、`7z l -slt`/`tar -tvf` 清单闸门 | `crates/cbx-ocr/src/{plugin,installer,archive_gate,catalog}.rs` | 插件验签、id 绑定、有界解压/防符号链接/炸弹、历史插件目录可读性不变 | `sample_plugins`/OCR 单测、`archive_roundtrip` |
| 剪贴板与拖拽格式 | 文本/HTML/RTF/图片/文件列表/颜色等载荷；原生隐私标记；`CF_HDROP`/URI-list/文本/PNG 拖出 | `crates/platform/cbx-platform-shared/src/{clipboard,drag}/`、三端 `cbx-platform-{win,macos,linux}` | 既有格式优先级、隐私标记 Fail-Closed、序列防自回环、RAII 还原、拖拽临时文件权限/路径编码不变 | `clipboard_capture_invariants.rs`、`historical_bug_properties.rs`、平台单测 |
| 平台能力与窗口行为 | `PlatformCapabilities`/`CapabilityState`；Wayland/X11/Windows/macOS 能力分级 | `crates/cbx-model/src/capabilities.rs`、`crates/platform/cbx-platform{,-shared,-win,-macos,-linux}` | 三端能力探测结果与 UI 门控语义不变；受限环境诚实降级；绝不新增伪能力 | capabilities 单测、平台 smoke/diagnose |
| i18n 与视图标识 | `locales/zh-CN.yml`、`locales/en-US.yml` 键和占位符对称；GPUI debug selector | `locales/`、`crates/cbx-runtime/src/i18n.rs`、UI 测试 | 键名、占位符与用户可见文案不退化；测试依赖的 selector 保持可用 | `i18n.rs` 单测、架构公理双语对称检查、headless UI 测试 |
| 公理与文档契约 | 架构/卫生/文档同步公理 | `crates/cbx-model/tests/architecture_axioms.rs`、`tests/axioms/**`、`AGENTS.md`、`docs/subsystems/*` | 公理校验随新拓扑更新但不得放宽安全/隔离/规模/依赖红线；文档链接与代码路径可解析 | `cargo test -p cbx-model --test architecture_axioms`、文档公理检查 |

## 冻结与迁移规则

1. **金样先行**：从基线 `c8a86a4` 生成/固化旧配置、`history.db` v1–v4、`vault.db` v1–v2、存储指针、旧 IPC v2 帧、同步缓存/状态、更新清单/归档与剪贴板/拖拽载荷夹具；测试必须使用临时目录并注入固定时钟/随机源，不读写宿主机真实数据。
2. **只允许无损读取或迁移**：旧版本数据必须无损升级；无法识别的高版本、损坏或截断数据必须 Fail-Closed 并返回明确错误，禁止静默重建、覆盖或降级。
3. **线协议零漂移**：内部拆分不得改变 IPC/同步/更新/局域网协议字段与错误语义；如需新增字段必须基于金样兼容策略并同步更新本矩阵与标准核验台账。
4. **同提交同步**：修改任一外部契约时必须更新本矩阵、对应子系统文档与测试，并在提交说明中记录验证命令与结果。
