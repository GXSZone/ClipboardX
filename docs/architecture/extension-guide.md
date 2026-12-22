# ClipboardX 扩展指南

> 本文档说明在 22-Crate 架构内新增能力、故障域/平台后端、UI 特性、IPC 消息、存储迁移、同步传输、OCR 插件与更新通道的步骤，以及必须同步维护的公理、夹具、测试与文档。
> 总体架构见 [overview.md](overview.md)；平台边界见 [platform-isolation.md](../subsystems/platform-isolation.md)；验收与提交纪律见 [code-standards.md](../code-standards.md)。

---

## 0. 通用硬约束

1. **一步到位**：破坏式替换旧类型/字段/路径，禁止过渡 shim、废弃别名、死代码与“暂留旧接口”。
2. **SSOT 在 `cbx-model`**：跨层共享的枚举、配置、能力、几何、错误与 CLI 规格只定义在 `cbx-model`，其他 crate 不得复制一份。
3. **安全与 lint**：生产代码禁止 `unwrap`/`expect`/`panic`/`todo`/`unimplemented`、`#[allow(clippy::*)]` 与常量 `.chunks_exact(N)`；除三个 OS 平台包外全部 `#![forbid(unsafe_code)]`；每个源码文件 `<= 1,500` 行。
4. **错误契约**：带诊断信息的错误统一使用 `ErrorDetail { ErrorCode, message }` 与构造辅助函数；禁止新增裸 `String` 载荷变体（`refactor_guardrails.rs` A1）。
5. **门面显式导出**：`cbx-model`、`cbx-shell-fsm`、`cbx-platform-shared` 禁止 `pub use ...::*;`（A2 公理），新增公开符号必须写入显式导出清单。
6. **薄 `cbx-app`**：`crates/cbx-app/src` 只允许 `main.rs` + `daemon_main.rs`；业务/UI/运行时逻辑放在对应下层 crate，绝不在 `cbx-app` 堆实现。
7. **红绿 TDD**：先写能真实失败的行为测试，再实现使其转绿；提交说明记录守卫测试与未修复前的失败行为。
8. **文档同提交同步**：凡改接口、边界、外部契约、CLI、文档链接，同一提交更新对应文档与夹具。

---

## 1. 允许的 DAG 依赖边与 `architecture_axioms` 更新规则

### 1.1 依赖白名单（与 `crates/cbx-model/tests/axioms/dag.rs` 一致）

```text
cbx-model                     → （无）
cbx-platform-shared           → cbx-model
cbx-platform-{win,macos,linux}→ cbx-model + cbx-platform-shared（三端互不依赖）
cbx-platform                  → 无条件 cbx-model + cbx-platform-shared；cfg(target_os) 条件链接三个 OS 包
cbx-storage                   → cbx-model
cbx-ocr                       → cbx-model
cbx-shell-fsm                 → cbx-model
cbx-ipc                       → cbx-model
cbx-ui-primitives             → cbx-model
cbx-updater                   → cbx-model + cbx-platform-shared
cbx-sync                      → cbx-model + cbx-storage
cbx-engine                    → cbx-model + cbx-storage（可选 cbx-sync）
cbx-ui-core                   → cbx-model, cbx-platform-shared, cbx-runtime, cbx-shell-fsm, cbx-sync, cbx-ui-primitives
cbx-ui-vault                  → cbx-model, cbx-runtime, cbx-storage, cbx-ui-core, cbx-ui-primitives
cbx-ui-history                → cbx-engine, cbx-model, cbx-platform, cbx-platform-shared, cbx-runtime, cbx-shell-fsm, cbx-storage, cbx-ui-core, cbx-ui-primitives, cbx-ui-vault
cbx-ui-settings               → cbx-engine, cbx-model, cbx-ocr, cbx-platform, cbx-platform-shared, cbx-runtime, cbx-storage, cbx-sync, cbx-ui-core, cbx-ui-primitives
cbx-ui-shell                  → cbx-daemon, cbx-engine, cbx-model, cbx-platform, cbx-platform-shared, cbx-runtime, cbx-shell-fsm, cbx-storage, cbx-sync, cbx-updater, cbx-ui-core, cbx-ui-history, cbx-ui-primitives, cbx-ui-settings, cbx-ui-vault
cbx-runtime                   → cbx-model, cbx-platform, cbx-platform-shared, cbx-storage, cbx-ocr, cbx-updater, cbx-sync(可选), cbx-engine, cbx-shell-fsm, cbx-ipc, cbx-ui-primitives(可选)
cbx-daemon                    → cbx-model, cbx-platform, cbx-platform-shared, cbx-ocr, cbx-updater, cbx-engine, cbx-shell-fsm, cbx-ipc, cbx-runtime
cbx-app                       → 精确 = cbx-platform, cbx-daemon, cbx-ui-shell(optional, gui)
```

