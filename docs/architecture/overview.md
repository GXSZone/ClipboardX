# ClipboardX 架构总览（22-Crate）

> 本文档描述 ClipboardX 当前 22-Crate 架构的系统上下文、容器/组件视图、严格 DAG、关键运行时序列、三端隔离与安全/兼容边界。
> 权威顺序：`AGENTS.md`（最高架构宪章）> `docs/subsystems/platform-isolation.md`（平台隔离与单点排障契约）> 本文档。仓库根 `README.md`/`README.zh-CN.md` 的架构摘要可能滞后，22-Crate 拓扑以 `AGENTS.md`、`docs/subsystems/platform-isolation.md` 与本文档为准。
> 配套文档：[维护与排障手册](maintenance-manual.md)、[扩展指南](extension-guide.md)、[外部兼容性矩阵](compatibility-matrix.md)、[协议与标准核验台账](standards-verification.md)、[测试报告](test-report.md)。

---

## 1. 系统上下文

ClipboardX 是纯离线单机的跨平台桌面剪贴板管理器（Windows / macOS / Linux，Rust 2024，MIT）。它不依赖任何后台遥测服务，只在用户显式配置或触发时访问外部端点（WebDAV 同步、GitHub Releases 更新清单、OCR 插件/在线模型下载）。

```text
┌──────────┐   复制/粘贴/热键/托盘   ┌────────────────────────────────────────────┐
│ 用户/应用 │◀──────────────────────▶│            ClipboardX 桌面进程组             │
└──────────┘                        │  ┌──────────────┐   stdio IPC   ┌─────────┐ │
      │                             │  │ clipboardx   │◀─────────────▶│ daemon  │ │
      │ 剪贴板/前台窗口/全局热键      │  │ (GPUI 主程序) │               │(零 GPU) │ │
      ▼                             │  └──────────────┘               └─────────┘ │
┌──────────┐                        └───────┬──────────────────┬─────────────────┘
│ 操作系统  │◀────原生 API/协议───────────────┘                  │
│ Win/mac/ │                                                     ▼
│ Linux/X11│                                            ┌─────────────────────┐
│ Wayland  │                                            │ 数据目录（可迁移/便携）│
└──────────┘                                            │ config.toml         │
                                                        │ window-state.toml   │
                                                        │ history.db + blobs/ │
                                                        │ vault.db            │
                                                        │ logs/ updates/ ...  │
                                                        └─────────┬───────────┘
                                                                  │ 可选（用户显式启用）
                             ┌────────────────────┬───────────────┼─────────────────────┐
                             ▼                    ▼               ▼                     ▼
                     WebDAV (HTTPS)       局域网扫码秒传      GitHub Releases       OCR 插件/模型
                     E2EE 增量同步        按需随机端口+Token  签名更新清单          本地子进程/系统原生
```

- **数据与进程边界**：历史记录以明文 SQLite（`history.db`）加内容寻址 CAS `blobs/` 保存；密码保险箱为独立加密库 `vault.db`（主口令 + `Argon2id` → `XChaCha20-Poly1305` 信封），与历史存储解耦；系统凭据/同步凭据经 `OsSecretStore` 或 `0o600` 本地保护文件保存，绝不写入 `config.toml`。
- **双二进制**：`clipboardx` 是 GPUI 桌面/一次性 UI worker 入口；`clipboardx-daemon` 是零 GPU 常驻薄守护进程。macOS 与 Linux 的 `PlatformCapabilities::prefers_ephemeral_ui_worker()` 为 `true`，Windows 为 `false`（单进程 GPUI）；`CLIPBOARDX_SINGLE_PROCESS=1` 可强制单进程。
- **三端一致性**：所有 OS 原生差异被物理隔离在 `crates/platform/cbx-platform-{win,macos,linux}`，业务与 UI 层只通过 `cbx-platform` 门面与 `PlatformCapabilities` 工作。

---

## 2. C4 容器视图

| 容器/存储 | 形态 | 职责 | 代码/落盘锚点 |
| :--- | :--- | :--- | :--- |
| `clipboardx`（GPUI 主程序） | 桌面二进制或临时 `--ui-worker` 子进程 | 窗口外壳、历史/保险箱/设置视图、胶囊/贴纸/预览、单进程模式或作为守护进程的一次性 UI 前端 | `crates/cbx-app/src/main.rs`、`crates/cbx-ui-shell/src/startup.rs` |
| `clipboardx-daemon`（薄守护） | 零 GPU 常驻二进制 | 单实例锁、剪贴板捕获、热键/托盘/原生胶囊、机密擦除、串行粘贴/自动填充、IPC 分发与按需拉起 UI worker | `crates/cbx-app/src/daemon_main.rs`、`crates/cbx-daemon/src/daemon/host.rs` |
| 数据目录 | 本地文件系统 | 配置、窗口几何、历史库、CAS Blob、保险箱、插件、日志、更新暂存、粘贴暂存 | `crates/cbx-engine/src/paths.rs`（`AppPaths`） |
| 网络与外部服务 | 可选、用户显式配置 | WebDAV E2EE 同步、局域网秒传、GitHub 更新清单、OCR 插件目录 | `crates/cbx-sync`、`crates/cbx-updater`、`crates/cbx-ocr` |
| 外部子进程 | 按需 | OCR 插件工作进程、`--sync-webdav-once`/`--check-update-once` 一次性 CLI、更新 helper | `crates/cbx-ocr`、`crates/cbx-runtime/src/cli_ops.rs`、`crates/cbx-updater/src/lifecycle.rs` |

**数据目录布局（`AppPaths::from_root_with_meta`）**：

