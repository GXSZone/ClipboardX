# 11-Crate 物理隔离与三端契约 (`docs/subsystems/platform-isolation.md`)

> 本文档是 ClipboardX 11-crate 物理隔离架构的运行时契约与排障地图。
> 变更本页描述的 Trait 边界、DAG 规则或门面接口时，须在同一提交同步更新本文档与 `crates/clipboardx-model/tests/architecture_axioms.rs`。

---

## 1. 分层边界与唯一事实来源

1. **SSOT 能力与策略层（`clipboardx-model`）**
   - 唯一定义 `OsKind`、`DisplaySession`、`ClipboardWatchMode`、`SelfUpdateStrategy`、`SecretStorePolicy`、`HoverPopupSurfaceStrategy`、`PlatformCapabilities` 及 `PlatformBridge` / `SecretStore` / `OcrProvider` / `UpdateVerifier` 端口 Trait。
   - 不依赖任何内部 crate；`tests/architecture_axioms.rs` 作为全仓编译/测试期架构护栏。
2. **纯安全共享基座（`clipboardx-platform-shared`）**
   - `#![forbid(unsafe_code)]`，仅依赖 `clipboardx-model`。
   - 定义 6 大正交后端 Trait：`SystemBackend`、`FocusBackend`、`InputBackend`、`WindowBackend`、`DisplayBackend`、`DragBackend` 及聚合契约 `PlatformBackend`（附编译期断言 `assert_platform_backend_contract`）。
   - 收敛所有可跨平台单测的纯 Rust 算法：`geometry`（含异构多屏 `CocoaMultiDisplaySpace`）、`window_roles`、`single_instance`、`privacy_markers`、`drag_codec`、`keymap`。
3. **三端物理隔离 OS Crate（`clipboardx-platform-{win,macos,linux}`）**
   - **全仓唯三允许 `unsafe_code` 的目录**，每块 `unsafe` 必须附 `// SAFETY:` 不变式。
   - 三端之间**严禁互相依赖**，仅依赖 `clipboardx-model` 与 `clipboardx-platform-shared`。
   - 每个 crate 内部按正交职责拆为单一小文件（`focus` / `input` / `window` / `display` / `drag_*` / `system` / 特有模块 `hotkey_hook`、`transition`、`objc_bridge`、`x11_dl`），实现“修任一端 bug 精准单点落刀、绝不波及核心与其他两端”。
4. **纯安全统一门面（`clipboardx-platform`）**
   - `#![forbid(unsafe_code)]`，通过 `[target.'cfg(...)'.dependencies]` 仅条件链接当前 OS 对应的单个 OS crate，全仓零 `enigo`。
   - 统一封装跨端安全机制：OS 序列号双保险防自回环（`privacy.rs`）、粘贴前前景验靶（`bridge.rs` / `autofill.rs`）、Wayland 轻量化采样指纹与退避（`clipboard/`）、双模热键（`hotkey/`）、单实例唤醒信号协议（`wakeup.rs`）与托盘（Linux 采用纯 Rust D-Bus `ksni` 后端，零 GTK3/AppIndicator 依赖）。
5. **零胶水更新闭环（`clipboardx-updater`）**
   - `#![forbid(unsafe_code)]`，仅依赖 `clipboardx-model` 与 `clipboardx-platform`。
   - 内部完整吸收 macOS `.app` 整包事务状态机（`macos_bundle.rs`），对外只暴露无条件跨平台的 3 大生命周期接口（`handle_updater_cli_args`、`begin_startup_session`、`apply_staged_update`）与 `detect_self_update_strategy()`。