- 非门面 crate 严禁直接依赖任何 OS 实现包 `cbx-platform-{win,macos,linux}`。
- `cbx-app` 精确依赖集合由公理逐项比对，不能多也不能少。
- `cbx-daemon` 严禁依赖 `gpui-kit`、任何 UI crate、`cbx-sync`、`image`、`raw-window-handle`、`mimalloc`、`rusqlite`；其对 `cbx-runtime`/`cbx-engine`/`cbx-ocr`/`cbx-updater` 必须保持 `default-features = false`。
- `cbx-runtime` 的 `cbx-sync`、`cbx-ui-primitives`、`gpui-kit`、`image` 必须保持 `optional = true` 且仅在 `gui` feature 下启用；`cbx-ocr/network`、`cbx-updater/network`、`cbx-engine/sync` 只能经 `gui` 转发。
- `cbx-engine` 的 `cbx-sync` 必须保持 optional（`sync` feature）。

### 1.2 新增/删除/重命名 crate 时的公理更新

> 优先在现有 crate 内加模块，不要为一次性功能新建 crate。确需改动 22-Crate 集合时：

1. 更新根 `Cargo.toml` 的 `[workspace] members` 与 `[workspace.dependencies]`；确保新 crate `[lints] workspace = true`。
2. 更新 `crates/cbx-model/tests/axioms/dag.rs`：
   - `workspace_converges_to_exact_22_crates_with_zero_legacy_crates`：数量、精确成员集合、禁止旧目录列表；
   - `strict_22_crate_dag_and_zero_cross_os_platform_dependencies`：新 crate 的允许内部依赖分支与校验逻辑；
   - `cbx_app_enforces_single_focus_driver_single_storage_boundary_and_binary_name` 与 `thin_daemon_host_forbids_gpu_and_ui_toolkit_imports`（若涉及 `cbx-app`/`cbx-daemon`）；
   - 新 crate 的 `#![forbid(unsafe_code)]`（除 OS 平台包）、非平台零 `target_os`、业务/UI 零隐式平台分支。
3. 若新 crate 属于 UI/业务/运行时，检查 `crates/cbx-model/tests/axioms/platform.rs`、`privacy.rs`、`hygiene.rs`、`design_system.rs`、`refactor_guardrails.rs` 是否需要同步纳入测试目录或白名单（如存储构造唯一落点、焦点唯一落点、日志预算等）。
4. **同步架构文档**：`AGENTS.md`（若架构契约变化）、[overview.md](overview.md) §3–§4、[platform-isolation.md](../subsystems/platform-isolation.md)、[docs/subsystems/README.md](../subsystems/README.md)、本指南、[compatibility-matrix.md](compatibility-matrix.md)（如涉及外部契约）。
5. 更新仓库根 `README.md` / `README.zh-CN.md` 的架构表（若允许修改）；镜像/官网文档若描述 crate 表同步更新。
6. 运行 `cargo test -p cbx-model --test architecture_axioms` 并确认全绿；再跑全仓门禁。

### 1.3 新增单条依赖边时

- 修改对应 crate 的 `Cargo.toml` 后，必须在 `dag.rs` 的对应允许集合中加入该依赖，并说明不会引入循环/越层/跨 OS/破坏守护零 GPU 闭包。
- 若只是 crate 内部模块引用，不需要改 DAG，但仍须遵守同包平台故障域零横向引用与文件行数上限。
- 禁止通过 `package = "..."` 别名、目标条件依赖或 build-dependency 绕过白名单：`dag.rs` 会解析所有节（含 `target.*.dependencies`、子表与 `package` 别名）。

---

## 2. 新增能力 Trait、故障域或平台后端

### 2.1 在 `cbx-model` 定义能力状态（SSOT）

1. 若新能力需要向 UI 暴露可用性，在 `crates/cbx-model/src/capabilities.rs` 的 `PlatformCapabilities` 增加字段，并提供 `CapabilityState` 查询方法（`Supported` / `Degraded { reason }` / `Unsupported { reason }`）。
2. 同步更新所有平台构造器：`windows_desktop`、`macos_cocoa`、`linux_x11`、`linux_wayland`（必要时测试/辅助构造器），保持“受限环境诚实降级、绝不伪能力”。
3. 若需新的降级/阻断原因，扩展 `CapabilityDegradeReason` / `CapabilityBlockReason` 及其 `locale_key()`，并在 `locales/zh-CN.yml`、`locales/en-US.yml` 同步新增对称键与占位符。
4. 更新 `crates/cbx-model/src/capabilities_tests.rs` 与平台能力测试；`docs/subsystems/platform-isolation.md` 同步记录三端能力语义。

### 2.2 在 `cbx-platform-shared` 定义正交后端 Trait（或扩展现有域）