- `config.toml`、`window-state.toml`（窗口几何隔离存储，损坏互不影响）
- `history.db`（SQLite schema v4）、`blobs/`（CAS `.blob`）、`vault.db`
- `plugins/`、`updates/`、`logs/`、`paste_staging/`、`editor_scratch/`
- 引导指针 `storage-location.toml` 位于 OS 默认根目录（`bootstrap_dir`），指向可选的 `custom_data_dir`；迁移中目标目录含 `.cbx-migration-in-progress` sentinel。
- 默认根目录：Windows `%LOCALAPPDATA%\ClipboardX`；macOS `~/Library/Application Support/ClipboardX`；Linux `$XDG_DATA_HOME/clipboardx`（或 `~/.local/share/clipboardx`）。覆盖优先级：`--data-dir` > `CLIPBOARDX_DATA_DIR` > 便携标记 > `storage-location.toml` > OS 默认。

---

## 3. C4 组件视图（按分层）

### 3.1 领域模型与平台三层

| 层 | Crate | 组件职责 | 关键符号 |
| :--- | :--- | :--- | :--- |
| SSOT 模型 | `cbx-model` | `#![forbid(unsafe_code)]`、零内部依赖、零 `target_os`；领域模型、配置/主题、能力三态、多屏几何、窗口角色、声明式 CLI、错误契约 | `ClipSummary`/`ColdClipDetail`、`AppConfig`、`ThemeTokens`、`PlatformCapabilities`/`CapabilityState`、`SettingsTab`、`ShortcutAction`、`ALL_CLI_OPTION_SPECS`、`ClipboardXError`/`ErrorCode`/`ErrorDetail` |
| 跨端契约与算法 | `cbx-platform-shared` | 8 大正交后端 Trait 与 100% 跨端共享算法；窗口身份令牌与按键注入分类；无 OS API | `ClipboardBackend`、`WindowFrameBackend`、`WindowFocusBackend`、`DisplayBackend`、`InputBackend`、`DragBackend`、`DesktopBackend`、`SystemBackend`、`NativeChangeProcessor`、`ClipboardSequenceTracker`、`ClipboardRestoreGuard`、`NativeWindowHandle`/`KeyInjectionKind`/`wayland_window_app_id` |
| OS 隔离后端 | `cbx-platform-win` / `cbx-platform-macos` / `cbx-platform-linux` | 全仓唯一允许 `unsafe` 的隔离区；每包共享唯一 `src/ffi/` + 8 个零横向互调故障域单文件（Linux 细分 `common/`、`x11/`、`wayland/`） | `WinClipboardBackend` 等各 `*Backend`、`PlatformAllocator`/`platform_allocator`、Linux `X11Incr*`/`Wayland*`/`Gnome*`/`Portal*` |
| 纯安全门面 | `cbx-platform` | 按 `[target.'cfg(target_os = "...")'.dependencies]` 仅链接当前 OS 包；装配 8 大后端并编排跨能力粘贴/自动填充流程；输出 `PlatformBundle` | `PlatformBundle::detect`、`PlatformBackends`、`PasteTiming`、`write_clipboard_batch`、自动填充执行 |

### 3.2 持久化、引擎、协议与外围服务

| Crate | 组件职责 | 关键符号/文件 |
| :--- | :--- | :--- |
| `cbx-storage` | SQLite 历史库与 schema 迁移（v1→v4）、CAS Blob（LZ77/WebP 优化）、加密保险箱（`VaultSessionGate`）、AEAD 信封、OS Keyring/本地主密钥、Ditto 迁移、同步导出/应用 | `HistoryStore`、`VaultStore`、`BlobStore`、`OsSecretStore`、`migrate_history_db`/`migrate_vault_db`、`VaultSessionGate`、`history_sync` |
| `cbx-engine` | 能力驱动的目录/配置读取、SoA `HotIndex`、混合检索与语义解析、解析隔离舱、展示层脱敏、单写者 `CoreEngineActor` 发布 `ArcSwap<RenderSnapshot>`、存储目录迁移事务、`.cbx` 归档、Ditto 导入 | `AppPaths`、`ConfigStore`、`HotIndex`、`search`/`semantic`、`CoreEngineActor`/`EngineCommand`、`RenderSnapshot`/`SnapshotReadHandle`、`storage_migration`、`CbxArchive` |
| `cbx-shell-fsm` | 纯函数窗口外壳状态机、确定性焦点栈、快捷键/焦点策略、三态焦点模式、停靠/弹窗几何、悬停走廊、菜单宽限、顺序粘贴队列 | `ShellMachine`/`ShellInput`/`ShellEffect`、`FocusStack`、`PanelFocusMode`、`SequentialPasteQueue`、`dock_geometry`/`popup_geometry` |
| `cbx-ipc` | 双进程 IPC v2 线协议与帧编解码 | `IPC_FRAME_PREFIX`（`CBX_IPC_V1:`）、`WORKER_IPC_PROTOCOL_VERSION = 2`、`MAX_IPC_FRAME_BYTES`（32 MiB）、`DaemonCommand`/`DaemonNotice`/`DaemonToWorkerMsg`/`WorkerToDaemonMsg`、`read_next_ipc_frame`、`encode_ipc_frame` |
| `cbx-ocr` | 纯安全异步 OCR 调度：系统原生提供者桥接、插件清单/验签、归档清单闸门、有界解压、JSON-RPC/RapidOCR 子进程池与惰性回收 | `OcrPluginManager`、`OcrPluginManifest`、`validate_plugin_executable`、`archive_gate`、`OcrRuntimeRegistry`、`JsonRpcOcrProvider` |
| `cbx-updater` | 自更新：GitHub Releases 清单拉取、Ed25519 + 流式 SHA-256、归档防穿越、原子二进制/双二进制/AppImage/`.app` 事务交换、启动健康会话与恢复通知 | `SignedUpdateManifest`、`GitHubUpdateClient`、`apply_staged_update`、`UpdateApplyOutcome`、`UpdateStartupGuard`、`apply_atomic_dual_binary_replacement` |
| `cbx-sync` | 客户端 E2EE WebDAV 增量 `sync_oplog` 同步；按需零常驻端口局域网扫码秒传 | `SyncTransport`、`WebDavTransport`、`InMemorySyncTransport`、`E2eeSyncCoordinator::sync_once_cached`、`PersistedSyncCache`、`WebDavSyncStatusRecord`、`LanDropServer` |

