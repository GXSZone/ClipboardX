# ClipboardX 工程规范与架构宪章 (`AGENTS.md`)

> ClipboardX 仓库工程规范与架构契约。

## 0. 规范索引

- **改动代码前先读**：[LESSONS.md](LESSONS.md)（机器门禁速查表与实战踩坑库；同类问题不同日期命中 ≥3 次晋升为机器门禁）。

| 范围 | 对应文档 |
| :--- | :--- |
| `crates/platform/**`、跨端剪贴板/隐私/热键/窗口/托盘/拖拽与三端排障 | [docs/subsystems/platform-isolation.md](docs/subsystems/platform-isolation.md) |
| `cbx-storage`、`cbx-engine`、`cbx-sync`、`cbx-ipc`、`cbx-runtime`、`cbx-daemon`、`cbx-updater`、`cbx-ocr` | [docs/subsystems/data-and-runtime.md](docs/subsystems/data-and-runtime.md) |
| 提交验收、多 Agent 协作、发版与外部社区 PR 审查 | [docs/subsystems/engineering-workflow.md](docs/subsystems/engineering-workflow.md) |

---

## 1. 产品定位

- **目标平台**：Windows / macOS / Linux（Windows 与 macOS 体验优先；Linux X11 全功能支持，Wayland 原生协议优先 + 优雅降级）。
- **核心原则**：纯离线单机、MIT 开源、极速无感直贴、开放历史存储与加密密码保险箱解耦、系统原生 + 按需插件化 OCR、零后台遥测。

---

## 2. 分层 Crate 架构与严格 DAG

```text
crates/
├── cbx-domain/                   # [SSOT][forbid(unsafe)] 领域模型、ThemeTokens、AppConfig、PlatformCapabilities、多屏几何、窗口角色注册表、事件与错误
├── cbx-config/                   # [forbid(unsafe)] 声明式 CliSpec、AppPaths 目录解析与存储位置迁移、ConfigStore、原子文件写入、i18n 与 `t!`
├── cbx-content/                  # [forbid(unsafe)] 纯函数内容分析：子类型探测、颜色/URL/时间戳/JWT/Base64/语法解析、语义与敏感识别、分层脱敏、文本清洗与变换、分词、拼音、解析隔离舱
├── platform/                     # 三层同异分离平台子系统（保留 crates/platform/** 路径对齐三端 CI）
│   ├── cbx-platform-shared/      # [forbid(unsafe)] 8 大正交后端 Trait + 跨端 100% 共享算法（防回环、多屏几何、热键 FSM、拖放编解码、单实例锁、隐私标记）
│   ├── cbx-platform-win/         # [unsafe 隔离区] 共享唯一 src/ffi/ + 8 个零互调故障域模块（单文件或同名目录）：{clipboard,desktop,display,drag,focus,input,system,window}
│   ├── cbx-platform-macos/       # [unsafe 隔离区] 共享唯一 src/ffi/ + 8 个零互调故障域模块（单文件或同名目录）：{clipboard,desktop,display,drag,focus,input,system,window}
│   ├── cbx-platform-linux/       # [unsafe 隔离区] 共享唯一 src/ffi/(dlopen X11 + 纯 Rust zbus，零 dbus-send) + common/ + x11/ + wayland/
│   └── cbx-platform/             # [forbid(unsafe)] 纯安全统一门面：按 cfg(target_os) 条件链接单个 OS 包并编排跨能力协同（PlatformBundle）
├── cbx-storage/                  # [forbid(unsafe)] 合并 SQLite + CAS Blob 持久化、密钥派生与 Ditto 流式迁移
├── cbx-ocr/                      # [forbid(unsafe)] 纯安全异步 OCR 调度（零 target_os、插件验签、有界解压与子进程池）
├── cbx-updater/                  # [forbid(unsafe)] Ed25519 验签 + 流式 SHA-256 校验更新器（零 target_os）
├── cbx-sync/                     # [forbid(unsafe)] 按需零常驻端口局域网扫码秒传 + 客户端 E2EE WebDAV 增量 sync_oplog 同步（零 target_os）
├── cbx-engine/                   # [forbid(unsafe)] SoA 热索引 + 多维检索 + 单写者 CoreEngineActor 发布 ArcSwap 快照
├── cbx-shell-fsm/                # [forbid(unsafe)] 纯函数窗口外壳状态机与确定性键盘焦点栈（零 UI 依赖）
├── cbx-ipc/                      # [forbid(unsafe)] 双进程 IPC v2 线协议、帧编解码与 32 MiB 有界抗非 UTF-8 帧读取
├── cbx-ui-primitives/            # [forbid(unsafe)] 瘦身 gpui-kit 视觉原语、色阶缓存、精选本地 SVG、物理弹簧与统一 UiScale
├── cbx-ui-core/                  # [forbid(unsafe)] 跨视图契约、能力端口、单 FocusDriver、GPUI 平台桥与共享格式化
├── cbx-ui-vault/                 # [forbid(unsafe)] 保险箱视图状态与凭据面板
├── cbx-ui-history/               # [forbid(unsafe)] 历史面板、预览缓存与批量操作
├── cbx-ui-settings/              # [forbid(unsafe)] 九页设置中心与能力感测表单
├── cbx-ui-shell/                 # [forbid(unsafe)] ShellController、EffectExecutor、胶囊/托盘/预览/贴纸、startup 入口编排与 smoke 验证
├── cbx-runtime/                  # [forbid(unsafe)] 非 UI 运行时（AppRuntime、受管线程、storage_worker、logging、diagnose、gui 门控 cli_ops）
├── cbx-daemon/                   # [forbid(unsafe)] 零 GPU 薄守护宿主、CLI 模式识别、启动/重启/冒烟与 worker IPC 分发（零 GPUI/UI）
└── cbx-app/                      # [forbid(unsafe)] 极薄组合根：src 仅 main.rs + daemon_main.rs（`clipboardx` 与 `clipboardx-daemon`），零业务实现、零 rusqlite、零 target_os
```