1. 在 `crates/platform/cbx-platform-shared/src/{domain}.rs`（或子模块）定义纯安全 Trait、数据结构与跨端共享算法；严禁任何 OS API、`#[cfg(target_os)]` 或原生句柄操作。
2. 共享算法的跨端不变量（防回环、序列、隐私标记、几何、热键 FSM、拖拽编解码、单实例锁、窗口身份）必须沉淀在此，而不是复制到三个 OS 包。
3. 在 `crates/platform/cbx-platform-shared/src/lib.rs` 用显式清单导出新符号（禁止通配 `*`）。
4. 增加测试：模块底部 `#[cfg(test)] mod tests` 单测 + `crates/platform/cbx-platform-shared/tests/` 的集成/属性/反例测试。
5. 若新增的是**第 9 个故障域**（而非扩展现有域），除上述外还必须：
   - 在 `cbx-platform-win/src/`、`cbx-platform-macos/src/` 新增同名 `src/<domain>.rs`，在 `cbx-platform-linux/src/` 的相应组新增单文件并在 `lib.rs` 导出；
   - 更新 `crates/cbx-model/tests/axioms/platform.rs` 的 `eight_domains` 与 `linux_groups` 列表；
   - 更新 `cbx-platform` 的 `PlatformBackends` / `PlatformBundle` 与 `docs/subsystems/platform-isolation.md`、`AGENTS.md` 的“8 大后端”描述。
   - 注意：新增域会改变所有 OS 包的故障域契约，必须作为架构变更评审；能扩展现有域时优先扩展现有域。

### 2.3 在三个 OS 隔离包实现后端

对每个目标 OS 包分别完成（三端互不依赖，不得共享 crate 间实现）：

1. 在对应故障域单文件实现 Trait/能力：
   - Windows：`crates/platform/cbx-platform-win/src/{domain}.rs`
   - macOS：`crates/platform/cbx-platform-macos/src/{domain}.rs`
   - Linux：按能力归属放入 `common/{domain}.rs`、`x11/{domain}.rs` 或 `wayland/{domain}.rs`
2. 底层 FFI 只在同包 `src/ffi/` 写一份；FFI 文件不得反向 `use crate::<能力模块>`。
3. 故障域文件之间**禁止横向引用**：只能引用本包 `crate::ffi`、`cbx_platform_shared`、`cbx_model`；Linux `common`/`x11`/`wayland` 三组之间也不得互引。跨能力协作放在 `cbx-platform` 门面编排。
4. `unsafe` 仅可出现在三个 OS 包，每个块必须紧邻 `// SAFETY:` 说明不变量；保持 `#![allow(unsafe_code)]` 在包级，禁止把它扩散到其他 crate。
5. 平台代码不得调用 `dbus-send` 子进程（使用纯 Rust `zbus`/`ksni`）；注释使用简洁英文，不写阶段代号。
6. 在 OS 包 `tests/`（或域文件 `_tests.rs`）补测试：纯逻辑单测、隔离系统内核测试（不污染宿主机剪贴板/注册表/Keyring）、属性/反例测试；若涉及新 FFI，补 `// SAFETY:` 审查与边界/失败路径反例。

### 2.4 在 `cbx-platform` 门面装配与编排

1. 在 `crates/platform/cbx-platform/src/lib.rs` 的 `PlatformBackends` 与 `PlatformBundle` 增加字段/方法，`PlatformBundle::detect` 按 `cfg(target_os)` 装配对应 OS 实现。
2. 仅在 `crates/platform/cbx-platform/Cargo.toml` 使用 `[target.'cfg(target_os = "...")'.dependencies]` 条件链接 OS 包；`cbx-platform` 自身保持 `#![forbid(unsafe_code)]`。
3. 跨能力编排（例如“写剪贴板 + 验靶 + 合成粘贴”“自动填充 + 还原”）集中在门面；若属“立即粘贴路由”等业务策略，放在 `cbx-runtime`/`cbx-shell-fsm` 的能力驱动层。
4. 门面测试：`crates/platform/cbx-platform/tests/` 至少覆盖新能力的装配、降级、错误映射与协作顺序。

### 2.5 业务/UI 层接入规则

- 业务与 UI 层只依赖 `cbx-platform` 门面、`cbx-platform-shared` 契约与 `cbx-model::PlatformCapabilities`，不得 `use` 任何 OS 包。
- 严禁在 `cbx-engine`、`cbx-storage`、`cbx-sync`、`cbx-ocr`、`cbx-updater`、`cbx-ui-*`、`cbx-runtime`、`cbx-daemon`、`cbx-app` 写 `#[cfg(target_os)]`/`cfg(unix|windows)`，也禁止 `.is_wayland()`/`.is_x11()`/`OsKind::` 显式匹配做隐式平台分支（平台差异必须通过能力字段、门面方法或 `cbx-shell-fsm::policy`）。
- 若需要新平台差异策略，优先在 `cbx-shell-fsm::policy` 或 `PlatformCapabilities` 增加显式能力字段。

---

## 3. 新增 UI 特性 crate、设置页或历史卡片

### 3.1 新增 UI 特性 crate（仅在现有分层无法承载时）

1. 优先把视图状态/渲染放进对应 `cbx-ui-{vault,history,settings,shell}`，共享原语放 `cbx-ui-primitives`，跨视图契约放 `cbx-ui-core`。
2. 确需新 crate：
   - 加入 workspace 与 `dag.rs` 允许集合；只允许依赖 `cbx-model`、`cbx-ui-primitives`、`cbx-ui-core` 以及必要的 `cbx-runtime`/`cbx-storage`/`cbx-engine`/`cbx-platform(-shared)`/`cbx-shell-fsm`；禁止依赖 OS 实现包或 `rusqlite`；禁止被 `cbx-app` 直接依赖。
   - `#![forbid(unsafe_code)]`，`[lints] workspace = true`，遵循 `test-support` feature 约定（供 `cbx-ui-shell` 无头测试启用）。
   - 通过 `cbx-ui-shell` 聚合与路由；不要修改 `cbx-app/src` 增加入口。
   - 跨视图依赖端口：在 `cbx-ui-core/src/view_ports.rs` 增加窄 Trait，并在 `AppRuntime` 实现；视图不直接依赖具体运行时内部状态。
   - 同步更新 `AGENTS.md`、overview、platform-isolation、子系统文档与公理。