### 3.3 运行时、守护与极薄组合根

| Crate | 特性/边界 | 组件职责 |
| :--- | :--- | :--- |
| `cbx-runtime` | 默认 `gui` feature；`--no-default-features` 下仅保留零 GPU 的 `daemon`/`diagnose`/`host`/`i18n`/`logging`/`platform_bundle` | `gui` 下的宿主运行时（`AppRuntime`、受管线程与 `SelfHealingActor`、唯一 `host/storage_worker.rs` 存储打开边界、配置落盘、受管 OCR/同步/维护/更新 worker、`cli_ops`、`image_registry`）与全模式共享的日志预算引擎、`--diagnose` |
| `cbx-daemon` | 零 GPUI/UI/GPU/TLS；依赖 `cbx-runtime` `default-features = false` | 薄守护宿主：`run_thin_daemon`、IPC 分发 `ipc_dispatch`、按需拉起/管理 `--ui-worker`、托盘/热键/原生胶囊、`--daemon-smoke-test`、启动/重启与 Clean-Room 退出、`relaunch_if_requested` |
| `cbx-app` | 极薄组合根；`gui` feature 默认开启；两个二进制 | `src/main.rs` 仅全局分配器 + `run_ui_binary`；`src/daemon_main.rs` 仅委托 `run_daemon_binary`；零业务实现、零 `rusqlite`、零 `target_os` |

**当前特性闭包要点（如实记录）**：

- `cbx-runtime` 的 `gui` feature 同时启用 `dep:cbx-sync`、`dep:cbx-ui-primitives`、`dep:gpui-kit`、`dep:image`，并转发 `cbx-ocr/network`、`cbx-updater/network`、`cbx-engine/sync`。`runtime`（含 `AppRuntime`）与 `image_registry` 模块均在 `#[cfg(feature = "gui")]` 下；`cbx-ui-history`、`cbx-ui-shell` 通过 `cbx_runtime::image_registry` 使用 GPU 图像注册表。
- `image_registry` 目前仍留在 `cbx-runtime` 并由 `gui` feature 门控，未上移至 `cbx-ui-core`。这与“非 UI 运行时纯零 GPU”的规划存在已知差异；当前通过 `cbx-daemon` 对 `cbx-runtime` 使用 `default-features = false` 保证守护进程闭包不含 `gpui-kit`、`cbx-ui-primitives`、`cbx-sync`、`image`、`mimalloc`、`raw-window-handle`。
- `cbx-runtime` 的 WebDAV 一次性同步实现 `run_webdav_sync_once_headless` 同样位于 `gui` feature 下；因此零 GPU 守护进程通过子进程调用同级 UI 二进制的 `--sync-webdav-once`（`run_daemon_sync_once_subprocess`）完成同步与 TLS/HTTP 交互，并由 `--check-update-once` 子进程执行更新检查。
- `cbx-daemon` 以 `default-features = false` 依赖 `cbx-ocr`、`cbx-updater`、`cbx-engine`、`cbx-runtime`，其依赖闭包零 GPUI/UI/GPU/TLS。
- `cbx-app` 的 `clipboardx` 二进制 `required-features = ["gui"]`，`clipboardx-daemon` 无 feature 要求；`cbx-platform/gui-allocator` 仅在 `gui` 下启用。

### 3.4 UI 特性分层

| Crate | 职责 | 关键符号 |
| :--- | :--- | :--- |
| `cbx-ui-primitives` | 瘦身 `gpui-kit` 视觉原语、本地 SVG/字体资产、色阶缓存、主题投影、弹簧、Bento 控件、无边框窗口根与统一 `UiScale` | `ThemePalette`/`ThemeSignature`、`MotionSpec`、`SpringConfig`、`spx`/`app_icon`、`init_gpui_kit_with_fonts`、`BorderlessWindowRoot` |
| `cbx-ui-core` | 跨视图契约、窄能力端口、单 `FocusDriver`、GPUI 平台桥、共享格式化 | `view_ports`（`ColorLoupePort`、`TrayMenuPort` 等）、`view_types`、`focus_driver`、`platform_bridge`、`formatting` |
| `cbx-ui-vault` | 保险箱解锁/编辑器/列表状态与凭据面板 | `VaultUiState`、`render_vault_list_row`、`render_vault_category_tabs` |
| `cbx-ui-history` | 历史面板、预览缓存、列表/批量操作、右键/上下文弹窗、拖拽粘贴、标签/分组、秒传弹窗、文本变换 | `PanelRequest`/`HoverPreviewRequest`、`preview_cache::ImageViewportState`、`overlays::ContextMenuAction`、`batch_actions`、`preview` |
| `cbx-ui-settings` | 九页设置中心（常规/窗口贴纸/热键/外观/保险箱/隐私/存储/OCR/关于）、能力三态门控表单、存储位置迁移与同步卡片 | `SettingsView`、`SettingsTab` 页面、`storage_location`、`sync_card`、`hotkeys` |
| `cbx-ui-shell` | 外壳协调器、单 `EffectExecutor`、胶囊/托盘/贴纸/悬停预览/取色放大镜、启动与早期 CLI、原生 smoke、无头测试 | `ShellController`、`AppWorkspaceView`、`EffectExecutor`、`focus_controller`、`startup::run_ui_binary`、`smoke::run_smoke_test` |

