# ClipboardX 工程规范与架构宪章 (`AGENTS.md`)

> 本文件为 ClipboardX 仓库的最高工程与架构契约。所有开发、重构、测试与代码审查必须严格遵守。

## 0. 开工必读与规范索引

- **改动代码前必须先读**：[LESSONS.md](LESSONS.md)（按日期计次演进的实战踩坑库；同一问题出现 ≥3 次即晋升为机器门禁）。
- **代码规范与强验收门禁**：[docs/code-standards.md](docs/code-standards.md)（一提交一目标、故意打坏红绿验收、多 Agent worktree 防撞、Commit Body 审计留痕、Tag ≠ Release）。
- **子系统契约文档**：[docs/subsystems/README.md](docs/subsystems/README.md)（含 [11-Crate 物理隔离契约](docs/subsystems/platform-isolation.md)；改子系统边界须同提交同步更新）。
- **社区 PR 安全熔断与致谢**：[docs/contributors.md](docs/contributors.md)（Harm-First 安全预检、分级署名与人工裁决边界）。

---

## 1. 产品定位

- **目标平台**：Windows / macOS / Linux（Windows 与 macOS 体验优先；Linux X11 全功能支持，Wayland 原生协议优先 + 优雅降级）。
- **核心原则**：纯离线单机、MIT 开源、极速无感直贴、双库全量透明加密（`history.db` + `vault.db`）、系统原生 + 按需插件化 OCR、零后台遥测。

---

## 2. 11-Crate 物理隔离架构与严格 DAG

```text
crates/
├── clipboardx-model/            # [SSOT][forbid(unsafe)] 领域模型、PlatformCapabilities、ThemeTokens、AppConfig、Port Traits、错误与架构公理
├── clipboardx-platform-shared/  # [forbid(unsafe)] 6 大正交后端 Trait + 几何/窗口角色/单实例锁/隐私标记/拖放编解码/键位算法
├── clipboardx-platform-win/     # [unsafe 隔离区] Windows Win32/DWM/OLE/WH_KEYBOARD_LL
├── clipboardx-platform-macos/   # [unsafe 隔离区] macOS AppKit/CGEvent/AX/NSScreen/Security
├── clipboardx-platform-linux/   # [unsafe 隔离区] Linux X11(dlopen libX11/libXrandr/libXtst，零 enigo) + Wayland
├── clipboardx-platform/         # [forbid(unsafe)] 纯安全统一门面：按 cfg(target_os) 条件链接单个 OS crate（clipboard/hotkey/privacy/bridge/tray/startup/wakeup）
├── clipboardx-storage/          # [forbid(unsafe)] 加密持久化：SQLCipher 双库、CAS XChaCha20 Blob、策略驱动 SecretStore（零 target_os）
├── clipboardx-core/             # [forbid(unsafe)] 纯业务逻辑：内容解析(parsers)、多维检索、去重淘汰、Ditto 流式迁移、.cbx 归档
├── clipboardx-ocr/              # [forbid(unsafe)] OCR 适配器：系统原生 + 验签插件管理 + 子进程池
├── clipboardx-updater/          # [forbid(unsafe)] 三端零胶水更新闭环：Ed25519 验签、SHA-256 校验、策略探测与原子替换/回滚
└── clipboardx-app/              # [forbid(unsafe)] GPUI 桌面端：消费 PlatformCapabilities，业务/UI 层零 target_os（state/shell/history/vault/settings/theme）
```

**严格 DAG 依赖边（严禁反向、越层或循环依赖）**：
- `clipboardx-model`：零内部依赖。
- `clipboardx-storage`、`clipboardx-ocr`、`clipboardx-platform-shared`：仅依赖 `clipboardx-model`。
- `clipboardx-platform-{win,macos,linux}`：仅依赖 `clipboardx-model` + `clipboardx-platform-shared`，**三端互不依赖**。
- `clipboardx-platform`：依赖 `clipboardx-model` + `clipboardx-platform-shared`，仅通过 `[target.'cfg(...)'.dependencies]` 条件链接对应 OS crate。
- `clipboardx-updater`：仅依赖 `clipboardx-model` + `clipboardx-platform`。
- `clipboardx-core`：仅依赖 `clipboardx-model` + `clipboardx-storage`。
- `clipboardx-app`：仅依赖 `clipboardx-model`、`clipboardx-core`、`clipboardx-storage`、`clipboardx-platform`、`clipboardx-ocr`、`clipboardx-updater`（**严禁直接依赖三端 OS crate 或 `clipboardx-platform-shared`**）。

**单点排障铁律**：Windows / macOS / Linux 平台问题只在对应 `clipboardx-platform-{win,macos,linux}/src/{focus,input,window,display,drag_*,system,...}.rs` 单点修复，绝不牵动核心业务与其他两端（详表见 [docs/subsystems/platform-isolation.md](docs/subsystems/platform-isolation.md)）。

---

## 3. 工程原则与 SSOT

1. **SSOT 唯一定义**：`FilterTab`、`SmartSubtype`、`ShortcutAction`、`ThemeTokens`（延续零描边色阶体系）、`AppConfig`、`PlatformCapabilities` 与 `DomainError` 唯一定义在 `clipboardx-model`，上层一律穷尽 `match` 消费。
2. **务实抽象**：仅对多平台/多后端端口定义 Trait；单一实现直接写具体 `struct`，禁止无意义套壳。
3. **一步到位重构**：破坏式替换旧类型与旧字段，严禁保留过渡 shim、废弃别名或死代码。
4. **极简依赖**：纯算法逻辑（颜色/WCAG、URL、时间戳、Base64/JWT 等）归位 `clipboardx-core`，严禁引入 `enigo` / `reqwest` / `tokio`。

---

## 4. 代码质量门禁（Rust 2024）

- **工具链与 Lint**：`edition = "2024"`、`rust-version = "1.89"`；生产代码严禁 `unwrap` / `expect` / `panic` / `todo` / `unimplemented` 与任何 `#[allow(clippy::*)]`。
- **内存与隐私安全**：全仓仅 `crates/clipboardx-platform-{win,macos,linux}/` 允许 `unsafe` 且每块必附 `// SAFETY:`，其余 8 个 crate 强制 `#![forbid(unsafe_code)]`；密钥字节统一用 `zeroize::Zeroizing<...>`，剪贴板写回/还原用 RAII Guard；`tracing` 日志严禁输出剪贴板明文、账号、密码或窗口标题。
- **提交前强门禁**：`cargo fmt --all -- --check`、`cargo check --workspace --all-targets`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` 全绿；由 `crates/clipboardx-model/tests/architecture_axioms.rs` 自动强制校验全部 **15 条架构公理**（11-crate DAG、`unsafe` 隔离、全仓零 `#[allow(clippy::*)]`、全仓单文件 `<= 2,500` 行零豁免、零 `enigo`、Linux 托盘纯 KSNI 零 GTK/AppIndicator、应用/存储层零 `target_os` 泄漏、禁止常量 `chunks_exact(N)`、品牌资产 SSOT、治理文档在位及禁止 `docs/superpowers/`）。
- **测试组织**：单元测试内联于源码底部 `#[cfg(test)] mod tests`；集成/契约测试置于各 crate 的 `tests/` 目录。