3. 焦点转移只能经 `cbx-ui-core/src/focus_driver.rs`（公共公理禁止其他文件直接调用 `window.focus(`/`.focus(window,`）。
4. 存储构造只能经 `cbx-runtime/src/host/storage_worker.rs`（UI 层不得直接构造 `HistoryStore`/`VaultStore`/`BlobStore`/`OsSecretStore`）。

### 3.2 新增设置页 / 设置项

1. **SSOT 枚举**：在 `crates/cbx-model/src/settings.rs` 的 `SettingsTab` 增加页签（含 `ALL`、i18n 键、解析/序列化标识）；在 `crates/cbx-daemon/src/daemon/mod.rs` 同步 `settings_tab_cli_token` 与 `parse_settings_tab_arg`，使 `--open-settings <tab>` 与 daemon 拉起 worker 的参数一致。
2. **配置字段**：在 `AppConfig` 对应子结构（`portable`/`local`/`window`）增加字段并提供默认值；显式字段用 `#[serde(default)]` 保持旧配置向前兼容；若涉及旧字段迁移，加入 `normalize_legacy_fields` 与 `crates/cbx-model/src/settings/tests.rs`；同步 `crates/cbx-engine/src/config.rs` 与配置兼容夹具/测试（`crates/cbx-engine/tests/compat_config_fixtures.rs`）并在 [compatibility-matrix.md](compatibility-matrix.md) 配置行补锚点。
3. **视图实现**：在 `crates/cbx-ui-settings/src/` 新建/扩展页面模块（如 `general.rs` 模式），状态放 `state.rs`，渲染入口接 `settings_render.rs`；页面只通过 `AppRuntime`/能力端口/配置更新 API 工作。
4. **能力门控**：必须消费三态 `global_hotkey_state()` / `auto_paste_state()` / `foreground_caret_state()` / `clipboard_watch_state()` / `capture_protection_state()` / `secret_store_state()`（公理已校验设置代码必须包含这些门禁），对 `Degraded`/`Unsupported` 显示原因而非伪造可用。
5. **导航与路由**：确认 `cbx-ui-shell` 的 `SettingsOpenTarget`/`ShellController` 与 `SettingsTab` 映射完整；设置变更经 `AppRuntime::update_config` 广播，daemon 通过 `ReloadConfig` 同步重载；涉及重载逻辑时同时检查 `crates/cbx-daemon/src/daemon/config_reload.rs`（与启动同构的 `caps.portal_global_shortcuts` 判定）。
6. **i18n**：`locales/zh-CN.yml` 与 `locales/en-US.yml` 键名与占位符严格对称（公理校验）。
7. **测试**：页面单测/状态测试放模块底部或 `settings_tests.rs`；在 `cbx-ui-shell/src/headless_settings_integration_tests.rs` 或新增 `headless_*` 覆盖打开/保存/能力降级；涉及持久化时加临时目录集成测试，不读写宿主机真实配置。

### 3.3 新增历史卡片 / 预览类型

1. **数据来源**：优先在 `cbx-model` 定义类型/子类型（SSOT），或由 `cbx-engine` 提供语义解析结果；卡片渲染不得复制解析逻辑到 UI。
2. **渲染落点**：`crates/cbx-ui-history/src/preview/`（`semantic_cards.rs`、`smart_cards.rs`、`text_code.rs`、`media_file.rs`）与 `preview/mod.rs` 分发；列表行相关放 `list_row_widgets.rs` / `list_view_rows.rs`。
3. **缓存不变量**：若新增持久化摘要字段，必须同步 `crates/cbx-model/src/clip.rs` 中 `ClipSummary::same_persisted_state` 的穷举解构，防止缓存失效漏判；图片缩放/平移状态仍绑定 `(ClipItemId, content_hash)`（`preview_cache.rs`）。
4. **展示层脱敏**：敏感内容只在展示层经 `LayeredPreviewRedactor` 局部打码；入库与编辑始终在 `preview_text` 持久化干净摘要；新增展示字段不得写入明文日志或绕过 `ClipboardSensitivity`。
5. **交互与焦点**：快捷键解析必须委托 `cbx_model::resolve_panel_shortcut`，输入法组合态检查 `InputState::is_composing()`，上下文菜单徽标必须来自 `ShortcutAction`（公理已锁定 `actions.rs`/`overlays.rs`）。
6. **测试**：卡片渲染单测 + `crates/cbx-ui-shell/src/` 下的 `headless_*` 场景（如现有 `headless_preview_and_batch_tests.rs`）；涉及持久化/同步字段时补存储与同步兼容测试及兼容矩阵行。