> `cbx-ui-shell` 依赖 `cbx-daemon` 仅用于共享启动/重启/CLI 分类路径（`launch`、`daemon` 模块），不包含任何 GPU 依赖反向流入 `cbx-daemon`。

---

## 4. 22-Crate 严格 DAG

工作区精确成员（由 `crates/cbx-model/tests/axioms/dag.rs` 强制，不得多、不得少、不得残留旧目录）：

1. `crates/cbx-model`
2. `crates/platform/cbx-platform-shared`
3. `crates/platform/cbx-platform-win`
4. `crates/platform/cbx-platform-macos`
5. `crates/platform/cbx-platform-linux`
6. `crates/platform/cbx-platform`
7. `crates/cbx-storage`
8. `crates/cbx-ocr`
9. `crates/cbx-updater`
10. `crates/cbx-sync`
11. `crates/cbx-engine`
12. `crates/cbx-shell-fsm`
13. `crates/cbx-ipc`
14. `crates/cbx-ui-primitives`
15. `crates/cbx-ui-core`
16. `crates/cbx-ui-vault`
17. `crates/cbx-ui-history`
18. `crates/cbx-ui-settings`
19. `crates/cbx-ui-shell`
20. `crates/cbx-runtime`
21. `crates/cbx-daemon`
22. `crates/cbx-app`

### 4.1 允许的内部依赖边（公理白名单）

| Crate | 允许的内部依赖（全量依赖并集） | 说明 |
| :--- | :--- | :--- |
| `cbx-model` | 无 | 零内部依赖 |
| `cbx-platform-shared` | `cbx-model` | 跨端契约与共享算法 |
| `cbx-platform-win` / `cbx-platform-macos` / `cbx-platform-linux` | `cbx-model`、`cbx-platform-shared` | 三端互不依赖 |
| `cbx-platform` | 无条件：`cbx-model`、`cbx-platform-shared`；条件（`cfg(target_os)`）：三个 OS 包 | 全仓唯一条件链接 OS 包的门面 |
| `cbx-storage` | `cbx-model` | |
| `cbx-ocr` | `cbx-model` | `network` feature 仅启用 `ureq` |
| `cbx-shell-fsm` | `cbx-model` | 纯函数 |
| `cbx-ipc` | `cbx-model` | 线协议 |
| `cbx-ui-primitives` | `cbx-model` | |
| `cbx-updater` | `cbx-model`、`cbx-platform-shared` | `network` feature 仅启用 `ureq` |
| `cbx-sync` | `cbx-model`、`cbx-storage` | |
| `cbx-engine` | `cbx-model`、`cbx-storage`、可选 `cbx-sync`（`sync` feature） | 默认启用 `sync`；守护进程用 `default-features = false` 关闭 |
| `cbx-ui-core` | `cbx-model`、`cbx-platform-shared`、`cbx-runtime`、`cbx-shell-fsm`、`cbx-sync`、`cbx-ui-primitives` | |
| `cbx-ui-vault` | `cbx-model`、`cbx-runtime`、`cbx-storage`、`cbx-ui-core`、`cbx-ui-primitives` | |
| `cbx-ui-history` | `cbx-engine`、`cbx-model`、`cbx-platform`、`cbx-platform-shared`、`cbx-runtime`、`cbx-shell-fsm`、`cbx-storage`、`cbx-ui-core`、`cbx-ui-primitives`、`cbx-ui-vault` | |
| `cbx-ui-settings` | `cbx-engine`、`cbx-model`、`cbx-ocr`、`cbx-platform`、`cbx-platform-shared`、`cbx-runtime`、`cbx-storage`、`cbx-sync`、`cbx-ui-core`、`cbx-ui-primitives` | |
| `cbx-ui-shell` | `cbx-daemon`、`cbx-engine`、`cbx-model`、`cbx-platform`、`cbx-platform-shared`、`cbx-runtime`、`cbx-shell-fsm`、`cbx-storage`、`cbx-sync`、`cbx-updater`、`cbx-ui-core`、`cbx-ui-history`、`cbx-ui-primitives`、`cbx-ui-settings`、`cbx-ui-vault` | |
| `cbx-runtime` | `cbx-model`、`cbx-platform`、`cbx-platform-shared`、`cbx-storage`、`cbx-ocr`、`cbx-updater`、`cbx-sync`（可选）、`cbx-engine`、`cbx-shell-fsm`、`cbx-ipc`、`cbx-ui-primitives`（可选） | `gui` 默认开启并启用 gpui/image/network/engine-sync |
| `cbx-daemon` | `cbx-model`、`cbx-platform`、`cbx-platform-shared`、`cbx-ocr`、`cbx-updater`、`cbx-engine`、`cbx-shell-fsm`、`cbx-ipc`、`cbx-runtime` | 九个依赖全部为 `cbx-*` 内部 crate；禁止 GPUI/UI/sync/image/rusqlite/mimalloc/raw-window-handle |
| `cbx-app` | `cbx-platform`、`cbx-daemon`、`cbx-ui-shell`（仅在 `gui` feature 下） | 精确等于这三项；`cbx-ui-shell` 为 optional |

