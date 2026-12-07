# ClipboardX 工程规范与架构宪章 (`AGENTS.md`)

> 本文件为 ClipboardX 仓库的最高工程与架构契约。所有开发、重构、测试与代码审查必须严格遵守。

## 0. 开工必读与规范索引

- **改动代码前必须先读**：[LESSONS.md](LESSONS.md)（按日期计次演进的实战踩坑库；同一问题出现 ≥3 次即晋升为机器门禁）。
- **代码规范与强验收门禁**：[docs/code-standards.md](docs/code-standards.md)（一提交一目标、故意打坏红绿验收、多 Agent worktree 防撞、Commit Body 审计留痕、Tag ≠ Release）。
- **子系统契约文档**：[docs/subsystems/README.md](docs/subsystems/README.md)（含 [44-Crate 物理隔离与三端契约](docs/subsystems/platform-isolation.md)；改子系统边界须同提交同步更新）。
- **社区 PR 安全熔断与致谢**：[docs/contributors.md](docs/contributors.md)（Harm-First 安全预检、分级署名与人工裁决边界）。

---

## 1. 产品定位

- **目标平台**：Windows / macOS / Linux（Windows 与 macOS 体验优先；Linux X11 全功能支持，Wayland 原生协议优先 + 优雅降级）。
- **核心原则**：纯离线单机、MIT 开源、极速无感直贴、双库全量透明加密（`history.db` + `vault.db`）、系统原生 + 按需插件化 OCR、零后台遥测。

---

## 2. 44-Crate 物理隔离架构与严格 DAG

```text
crates/
├── cbx-model/                          # [SSOT][forbid(unsafe)] 领域模型、ThemeTokens、AppConfig、PlatformCapabilities、多屏几何、窗口角色注册表、事件与错误
├── platform/
│   ├── contracts/                      # [8 个纯安全平台契约][forbid(unsafe)] window-frame/window-focus/display/clipboard/input/drag/desktop/system
│   ├── win/                            # [8 个 Windows 隔离微 Crate][unsafe 隔离区] Win32/DWM/COM OLE/WH_KEYBOARD_LL/WinRT OCR
│   ├── macos/                          # [8 个 macOS 隔离微 Crate][unsafe 隔离区] AppKit/NSWindow/AX/CGEvent/Vision OCR/.app 事务更新
│   ├── linux/                          # [10 个 Linux 隔离微 Crate][unsafe 隔离区] 公共(display/desktop/system) + X11(4, dlopen 零 enigo) + Wayland(3)
│   └── cbx-platform-bundle/            # [forbid(unsafe)] 唯一按 cfg(target_os) 装配单端实现的纯安全门面
├── cbx-storage-blob/                   # [forbid(unsafe)] 内容寻址 XChaCha20-Poly1305 加密 Blob（CXB1/CXB2 + 单次解码缩略图）
├── cbx-storage-sqlite/                 # [forbid(unsafe)] SQLCipher ChaCha20 双库（history.db + vault.db，强制 MEMORY temp_store + 兼容迁移）
├── cbx-ocr/                            # [forbid(unsafe)] 纯安全异步 OCR 调度（零 target_os、插件验签、有界解压与子进程池）
├── cbx-updater/                        # [forbid(unsafe)] Ed25519 验签 + 流式 SHA-256 校验更新器（零 target_os）
├── cbx-engine/                         # [forbid(unsafe)] SoA 热索引(5,000 条软目标，保护收藏/置顶/敏感项) + 单写者 CoreEngineActor 发布 ArcSwap 快照
├── cbx-shell-fsm/                      # [forbid(unsafe)] 纯函数窗口外壳状态机与确定性键盘焦点栈（零 UI 依赖）
├── cbx-ui-primitives/                  # [forbid(unsafe)] 瘦身 gpui-kit 视觉原语、GlassTokensCache、精选本地 SVG、物理弹簧与统一 UiScale
└── cbx-app/                            # [forbid(unsafe)] GPUI 桌面端主机（[[bin]] name = "clipboardx"，零 rusqlite，零 target_os，单写者/FocusDriver/EffectExecutor）
```