---

## 4. 新增 IPC 消息（`cbx-ipc` 线协议）

1. **选择消息类别**：
   - 状态变更/需要确认结果 → `DaemonCommand` 新变体（必须关联 `req_id` 并由守护进程返回 `Ack`）；
   - 单向通知/无回执 → `DaemonNotice` 新变体；
   - 守护进程推送 → `DaemonToWorkerMsg` 新变体；
   - 顶层包装 `WorkerToDaemonMsg::{Command, QueryVaultDek, Notice}` 保持不变。
2. **修改协议**：在 `crates/cbx-ipc/src/ipc.rs` 添加变体，保持 `#[serde(tag = ...)]` 与现有字段命名/序列化形态；敏感载荷使用 `ZeroizedString` 或 `Zeroizing<...>`，`Debug` 必须脱敏。
3. **实现双侧**：
   - 子进程/UI 侧：在 `crates/cbx-runtime/src/daemon/worker_bridge.rs` 增加发送/接收方法与 `WorkerPushEvent` 映射、超时/断连分类（`Delivered`/`Failed`/`TimedOut`、`AckUncertain`）；
   - 守护进程侧：在 `crates/cbx-daemon/src/daemon/ipc_dispatch.rs` 的 `execute_daemon_command`/`handle_daemon_notice` 实现唯一分发出口并发送 `Ack`；需要跨模块状态时更新 `WorkerDispatchCtx`/`DaemonEvent` 与 `host_loop.rs`；
   - 保持退休 worker 保护：`!is_current` 直接返回，不执行、不回 ACK。
4. **版本与兼容**：
   - 新增向后兼容的消息变体通常不改变 `WORKER_IPC_PROTOCOL_VERSION`；任何破坏帧结构/字段语义的变化必须递增 `WORKER_IPC_PROTOCOL_VERSION`，并同步 `worker_ready_matches_daemon` 行为与测试（旧版本/不匹配不得清理 `.old`/`.cbx-prev`）。
   - 保持 `IPC_FRAME_PREFIX = "CBX_IPC_V1:"`、`MAX_IPC_FRAME_BYTES = 32 MiB`、`read_next_ipc_frame` 抗非 UTF-8 噪声与零化语义；禁止在 daemon/runtime worker 代码中调用 `.read_line()`（公理直接禁止）。
   - 有界写队列与专用 writer 线程不得在 UI/daemon 主循环阻塞；写等待超时但帧仍可能被刷出时，必须继续等待关联 ACK 或返回 `AckUncertain`，避免顺序粘贴队列重复执行。
5. **金样与测试**：
   - 更新/新增 `crates/cbx-ipc/tests/fixtures/ipc_v2_golden.txt` 与 `crates/cbx-ipc/tests/golden_ipc_v2.rs`（当前金样逐字节断言 4 条代表帧；新增关键帧时同步夹具与计数断言）；
   - 属性测试 `crates/cbx-ipc/tests/property_ipc_v2.rs`、等价/边界测试 `frame_equivalence_and_boundary.rs`（含正好 32 MiB 与超限丢弃不丢后续帧）；
   - `worker_bridge.rs`/`ipc_dispatch.rs` 单测覆盖 ACK、超时、断连、退休 worker、零明文 Debug。
6. **文档与矩阵**：更新 [compatibility-matrix.md](compatibility-matrix.md) 的 IPC 行锚点、[runtime-ipc-and-updater.md](../subsystems/runtime-ipc-and-updater.md) §2，必要时更新 overview 的序列说明。

---

## 5. 存储 schema 迁移（`schema_meta` 未来版本门禁）

1. **先加夹具/测试（红）**：在 `crates/cbx-storage/tests/fixtures/compat/` 固化上一版本 SQL/JSON 金样；在 `crates/cbx-storage/tests/compat_storage_migrations.rs` 写迁移失败测试（旧夹具无损迁移、幂等重开、字段/标签/置顶/收藏/格式/blob 引用保留、旧脱敏预览恢复、>64 KiB 富文本拆包等）。
2. **修改 `crates/cbx-storage/src/migrations.rs`**：
   - 更新新鲜库 schema 常量（如 `HISTORY_SCHEMA_V4_FRESH` 的下一版本）与迁移步骤；
   - 在 `migrate_history_db` / `migrate_vault_db` 入口**先**调用 `reject_future_meta_version(conn, "schema_meta", max_supported, "history"|"vault")`：

```rust
fn reject_future_meta_version(
    conn: &Connection,
    meta_table: &str,
    max_supported: u32,
    label: &str,
) -> Result<(), StorageError> {
    // 读取 schema_meta.version：非整数或 > max_supported 均返回 StorageError::database，
    // 且在任何 DDL/DML 之前执行；旧版本缺失该表/键时返回 Ok(())。
}
```

   - 将 `max_supported` 同步提升到新版本号，并确保新库/升级完成后写入对应 `schema_meta('version', '<N>')`；
   - 迁移必须幂等、在事务中执行、失败回滚；禁止在版本元数据损坏或高于支持版本时改写元数据或静默重建；
   - 旧数据高版本反例必须保留：`crates/cbx-storage/tests/fixtures/compat/counterexamples/history_future_v9.sql`、`vault_future_v9.sql`，以及损坏/缺列夹具；测试断言版本元数据未被改写且源库未被破坏。