### 4.2 依赖形态图

```text
cbx-model (SSOT)
  ├─ cbx-platform-shared ──┬─ cbx-platform-win ────┐
  │                        ├─ cbx-platform-macos ──┼─ cbx-platform ──┐
  │                        └─ cbx-platform-linux ──┘                 │
  ├─ cbx-storage ──┬─ cbx-sync ──────────────────────────────────────┤
  │                └─ cbx-engine (opt cbx-sync) ─────────────────────┤
  ├─ cbx-ocr (network) ──────────────────────────────────────────────┤
  ├─ cbx-updater (network) ── cbx-platform-shared ───────────────────┤
  ├─ cbx-shell-fsm ──────────────────────────────────────────────────┤
  ├─ cbx-ipc ────────────────────────────────────────────────────────┤
  ├─ cbx-ui-primitives ──────────────────────────────────────────────┤
  └─ cbx-runtime (gui: cbx-sync, cbx-ui-primitives, gpui, image) ────┤
                                                                    ├─ cbx-daemon ──┐
                                                                    ├─ cbx-ui-core ─┤
                                                                    ├─ cbx-ui-vault ┤
                                                                    ├─ cbx-ui-history ─┤
                                                                    ├─ cbx-ui-settings ─┤
                                                                    └─ cbx-ui-shell ───┤
                                                                                       └─ cbx-app
```

> 上图为方向简图，权威边以 §4.1 与 `crates/cbx-model/tests/axioms/dag.rs` 为准；严禁反向、越层或循环依赖。

---

## 5. 关键运行时序列

### 5.1 启动序列

1. **二进制入口**：`clipboardx` 的 `main` 安装 `PlatformAllocator` 并调用 `cbx_ui_shell::startup::run_ui_binary`；`clipboardx-daemon` 直接调用 `cbx_daemon::daemon::launch::run_daemon_binary`。
2. **无锁早期查询**：`startup_args` 在获取单实例锁前处理 `--native-ocr-worker`、`--help`/`--version`、`--diagnose`（`diagnose::collect_diagnostic_report` → `format_diagnostic_markdown`），打印后退出。
3. **早期 CLI 模式**（`dispatch_early_cli_modes`）：`--ui-worker`、`--check-update-once`、`--sync-webdav-once`、`--install-gnome-extension`、`--daemon-smoke-test`、`--smoke-test` 在单实例锁之前分流。
4. **更新 helper 与单实例**：`handle_updater_cli_args` 处理内部更新 helper 参数；`parse_cli_paste_slot_or_report` 校验 `--paste-slot`；`acquire_or_wake` 获取单实例锁，已有实例时发送唤醒信号并退出；锁 I/O 失败则 fail-closed 退出。
5. **路径与迁移**：`AppPaths::reconcile_startup_migration_and_resolve` 先执行 `storage-location.toml` 中待处理迁移（含 sentinel/回滚），再按优先级解析当前数据目录。
6. **日志与更新会话**：按角色初始化 `DiskBoundedRollingLog`；`begin_startup_session` 获取 `update-session.lock`，`mark_opening_data` 标记数据库打开边界。
7. **进程拓扑选择**：
   - 若平台偏好临时 UI worker 且同级 `clipboardx-daemon` 存在：前台二进制把参数转交守护进程并退出；守护进程调用 `run_thin_daemon`，按需拉起 `clipboardx --ui-worker`（非 `--minimized` 启动时立即拉起，否则等热键/唤醒事件）。
   - Windows 或 `CLIPBOARDX_SINGLE_PROCESS=1`：当前进程直接调用 `AppRuntime::bootstrap_with_paths`，构建 GPUI 事件循环并启动 `ShellController`。
8. **运行时引导（`AppRuntime::bootstrap_with_platform`）**：创建运行目录 → 读取配置并归一化旧字段 → 通过唯一 `host/storage_worker.rs` 打开 `BlobStore`/`HistoryStore`/`VaultStore`/`OsSecretStore` 并启动单写者 `CoreEngineActor` → 配置持久化器 → OCR/剪贴板 watcher → 受管后台线程（同步/维护/更新）→ 组装 `RuntimeHost` 与 UI 桥。
9. **就绪确认**：`confirm_startup` 在 UI/守护初始化成功后清理 `.old` 备份并确认 `.app` 事务就绪；启动失败按是否已打开数据库决定回滚或保留恢复副本。

### 5.2 双二进制与 IPC v2 序列

- **传输**：父守护进程 `stdout → 子进程 stdin`（`DaemonToWorkerMsg`），子进程 `stdout → 父进程 stdin`（`WorkerToDaemonMsg`）。所有帧为 `CBX_IPC_V1:` 前缀 + JSON + `\n`；协议版本常量 `WORKER_IPC_PROTOCOL_VERSION = 2`。
- **帧读取**：`cbx_ipc::ipc::read_next_ipc_frame` 按原始字节扫描，容忍图形/输入法驱动混入的非 UTF-8 噪声，丢弃超过 `MAX_IPC_FRAME_BYTES = 32 MiB` 的帧且不切断管道，返回前 `zeroize` 临时缓冲。
- **消息分类**：
  - `WorkerToDaemonMsg::Command { req_id, command: DaemonCommand }`：必须回执 ACK；包含剪贴板写入、机密文本写入、`AutoPasteChecked`、`ReloadConfig`、暂停、忽略下次复制、`SyncBarrier`、`PrepareStandbyHandoff`、粘贴队列录制、`QuitForUpdate`、`RelaunchDaemon`。
  - `WorkerToDaemonMsg::QueryVaultDek { req_id }`：只读查询守护进程短期缓存的保险箱 DEK。
  - `WorkerToDaemonMsg::Notice { notice: DaemonNotice }`：单向通知，含 `Ready`、`AutoPaste`、`VaultAutofill`、`CacheVaultDek`、`TouchVaultActivity`、`LockVaultSession`、`PasteQueueChanged`、`QuitDaemon`。
  - `DaemonToWorkerMsg`：`Ack`、`VaultDekReply`、`VaultLocked`、`ShowPanel`、`TogglePanel`、`TogglePanelReleased`、`ToggleCompact`、`AdvancePasteQueue`、`QueueClipCaptured`、`HotkeyIssue`、`OpenSettings`、`HistoryUpdated`、`PausedChanged`、`IgnoreNextCopyChanged`、`Shutdown`。