**严格 DAG 依赖边（严禁反向、越层或循环依赖）**：
- `cbx-domain`：零内部依赖。
- `cbx-config`、`cbx-content`、`cbx-platform-shared`、`cbx-ocr`、`cbx-shell-fsm`、`cbx-ui-primitives`：仅依赖 `cbx-domain`。
- `cbx-ipc`：仅依赖 `cbx-domain`、`cbx-config`、`cbx-shell-fsm`（宿主端口与跨边界数据类型）。
- `cbx-storage`：仅依赖 `cbx-domain` + `cbx-config`。
- `cbx-platform-{win,macos,linux}`：仅依赖 `cbx-domain` + `cbx-platform-shared`，**三端互不依赖**；包内各故障域模块仅允许依赖本包 `ffi/` 与 `cbx-platform-shared`，**严禁兄弟故障域横向互相 `use`**。
- `cbx-platform`：全仓唯一按 `[target.'cfg(target_os = "...")'.dependencies]` 条件链接对应 OS 包的纯安全门面。
- `cbx-updater`：仅依赖 `cbx-domain` + `cbx-platform-shared`。
- `cbx-sync`：仅依赖 `cbx-domain`、`cbx-config`、`cbx-storage`。
- `cbx-engine`：仅依赖 `cbx-domain`、`cbx-config`、`cbx-content`、`cbx-storage`（及可选 `cbx-sync`）。
- `cbx-ui-core`：依赖 `cbx-domain`、`cbx-config`、`cbx-platform-shared`、`cbx-runtime`、`cbx-shell-fsm`、`cbx-sync`、`cbx-ui-primitives`。
- `cbx-ui-vault`：依赖 `cbx-domain`、`cbx-config`、`cbx-runtime`、`cbx-storage`、`cbx-ui-core`、`cbx-ui-primitives`。
- `cbx-ui-history`：依赖 `cbx-config`、`cbx-content`、`cbx-ipc`、`cbx-engine`、`cbx-domain`、`cbx-platform`、`cbx-platform-shared`、`cbx-runtime`、`cbx-shell-fsm`、`cbx-storage`、`cbx-ui-core`、`cbx-ui-primitives`、`cbx-ui-vault`。
- `cbx-ui-settings`：依赖 `cbx-config`、`cbx-content`、`cbx-ipc`、`cbx-engine`、`cbx-domain`、`cbx-ocr`、`cbx-platform`、`cbx-platform-shared`、`cbx-runtime`、`cbx-storage`、`cbx-sync`、`cbx-ui-core`、`cbx-ui-primitives`。
- `cbx-ui-shell`：依赖 `cbx-config`、`cbx-content`、`cbx-ipc`、`cbx-daemon`、`cbx-engine`、`cbx-domain`、`cbx-platform`、`cbx-platform-shared`、`cbx-runtime`、`cbx-shell-fsm`、`cbx-storage`、`cbx-sync`、`cbx-ui-core`、`cbx-ui-history`、`cbx-ui-primitives`、`cbx-ui-settings`、`cbx-ui-vault`、`cbx-updater`。
- `cbx-runtime`：依赖 `cbx-domain`、`cbx-config`、`cbx-content`、`cbx-platform`、`cbx-platform-shared`、`cbx-storage`、`cbx-ocr`、`cbx-updater`、`cbx-sync`（可选）、`cbx-engine`、`cbx-shell-fsm`、`cbx-ipc`、`cbx-ui-primitives`（可选）；GPUI/UI/sync/image 依赖全部锁在可选 `gui` feature 之后。
- `cbx-daemon`：依赖 `cbx-domain`、`cbx-config`、`cbx-platform`、`cbx-platform-shared`、`cbx-ocr`、`cbx-updater`、`cbx-engine`、`cbx-shell-fsm`、`cbx-ipc`、`cbx-runtime`；严禁依赖 `gpui-kit`、任何 UI crate、`cbx-sync`、`raw-window-handle` 或 `mimalloc`。
- `cbx-app`：仅依赖 `cbx-platform`、`cbx-daemon` 与 `gui` feature 门控的可选 `cbx-ui-shell`；严禁直接依赖 `gpui-kit`、其他 UI crate、`cbx-runtime`、`rusqlite` 或任何 OS 实现包；`clipboardx-daemon` 以 `--no-default-features` 编译时闭包零 GPUI/UI/GPU 依赖。