3. **不变量**：
   - `PRAGMA journal_size_limit = 16 MiB`、`wal_autocheckpoint = 256`、WAL/外键/自动 vacuum 设置保持；
   - `item_formats` 是 canonical/native 格式单一来源；迁移中旧列（`payload_inline`/`blob_ref`）的清除必须无损回填；
   - CAS blob 引用与 `BlobStore` 内容寻址、GC 锁契约不变；
   - 同步/UID/HLC/墓碑/置顶序号/部分索引契约不变（`compact_pin_orders`、`idx_items_pin_order` 等）。
4. **更新测试与文档**：
   - `crates/cbx-storage/tests/compat_storage_migrations.rs` 增加新版本行/断言；必要时更新 `storage_migration.rs` 相关测试（目录迁移与 schema 迁移是两套机制，勿混淆）；
   - 更新 [compatibility-matrix.md](compatibility-matrix.md) 的历史数据库/保险箱行与验证锚点；
   - 更新 [storage-and-sync.md](../subsystems/storage-and-sync.md) 与 [runtime-ipc-and-updater.md](../subsystems/runtime-ipc-and-updater.md) 相关描述；
   - `--diagnose` 仅读取数据库前 16 字节文件头，不因 schema 变更而打开连接。
5. **回滚原则**：数据库迁移不可逆，发布前必须保留升级前的自动备份/用户备份路径；旧版本不得读取高版本库（`reject_future_meta_version` 必须拒绝）。

---

## 6. 新增同步传输（`cbx-sync`）

1. **实现 `SyncTransport`**：在 `crates/cbx-sync/src/` 新模块中实现 `ensure_dir`、`get_optional`、`put_bytes`、必要的 `get_conditional`/`put_bytes_direct`/`put_bytes_if_absent`/`list_dir_entries`；可参考 `WebDavTransport` 与测试用 `InMemorySyncTransport`（均在 `crates/cbx-sync/src/webdav.rs`）。
2. **安全边界**：
   - 远程路径必须经过 `normalize_rel_path` 校验，拒绝 `..`、反斜杠与控制字符；
   - 网络端点默认仅允许 HTTPS（私有/回环例外仅测试），拒绝 302 重定向与 SSRF 目标；TLS 使用平台验证器（`ureq` 配置与 `Cargo.toml` 保持一致，不引入 `tokio`/`reqwest`）；
   - 同步凭据仍由 `SyncCredentialsStore`/`OsSecretStore` 保存，不写入 `config.toml`；错误摘要经 `sanitize_sync_error_summary` 脱敏；
   - 进程锁 `webdav_sync.lock` 与缓存 scope hash 机制保持。
3. **协议兼容**：远端目录/文件命名（`repo_meta.json`、`key_check.cxs`、`manifest.cxs`、`nodes/*.cxs`、`batches/*.cxs`）、AAD 域分隔（`crates/cbx-sync/src/e2ee.rs`）、HLC/UUIDv7 `sync_oplog` 合并、墓碑/冲突/水位语义不得漂移；若改变 `PersistedSyncCache` 或 `WebDavSyncStatusRecord` 字段，递增其 `schema_version` 并对旧版本/未知字段/缺失字段保持明确的 Fail-Closed 或安全默认（以现有金样为准）。
4. **接入点**：`E2eeSyncCoordinator::sync_once_cached` 通过 `&dyn SyncTransport` 工作；`cbx-engine` 的 `service_sync`/`EngineSyncSessionState` 与 `cbx-runtime/src/runtime/sync_worker.rs`、`host/storage_worker.rs` 的调用方保持解耦；守护进程仍通过 `--sync-webdav-once` 子进程执行网络阶段，保持零 TLS 闭包。
5. **测试**：`crates/cbx-sync/tests/` 增加传输等价/失败注入/限流/重试/部分上传测试；更新 `compat_sync_fixtures.rs` 与 `tests/fixtures/compat/` 金样/反例；保持 `e2ee_multi_device_sync.rs`、`sync_convergence_proof.rs`、`engine_stage_characterization.rs` 通过；必要时新增 proptest。
6. **依赖约束**：`cbx-sync` 仅可依赖 `cbx-model` + `cbx-storage`；不得引入 UI/平台 OS crate；同步客户端不得常驻监听端口（局域网秒传是 `lan_drop` 独立按需路径）。

---

## 7. OCR 插件