- **握手**：worker 启动后发送 `Ready { app_version, protocol_version }`；守护进程用 `worker_ready_matches_daemon` 校验应用版本与协议版本一致后，才允许回收 `.old`/`.cbx-prev` 更新备份。
- **驳回与代际**：`ipc_dispatch::dispatch_worker_message` 对已退休 worker（`!is_current`）直接返回，不执行状态变更、不回 ACK。
- **背压与不确定状态**：双侧均有有界写队列与专用 writer 线程；写等待超时或 ACK 超时返回 `AckUncertain`，避免顺序粘贴队列重复执行；队列短暂满按背压有限重试，不因瞬时满队列退休健康 worker。
- **待机交接**：macOS 等支持原生胶囊的平台在 UI worker 热驻留结束前发送 `PrepareStandbyHandoff`，守护进程先显示/定位原生胶囊并 ACK，worker 随后退出，保持零闪烁。

### 5.3 剪贴板捕获序列

1. 平台后端（Windows `AddClipboardFormatListener`、macOS `NSPasteboard.changeCount`、Linux X11 selection / Wayland data-control / Portal 等）事件进入 `cbx-platform-shared` 的 `NativeChangeProcessor`，经 `CaptureGate`、`SelfWriteSuppressor`、`ClipboardSequenceTracker` 完成自写抑制、序列防回环与隐私标记判定。
2. 形成 `CapturedClipboardEvent` 后，`start_background_clipboard_watcher` 在 `handle_captured_clipboard_event` 中做：跳过规则（隐私/黑名单/正则/密码管理器）、`ClipboardCoalescer` 突发合并、连续粘贴队列录制、图像入队 OCR、工作集裁剪。
3. 通过 `CoreEngineActor` 串行入库：写 `HistoryStore`（含 `item_formats`、`sync_oplog`）、更新 `HotIndex`、重建并发布 `ArcSwap<RenderSnapshot>`，同时推进 `revision` 触发 UI 唤醒。
4. 守护进程模式下，`HistoryMutated` 经事件循环派发；新捕获若命中顺序粘贴队列，可向 UI worker 推送 `QueueClipCaptured` / `AdvancePasteQueue`。

### 5.4 粘贴与自动填充序列

1. UI 触发粘贴/快速粘贴槽位/顺序粘贴队列/保险箱自动填充；双进程模式下通过 `WorkerIpcClient` 发送 `AutoPasteChecked`、`WriteClipboardBatch`、`VaultAutofill` 等命令/通知，由守护进程执行实际 OS 操作；单进程模式由 `AppRuntime`/`PasteExecutor` 直接执行。
2. `PasteExecutor` 选择路由：持有前景窗口令牌时校验目标；无令牌但平台支持合成输入时走 `TokenlessDirect`；否则降级为仅复制并诚实提示。
3. 注入前流程：`verify_foreground_active` 复核目标仍在前台且非提权窗口 → 等待修饰键释放 → 写入剪贴板批次（含隐私标记/RAII 还原守卫）→ 合成粘贴快捷键 → 记录使用与顺序队列推进。
4. 机密写入：`ConfidentialClipboardScrubber` 在 30 秒窗口后触发擦除/还原；`WriteConfidentialText` 与自动填充凭据必须走向 `write_confidential_text` 通道，禁止无标记写入。
5. 顺序粘贴队列仅在写入与 `Ack` 成功并复核队首后推进游标；失败保留重试位置。

### 5.5 E2EE WebDAV 同步序列

1. 同步凭据由 `SyncCredentialsStore` 从 `OsSecretStore`（或 `.sync_credentials.enc`）读取，绝不落 `config.toml`。
2. `--sync-webdav-once` / 后台定时同步调用 `run_webdav_sync_once_headless`：先获取 `webdav_sync.lock` 进程锁，加载 `webdav_sync_cache.json`（schema 版本 + scope hash 校验），构造 `WebDavTransport`（HTTPS-only + SSRF 防护）与 `SyncRuntimeCache`。
3. `E2eeSyncCoordinator::sync_once_cached` 驱动显式阶段机：
   - **Prepare**：本地快照 `sync_oplog`、水位、CAS Blob 引用；
   - **Network**：引导/校验 `repo_meta.json` 与 `key_check.cxs` → 推送本地增量批次与 Blob → 下载 peer 节点清单与缺失 Blob → 按 HLC 因果序应用远端事件；必要时一次性 `Rescan`；
   - **Commit**：原子提交本地变更与水位，避免回环 `sync_oplog`。
4. 结果写入 `webdav_sync_status.json`；凭据缓存/派生密钥写入受保护存储；失败与限流（`Retry-After`）保留上次成功信息并暴露给 UI。
5. 守护进程为保持零 TLS 闭包，通过 `run_daemon_sync_once_subprocess` 启动同级 UI 二进制 `--sync-webdav-once`，解析 `pulled=` 与 `retry_after=` 输出回传事件循环。
6. 局域网扫码秒传独立于 WebDAV：`LanDropServer` 按需绑定随机端口 + 一次性 Token，生成二维码，不常驻监听。