**单点排障铁律**：Windows / macOS / Linux 任一平台故障只在对应 `cbx-platform-{win,macos,linux}` 唯一的故障域模块内修复，绝不波及同包兄弟故障域、核心业务与其他两端（详表见 [docs/subsystems/platform-isolation.md](docs/subsystems/platform-isolation.md)）。

---

## 3. 工程原则与 SSOT

1. **SSOT 唯一定义**：`FilterTab`、`SmartSubtype`、`SettingsTab`、`ShortcutAction`、`ThemeTokens`、`AppConfig`、`PlatformCapabilities`、多屏几何与窗口角色唯一定义在 `cbx-domain`。
2. **三层同异分离与高内聚**：跨端共性算法沉入 `cbx-platform-shared`；同端共享底层 FFI 沉入唯一的 `src/ffi/`；各故障域能力物理隔离在独立模块（单文件或同名目录）且禁止横向互调；源码注释统一使用简洁英文描述职责与设计意图，严禁出现过程性阶段或方案代号。
3. **一步到位重构**：破坏式替换旧类型与旧字段，严禁保留过渡 shim、转发重导出、废弃别名或死代码；读取旧版本磁盘格式（配置、数据库、指针文件）的兼容代码只允许放在带版本号的迁移模块中。
4. **务实瘦身依赖**：瘦身使用 `gpui-kit = { version = "0.13.0", default-features = false, features = ["gpui-pre", "component", "x11"] }`，D-Bus 栈（`ksni` / `zbus`）强制 `default-features = false` + `async-io`（零 `tokio`、零外部 `dbus-send` 子进程），保留 `regex`；全局分配器按平台由内存与吞吐对比测试决定（当前三端均为系统分配器，Linux 在 `main` 中经 `configure_process_allocator` 设置 `M_ARENA_MAX=2`），严禁引入 `enigo` / `syntect` / `gpui-kit-assets` / `tracing-appender` / `reqwest` / `tokio` / `clipboard-rs` / `clipboard-win` / `arboard`。
5. **文档边界**：仓库仅保留 `README.md`、`README.zh-CN.md`、`CHANGELOG.md`、`LICENSE-MIT`、`AGENTS.md`、`CLAUDE.md`、`LESSONS.md` 及 `docs/subsystems/` 下 3 份子系统契约；严禁提交过程草稿、一次性测试报告或冗余文档。

---

## 4. 代码质量门禁（Rust 2024）

- **工具链与 Lint**：`edition = "2024"`、`rust-version = "1.94"`；生产代码严禁 `unwrap` / `expect` / `panic` / `todo` / `unimplemented` 与任何 `#[allow(clippy::*)]`。
- **内存与隐私安全**：全仓仅 `crates/platform/cbx-platform-{win,macos,linux}` 允许 `unsafe` 且每块必附 `// SAFETY:`，其余 21 个 Crate 强制 `#![forbid(unsafe_code)]`；密钥字节统一用 `zeroize::Zeroizing<...>`，剪贴板写回/还原用 RAII Guard；`tracing` 日志严禁输出剪贴板明文、账号、密码或窗口标题。
- **提交前强门禁**：
  ```powershell
  cargo fmt --all -- --check
  cargo check --workspace --all-targets
  cargo clippy --workspace --all-targets -- -D warnings
  cargo clippy -p cbx-app --bin clipboardx-daemon --no-default-features -- -D warnings
  cargo test --workspace
  ```
  由 `crates/cbx-domain/tests/architecture_axioms.rs` 自动校验精确 Crate 集合与 DAG 依赖边、`cbx-app/src` 仅保留 `main.rs` + `daemon_main.rs` 薄入口、同包兄弟故障域模块零横向引用、`unsafe` 隔离、非平台零 `target_os`、Linux 零 `dbus-send`、全仓零 `#[allow(clippy::*)]`、禁用常量 `chunks_exact(N)`、禁止丢弃线程创建错误与 UI 关键写操作 `let _ =` 吞错、瘦身依赖、UI 零 `rusqlite`、单文件 1,500 行棘轮（超限须登记 `LINE_BUDGET_EXCEPTIONS` 上限且只降不升）、中英文键对称及治理文档完整性。
- **测试组织**：单元测试内联于源码底部 `#[cfg(test)] mod tests`；集成/属性/契约测试置于各 crate 的 `tests/` 目录。