1. **清单契约**：插件根目录 `plugin.json` 对应 `OcrPluginManifest`（`crates/cbx-ocr/src/plugin.rs`）：`id`、`name`、`version`、`description`、`executable`、`args`、`languages`、`protocol`（`json_rpc` 或 `rapid_ocr_json`）。
2. **安全校验**：
   - `id` 必须通过 `catalog.rs::validate_plugin_id`（单个 `Component::Normal`，拒绝空串/`.`/`..`/尾随点/Windows 保留设备名/路径分隔符）；
   - `executable` 必须通过 `validate_plugin_executable`（相对路径、无盘符/绝对路径/穿越、符号链接不越出安装目录）；
   - 安装包（ZIP/7z/tar）解压前必须经过 `archive_gate.rs::normalized_archive_relative_components` 的清单闸门，拒绝控制字符、绝对路径、`..`、尾随空格/点、保留设备名、重复条目、符号链接与解压炸弹；解压与清单命令有超时/stdout 上限；
   - 远程安装必须 HTTPS + SHA-256 校验；签名清单元数据使用 Ed25519（`canonical_ocr_plugin_signing_bytes`、`verify_ocr_manifest_ed25519_hex`），并校验清单声明的 `id` 与实际 `plugin.json.id` 一致（id 绑定）。
3. **运行时**：`OcrRuntimeRegistry` 管理活跃插件/代数/校验计数与热进程释放；`resolve_active_provider` 在配置插件不可用或未激活时回退到系统原生提供者（无原生 OCR 平台返回 `UnavailableNativeOcrProvider`，不伪造可用）；插件子进程在独立进程组运行，失败时清理进程组防孙进程滞留。
4. **扩展点**：新增协议变体时更新 `OcrPluginProtocol` 与 `JsonRpcOcrProvider` 的调用/解析/超时/输出上限；新增官方插件目录项时更新 `catalog.rs` 的固定版本/哈希/镜像与 `DEFAULT_OCR_MANIFEST_PUBLIC_KEY_HEX` 验签策略；不引入 `target_os` 到 `cbx-ocr`（OS 原生 OCR 通过 `cbx-platform` 的 `OcrProvider` 注入）。
5. **测试**：`crates/cbx-ocr/tests/plugin_archive_security.rs`、`src/installer_tests.rs`、`src/installer/tests/installer_id_binding_tests.rs`、`crates/cbx-engine/tests/archive_roundtrip.rs`；新增边界/反例（路径穿越、符号链接、重复条目、炸弹、错误签名、id 不匹配）并在 [compatibility-matrix.md](compatibility-matrix.md) OCR 行更新锚点。
6. **UI/文档**：设置 → OCR 页（`crates/cbx-ui-settings/src/ocr.rs`）与能力状态、二进制/签名下载流程同步；更新 [runtime-ipc-and-updater.md](../subsystems/runtime-ipc-and-updater.md) §4。

---

## 8. 更新通道（`UpdateChannel`）

1. **模型与配置**：`UpdateChannel` 唯一定义在 `crates/cbx-model/src/settings.rs`（当前 `Stable` / `Beta`，`snake_case` 序列化）；配置项 `local.update_channel` 与 `local.background_auto_update` 位于同一结构。新增通道时同步 `UpdateChannel`、`version_matches_update_channel`、配置默认值、设置页（`crates/cbx-ui-settings/src/about.rs`）与中英文文案。
2. **清单与验签**：
   - `SignedUpdateManifest`（`crates/cbx-updater/src/manifest.rs`）的 `channel` 字段被 `manifest_signature_hex` 覆盖（`canonical_manifest_signing_bytes` 绑定 `schema_version`、`version`、`channel`、`published_at`、`notes` 与全部资产 `platform/url/sha256/size`）；
   - `GitHubUpdateClient::evaluate_manifest_json` 校验：stable 用户绝不接受 Beta 清单或 prerelease 版本；`version_matches_update_channel` 对 SemVer prerelease 与通道做一致性判定；
   - 资产签名 `canonical_asset_signing_bytes`（`clipboardx-release-v1:<version>:<platform>:<sha256>`）与流式 SHA-256 双校验；HTTPS-only；缺 `manifest_signature_hex` 的 schema v1 清单一律拒绝。
3. **平台资产键**：`release_asset_platform_key` / `platform_key_for_strategy` 映射安装策略（`LinuxDualBinaryTarSwap` 使用 `*-tarball` 键）；新增平台或安装策略时同步 `SelfUpdateStrategy`（`cbx-model/src/capabilities.rs`）、`detect_self_update_strategy_for_os` 与 `apply_staged_update` 分支。
4. **夹具与测试**：更新 `crates/cbx-updater/tests/fixtures/compat/manifest/clipboardx-manifest.json` 与 `counterexamples/`（如 `manifest_bad_schema_version.json`、`manifest_prerelease_on_stable.json`、篡改签名/URL/notes、缺字段、HTTP 资产 URL），以及 `archives/` 的 ZIP/tar.gz 防穿越、符号链接、条目洪泛夹具；更新 `crates/cbx-updater/tests/compat_updater_fixtures.rs`、`installer_characterization.rs`、`historical_bug_properties.rs`。
5. **文档**：更新 [compatibility-matrix.md](compatibility-matrix.md) 的自更新行与 [runtime-ipc-and-updater.md](../subsystems/runtime-ipc-and-updater.md) §4；若引入新清单字段/版本，更新 `docs/architecture/standards-verification.md` 对应 Ed25519/SHA-256/ZIP/POSIX tar 行（不擅自放宽核验状态）。