### 5.6 自更新序列

1. 后台更新检查由守护进程调度器在 UI worker 空闲时以子进程 `--check-update-once` 执行（单进程下由维护线程执行）；读取配置使用 `load_existing_readonly_for_os`，缺失/损坏即 fail-closed，不发网络请求、不落盘。
2. `GitHubUpdateClient` 获取 `clipboardx-manifest.json`，校验：schema v2、`manifest_signature_hex` 对顶层元数据与全部资产字段的 Ed25519 签名、资产 Ed25519 签名、SHA-256、HTTPS URL、SemVer 与 `UpdateChannel` 一致性（`Stable` 不得发布 prerelease）。
3. 下载/暂存到 `updates/`，受 `MAX_UPDATE_ARCHIVE_BYTES`/`MAX_EXTRACTED_BINARY_BYTES` 与路径穿越/符号链接闸门约束；`verify_staged_file` 流式校验。
4. `apply_staged_update` 返回 `UpdateApplyOutcome`：
   - `AtomicBinarySwap` / `LinuxAppImageSwap` / `LinuxDualBinaryTarSwap` → 原地原子替换并返回 `SwappedPendingExitRelaunch`；
   - `MacOsAppBundleTransaction` → 交接独立 helper（`--install-macos-update`，`HandoffToHelper`）；
   - `ExternalManual` → 打开释放页并返回 `OpenedExternalDownload`。
5. 宿主进程按顺序释放 `startup_guard`、`log_guard`、`instance_guard` 后调用 `relaunch_if_requested`，剥离 `.cbx-prev` 后缀并恢复 Clean-Room 环境拉起继任进程。
6. 启动健康：`UpdateStartupGuard` 以 60 秒窗口等待新版本确认；打开数据库前失败可回滚，打开后失败保留恢复副本并写入 `update-recovery.json` 一次性通知。

---

## 6. 三端隔离与故障域地图

### 6.1 三层同异分离

1. **`cbx-model`**：纯端口领域模型与 SSOT，零 `target_os`、零内部依赖。
2. **`cbx-platform-shared`**：8 大后端 Trait + 跨端共享算法；`window_identity` 承载 `NativeWindowHandle`、`KeyInjectionKind`、`wayland_window_app_id()`；门面 `lib.rs` 仅显式导出。
3. **OS 隔离包**：
   - 每包 `src/ffi/` 是同端唯一底层 FFI 层，禁止反向引用能力模块；
   - 8 个能力故障域为物理独立单文件，禁止兄弟文件横向 `use`；
   - Linux 额外按 `common/`、`x11/`、`wayland/` 分组，组间禁止互引。

### 6.2 故障域 → 唯一落刀文件

| 故障域 | Windows（`crates/platform/cbx-platform-win/src/`） | macOS（`crates/platform/cbx-platform-macos/src/`） | Linux（`crates/platform/cbx-platform-linux/src/`） |
| :--- | :--- | :--- | :--- |
| clipboard | `clipboard.rs`（FFI：`ffi/win32_clip.rs` 等） | `clipboard.rs`（FFI：`ffi/pasteboard.rs` 等） | `x11/clipboard.rs`、`wayland/clipboard.rs`（FFI：`ffi/x11_clipboard.rs`、`ffi/x11_incr.rs`、`ffi/wayland_data_control.rs`、`ffi/portal_clipboard.rs` 等） |
| desktop | `desktop.rs` | `desktop.rs`（FFI：`ffi/daemon_host.rs`、`ffi/capsule.rs`） | `common/desktop.rs` |
| display | `display.rs` | `display.rs`（FFI：`ffi/cocoa_display.rs`） | `common/display.rs`（FFI：`ffi/x11_pixel_sampler.rs`、`ffi/x11.rs`） |
| drag | `drag.rs`（FFI：`ffi/ole_data_object.rs`、`ffi/ole.rs`） | `drag.rs` | `x11/drag.rs`、`wayland/input_drag.rs` |
| focus | `focus.rs` | `focus.rs`（FFI：`ffi/ax_cg.rs`） | `x11/focus.rs`、`wayland/window.rs`（焦点/窗口） |
| input | `input.rs`（`input_hook_engine.rs`、`input_win_hotkey.rs`、`ffi/kbd_hook.rs`） | `input.rs`（FFI：`ffi/ax_cg.rs`） | `x11/input.rs`、`wayland/input_drag.rs`（FFI：`ffi/eis.rs`、`ffi/eis_wire.rs`、`ffi/portal.rs` 等） |
| system | `system.rs`（FFI：`ffi/audio.rs`、WinRT OCR） | `system.rs`（FFI：`ffi/vision_sec.rs`、`ffi/memory.rs`） | `common/system.rs`（FFI：`ffi/dbus.rs`、`ffi/gnome_bridge.rs`、`ffi/gnome_extension.rs` 等） |
| window | `window.rs`（FFI：`ffi/win32_hwnd.rs`、`ffi/layered_curtain.rs`、`ffi/popup_hwnd.rs`） | `window.rs`（FFI：`ffi/appkit.rs`、`ffi/objc.rs`、`ffi/objc_abi.rs`） | `x11/window.rs`、`wayland/window.rs`（FFI：`ffi/wl_cli.rs` 等） |

> 单点排障逐现象映射与验收证据分级见 [platform-isolation.md](../subsystems/platform-isolation.md)；维护排障命令见 [maintenance-manual.md](maintenance-manual.md)。