6. **纯策略存储与去耦合应用层（`clipboardx-storage` & `clipboardx-app`）**
   - `clipboardx-storage` `#![forbid(unsafe_code)]` 且业务零 `target_os`，按 `SecretStorePolicy` 执行 OS 凭据库或 `0o600` 本地密钥文件 + 一次性自动迁移。
   - `clipboardx-app` `#![forbid(unsafe_code)]`，禁止直接依赖三端 OS crate；除 `main.rs` 顶部 `windows_subsystem` 声明与 `shell/policy.rs` 外，其余全部业务/UI 文件零 `target_os`，统一消费 `PlatformCapabilities`。
   - `clipboardx-app` 内部按领域职责拆分为独立模块：
     - `shell/`（桌面壳层与窗口编排：`policy.rs`、`workspace_view.rs`、`layout_transition.rs`、`popup_coordinator.rs`、`hover_preview_popup.rs`、`pin_sticker.rs`、`focus_arbiter.rs`、`hover_aim.rs`、`window_geometry.rs`、`dock.rs`、`capsule.rs`、`spring.rs`、`tray_menu.rs`）；
     - `history/` 与 `history/preview/`（历史面板与多模态预览：`mod.rs`、`list_view.rs`、`actions.rs`、`dialogs.rs`、`drag_paste.rs`、`undo.rs` 及 `preview/{mod,text_code,media_file,smart_cards}.rs`）；
     - `vault/`、`settings/`、`theme/` 与模块化全局运行时 `state/{mod,image_cache,workers,config_persister}.rs`。

---

## 2. 边界与依赖约束规则

1. **第三方跨平台胶水隔离约束**：
   - `clipboard-rs`、`tray-icon`、`global-hotkey`、`auto-launch` 仅限留在 `clipboardx-platform` 门面层，严禁穿透至上层业务或 UI crate；高频/易错路径须在门面层设置防御性护栏（如有限重试、尺寸预算守卫与优雅降级）。
2. **纯语义能力驱动约束**：
   - 上层业务与 UI 策略应消费 `PlatformCapabilities` 的语义能力位与 `SecretStorePolicy` / `SelfUpdateStrategy`，禁止把平台分支散落回 `clipboardx-core`、`clipboardx-storage` 或 `clipboardx-app` 业务模块。
3. **文档边界约束**：
   - 本仓库文档仅保留客观技术架构、技术规范约束与工程规则；重构路线、临时改造方案与过程草稿严禁提交入库。

---

## 3. 自动化架构公理门禁（`architecture_axioms.rs`）

以下不变量由 `cargo test -p clipboardx-model --test architecture_axioms` 强制执行：
- 11-crate 精确成员清单与严格无环 DAG 依赖边（含三端 OS crate 互不依赖、`clipboardx-app` 不直连 OS crate）；
- `unsafe_code` 仅限 `crates/clipboardx-platform-{win,macos,linux}/`，其余 8 个 crate 均强制 `#![forbid(unsafe_code)]` 且源码零 `unsafe`；
- 生产代码零 `#[allow(clippy::*)]` 门禁（`axiom_no_clippy_lint_bypass_in_production_code`）：全仓 11 个 crate 生产代码零 `#[allow(clippy::*)]`、零豁免；
- 单文件生产源码行数零豁免门禁（`axiom_no_new_monolithic_source_files`）：全仓 11 个 crate 全部生产 `.rs` 文件严格 `<= 2,500` 行、零豁免；
- 禁止旧 `crates/clipboardx-platform/src/ffi/`、`diagnostics.rs` 与 `crates/clipboardx-app/src/macos_update.rs` 死灰复燃；
- 全仓禁止 `enigo` 依赖，且禁止 Linux 托盘启用 GTK / `libappindicator` 后端（强制 `tray-icon` 禁用默认特性并在 Linux 启用 `ksni`）；
- `clipboardx-app`（除白名单外）与 `clipboardx-storage` 零 `target_os` 泄漏；
- 工程治理与子系统契约文档在位门禁（`axiom_governance_and_subsystem_docs_present`）：强制校验 `AGENTS.md`、`CLAUDE.md`、`LESSONS.md`、`docs/code-standards.md`、`docs/contributors.md`、`docs/subsystems/README.md`、`docs/subsystems/platform-isolation.md` 均存在且非空，同时禁止仓库出现 `docs/superpowers/` 过程性草稿目录；
- 品牌资产 SSOT 完整性与 `locales/{zh-CN,en-US}.yml` 100% 键对称（`i18n_symmetry`）。