**严格 DAG 依赖边（严禁反向、越层或循环依赖）**：
- `cbx-model`：零内部依赖。
- 8 个 `cbx-plat-*` 契约 Crate：仅依赖 `cbx-model`。
- 26 个 `cbx-{win,macos,linux}-*` 平台实现微 Crate：仅依赖 `cbx-model` + 自身对应的契约 Crate，**彼此零横向依赖**。
- `cbx-platform-bundle`：全仓唯一按 `cfg(target_os)` 组合单端微 Crate 的纯安全门面。
- `cbx-storage-*`、`cbx-ocr`、`cbx-updater`、`cbx-engine`、`cbx-shell-fsm`、`cbx-ui-primitives`、`cbx-app`：全部 `#![forbid(unsafe_code)]` 且业务源码零 `target_os` 分支；`cbx-app` 严禁直接依赖 `rusqlite` 或任何 OS 实现微 Crate。

**单点排障铁律**：Windows / macOS / Linux 任一平台故障（如 Win32 窗口圆角、macOS Vision OCR、X11 键位注入、Wayland 剪贴板）只在对应单个微 Crate 内修复，绝不波及核心业务与其他两端（详表见 [docs/subsystems/platform-isolation.md](docs/subsystems/platform-isolation.md)）。

---

## 3. 工程原则与 SSOT

1. **SSOT 唯一定义**：`FilterTab`、`SmartSubtype`、`SettingsTab`、`ShortcutAction`、`ThemeTokens`、`AppConfig`、`PlatformCapabilities`、多屏几何与窗口角色唯一定义在 `cbx-model`。
2. **高内聚优先**：代码文件与模块划分以单一职责与高内聚为第一原则；注释统一使用简洁英文描述功能与设计意图，严禁出现过程性阶段或方案代号。
3. **一步到位重构**：破坏式替换旧类型与旧字段，严禁保留过渡 shim、废弃别名或死代码。
4. **务实瘦身依赖**：瘦身使用 `gpui-kit = { version = "0.13.0", default-features = false, features = ["gpui-pre", "component", "x11"] }`，D-Bus 栈（`ksni` / `zbus`）强制 `default-features = false` + `async-io`（零 `tokio`），保留 `regex`（正则检索与忽略规则）与 `mimalloc`，严禁引入 `enigo` / `syntect` / `gpui-kit-assets` / `tracing-appender` / `reqwest` / `tokio` / `clipboard-rs` / `clipboard-win` / `arboard`。

---

## 4. 代码质量门禁（Rust 2024）

- **工具链与 Lint**：`edition = "2024"`、`rust-version = "1.94"`；生产代码严禁 `unwrap` / `expect` / `panic` / `todo` / `unimplemented` 与任何 `#[allow(clippy::*)]`。
- **内存与隐私安全**：全仓仅 `crates/platform/{win,macos,linux}/*` 允许 `unsafe` 且每块必附 `// SAFETY:`，其余 18 个 Crate 强制 `#![forbid(unsafe_code)]`；密钥字节统一用 `zeroize::Zeroizing<...>`，剪贴板写回/还原用 RAII Guard；`tracing` 日志严禁输出剪贴板明文、账号、密码或窗口标题。
- **提交前强门禁**：`cargo fmt --all -- --check`、`cargo check --workspace --all-targets`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` 全绿；由 `crates/cbx-model/tests/architecture_axioms.rs` 自动强制校验 44-Crate DAG、26 平台微 Crate 零横向依赖、`unsafe` 隔离、非平台零 `target_os`、全仓零 `#[allow(clippy::*)]`、禁用常量 `chunks_exact(N)`、瘦身依赖、UI 零 `rusqlite`、单文件 `<= 1,500` 行高内聚上限、中英文 100% 键对称及治理文档完整性。
- **测试组织**：单元测试内联于源码底部 `#[cfg(test)] mod tests`；集成/属性/契约测试置于各 crate 的 `tests/` 目录。