---

## 7. 安全、隐私与错误模型

| 维度 | 规则 | 强制/锚点 |
| :--- | :--- | :--- |
| `unsafe` 隔离 | 仅三个 OS 平台包可 `unsafe`，每块附 `// SAFETY:`；其余 19 个 crate 声明 `#![forbid(unsafe_code)]`；OS 包不得引入 `dbus-send` 子进程 | `crates/cbx-model/tests/axioms/platform.rs` |
| 零 `target_os` 泄漏 | 非平台 crate 零 `target_os`/`cfg(unix|windows)`；业务/UI 层禁止 `.is_wayland()`/`.is_x11()`/`OsKind::` 隐式分支 | 同上 |
| 缓冲与线程纪律 | 禁止常量 `.chunks_exact(N)`（用 `as_chunks::<N>()` 或明确边界）；禁止丢弃线程创建错误与 UI 关键写操作 `let _ =` 吞错 | `crates/cbx-model/tests/axioms/hygiene.rs` |
| 密钥与明文 | 密钥字节用 `zeroize::Zeroizing<...>`；IPC 机密字符串用 `ZeroizedString`（`Debug` 脱敏）；保险箱访问只经 `VaultSessionGate`；日志/诊断脱敏用户主目录为 `<HOME>`，禁止输出剪贴板明文、账号、密码、窗口标题 | `crates/cbx-model/tests/axioms/privacy.rs`、`crates/cbx-runtime/src/logging.rs` |
| 剪贴板隐私 | 隐私标记 Fail-Closed（缺失/不可读即视为机密）；机密写入原子发射平台标记；`ClipboardRestoreGuard` RAII 还原；`ConfidentialClipboardScrubber` 30s 擦除；展示层 `LayeredPreviewRedactor` 局部打码 | `crates/platform/cbx-platform-shared/src/clipboard/`、`crates/cbx-engine/src/redaction.rs` |
| 持久化 Fail-Closed | 配置/指针/数据库版本损坏或高于支持版本必须返回明确错误，不静默重建/覆盖；`schema_meta` 未来版本拒绝；迁移哨兵阻止挂载半成品；CAS 删除持 `.gc.lock` 与 pending 宽限 | `crates/cbx-storage/src/migrations.rs`、`crates/cbx-engine/src/storage_migration.rs`、`crates/cbx-storage/src/crypto.rs` |
| 网络与更新 | WebDAV/清单/插件下载强制 HTTPS（私有回环仅测试例外），拒绝 302 跟随与 SSRF；Ed25519 + SHA-256 双校验；解压前清单闸门拦截路径穿越/符号链接/炸弹；可执行位掩码 `0o0777` | `crates/cbx-sync/src/webdav.rs`、`crates/cbx-updater`、`crates/cbx-ocr/src/archive_gate.rs` |
| IPC 边界 | 32 MiB 帧上限；抗非 UTF-8 噪声；不调用 `.read_line()`；退休 worker 命令不执行；结算 ACK 与不确定状态显式区分 | `crates/cbx-ipc/src/ipc.rs`、`crates/cbx-daemon/src/daemon/ipc_dispatch.rs`、`crates/cbx-runtime/src/daemon/worker_bridge.rs` |
| 错误契约 | 统一 `ClipboardXError` 包装 `StorageError`/`PlatformError`/`OcrError`/`ArchiveError`/`UpdaterError`/`Config`/`Validation`；带诊断信息的变体统一使用 `ErrorDetail { ErrorCode, message }`；不得新增裸 `String` 载荷变体 | `crates/cbx-model/src/error.rs`、`crates/cbx-model/tests/axioms/refactor_guardrails.rs` |

---

## 8. 兼容性、标准与测试交叉链接

| 文档 | 内容 |
| :--- | :--- |
| [外部兼容性矩阵](compatibility-matrix.md) | 冻结的磁盘格式、线协议、CLI 与用户可见行为，以及金样夹具/测试锚点 |
| [协议与标准核验台账](standards-verification.md) | 平台 API、线协议、密码学与文件格式标准的官方来源核验状态 |
| [测试报告](test-report.md) | 测试层级、覆盖率与最终门禁结果（Task 10 收口） |
| [工程代码规范与强验收门禁](../code-standards.md) | 红绿验收、全仓门禁、跨目标 clippy、未真机实测声明、发布纪律 |
| [子系统契约索引](../subsystems/README.md) | [platform-isolation.md](../subsystems/platform-isolation.md)、[storage-and-sync.md](../subsystems/storage-and-sync.md)、[runtime-ipc-and-updater.md](../subsystems/runtime-ipc-and-updater.md)、[shell-and-interaction.md](../subsystems/shell-and-interaction.md)、[gpui-reentrancy-boundaries.md](../subsystems/gpui-reentrancy-boundaries.md) |
| [扩展指南](extension-guide.md) | 新增能力/故障域/UI 特性/IPC/迁移/同步/OCR/更新通道的步骤与公理更新规则 |
| [维护与排障手册](maintenance-manual.md) | 症状→唯一落刀文件矩阵、诊断命令、迁移恢复、更新回滚、构建测试发布清单 |

**权威公理命令**：

```powershell
cargo test -p cbx-model --test architecture_axioms
```

**验证边界声明**：自动化门禁、无头测试与静态跨目标 clippy 不等同于真机实测；任何未在真实 macOS/Linux 桌面会话验证的行为（Wayland 合成器交互、macOS 原生窗口/辅助功能权限、托盘/原生胶囊等）必须如实标注“未真机实测”。