---

## 9. 夹具与测试要求

### 9.1 红绿 TDD（必须）

1. 先写回归/新行为测试，故意在未修复前运行，确认出现**真实行为级 FAIL**（不是编译失败、跳过或断言未执行）。
2. 实现修复/功能后测试转绿；在提交说明中记录：守卫测试名、未修复前失败现象、恢复后通过结果。
3. 禁止以“主干原本就红”“单跑能过”或新增 `#[allow(...)]` 绕过。

### 9.2 测试层级与落点

| 类型 | 要求 | 落点 |
| :--- | :--- | :--- |
| 单元测试 | 内联于源码底部 `#[cfg(test)] mod tests`；纯逻辑、边界、错误映射 | 各 crate 源文件/`*_tests.rs` |
| 属性测试 | `proptest` 固定 seed 与样本数，验证编解码往返、状态机不变量、序列化、几何、同步收敛 | 各 crate `tests/*_proptest.rs` / `property_*.rs` |
| 反例测试 | 截断/非 UTF-8/超限/损坏/未来版本/权限失败/路径穿越/空输入/错误状态，断言 Fail-Closed | `counterexample_*` 与 `tests/fixtures/compat/counterexamples/` |
| 等价类与边界 | 合法/噪声/空/非法/超限/版本不匹配/旧版本；`0/1/max-1/max/max+1`、32 MiB 帧、十六进制长度、字节预算 | 协议/迁移/解析测试矩阵 |
| 场景化集成 | 临时目录 + 注入时钟/随机源/平台后端；启动、双进程 IPC、剪贴板、粘贴、设置、保险箱、同步、更新 | `headless_*`、`compat_*`、daemon/更新/同步集成测试 |
| 兼容金样 | 旧配置/数据库/指针/同步缓存/更新清单/归档/IPC 帧逐字节或语义无损；未来版本拒绝 | `crates/*/tests/fixtures/compat/**` 与 `compat_*.rs` |
| 架构公理 | crate 集、DAG、隔离、隐私、卫生、设计系统、文档同步、棘轮护栏 | `crates/cbx-model/tests/architecture_axioms.rs` 与 `tests/axioms/**` |

### 9.3 沙箱与可复现纪律

- 测试必须使用独立临时目录（运行结束清理），严禁读写宿主机真实数据库、`config.toml`、真实 Keychain 或真实剪贴板。
- 禁止依赖实时公网；下载/网络逻辑通过注入 transport/agent 或本地回环测试。
- 随机/时间输入固定 seed 与注入时钟；`proptest` 回归 seed 持久化或使用固定配置。
- 测试启动的线程、子进程与文件锁必须回收，不泄漏给下一个测试。

### 9.4 门禁命令

```powershell
cargo fmt --all -- --check
cargo check --workspace --all-targets
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy -p cbx-app --bin clipboardx-daemon --no-default-features -- -D warnings
cargo test --workspace --all-targets
cargo test -p cbx-model --test architecture_axioms
```

涉及 macOS/Linux/更新器/`cfg(unix)` 时追加交叉 clippy（见 [maintenance-manual.md](maintenance-manual.md) §5.2）；未在真机目标 OS 实测的内容必须如实标注“未真机实测”。

---

## 10. 文档同步检查清单（修改完成后逐项勾选）

- [ ] `docs/subsystems/platform-isolation.md`：Trait 边界、三端故障域、能力语义或单点排障表变化已同步。
- [ ] `docs/subsystems/storage-and-sync.md` / `runtime-ipc-and-updater.md` / `shell-and-interaction.md`：对应契约变化已同步。
- [ ] `docs/subsystems/README.md`：新增/调整的子系统文档已加入索引；[overview.md](overview.md) 的架构/序列/隔离描述仍准确。
- [ ] [extension-guide.md](extension-guide.md) 与 [maintenance-manual.md](maintenance-manual.md)：新增步骤、唯一落刀文件或命令已更新。
- [ ] [compatibility-matrix.md](compatibility-matrix.md)：外部契约行、验证锚点与夹具路径已更新；文档基线/说明准确。
- [ ] `AGENTS.md`：仅当 22-Crate 集合、DAG 白名单、核心原则或门禁契约变化时更新。
- [ ] `docs/architecture/standards-verification.md`：新增/修改协议、字段、加密参数或文件格式时补核验行与来源（不篡改检索日期与状态含义）。
- [ ] CLI/配置：`cbx-model/src/cli_spec.rs`、`website/src/content/docs/{en,zh}/cli.md`、`--help` 输出一致；配置兼容夹具与版本说明同步。
- [ ] `CHANGELOG.md` 与 `website/src/data/CHANGELOG.md` 保持一致（如涉及版本记录）。
- [ ] 所有相对 Markdown 链接与反引号中的 `crates/...` 路径在磁盘存在；不写死测试数、公理条数、历史提交哈希或检索日期。
- [ ] 文档中不出现过程性草稿/阶段代号；不创建 `docs/superpowers/`、`docs/arch-v2/` 等禁止目录。
- [ ] 最终运行 `cargo test -p cbx-model --test architecture_axioms` 并记录结果。
