# 44-Crate 物理隔离与三端契约 (`docs/subsystems/platform-isolation.md`)

> 本文档是 ClipboardX 44-Crate 物理隔离架构的运行时契约与单点排障地图。
> 变更本页描述的 Trait 边界、DAG 规则或门面接口时，须在同一提交同步更新本文档与 `crates/cbx-model/tests/architecture_axioms.rs`。

---

## 1. 分层边界与唯一事实来源

1. **领域模型层（`crates/cbx-model`）**
   - `#![forbid(unsafe_code)]`，零内部依赖。
   - 唯一定义 `ClipRowMeta` / `ColdClipDetail`、`VaultRowMeta` / `VaultSecretDetail`、`FilterTab`、`SmartSubtype`、`SettingsTab`、`ThemeTokens`、`ThemeSignature`、`AppConfig`、`PlatformCapabilities`、`HoverPopupSurfaceStrategy`、`SecretStorePolicy`、`SelfUpdateStrategy`、`TrayMenuAction` 与领域错误。
   - `tests/architecture_axioms.rs` 作为全仓编译与测试期架构护栏。
2. **8 个纯安全平台契约微 Crate（`crates/platform/contracts/cbx-plat-*`）**
   - 全部 `#![forbid(unsafe_code)]`，仅依赖 `cbx-model`：
     - `cbx-plat-window-frame`（无边框、圆角、阴影、录屏保护、拖拽限宽、原子窗口过渡）
     - `cbx-plat-window-focus`（前景应用记录/还原、辅助弹窗协调、零轮询失焦订阅）
     - `cbx-plat-display`（多屏工作区、光标屏定位、DPI 缩放、全屏检测）
     - `cbx-plat-clipboard`（事件驱动监听、多格式编解码、隐私标记探测、RAII 还原守卫）
     - `cbx-plat-input`（零 `enigo` 粘贴与按键注入、物理键态查询、全局热键）
     - `cbx-plat-drag`（跨应用原生拖出：Windows OLE / macOS Cocoa / Linux XDND）
     - `cbx-plat-desktop`（系统托盘、开机自启、零轮询阻塞式单实例唤醒 IPC）
     - `cbx-plat-system`（Fail-Closed 密钥环策略、休眠唤醒订阅、系统原生 OCR、原子更新替换）
3. **26 个三端物理隔离实现微 Crate（`crates/platform/{win,macos,linux}/*`）**
   - **全仓唯一允许 `unsafe_code` 的隔离区**，每块 `unsafe` 必附 `// SAFETY:`。
   - **彼此零横向依赖**（同端微 Crate 之间也互不依赖），改任一端单一能力只重编并影响对应 1 个微 Crate：
     - Windows（8 个）：`cbx-win-{window-frame,window-focus,display,clipboard,input,drag,desktop,system}`
     - macOS（8 个）：`cbx-macos-{window-frame,window-focus,display,clipboard,input,drag,desktop,system}`
     - Linux（10 个）：共享 `cbx-linux-{display,desktop,system}` + X11 `cbx-linux-x11-{window-frame,window-focus,clipboard,input-drag}` + Wayland `cbx-linux-wayland-{window,clipboard,input-drag}`
4. **纯安全平台装配门面（`crates/platform/cbx-platform-bundle`）**
   - `#![forbid(unsafe_code)]`，全仓唯一通过 `#[cfg(target_os)]` 链接并装配当前宿主机后端实现并输出 `PlatformBundle` 的模块。
5. **纯安全业务与桌面端层**
   - 存储与外围：`cbx-storage-blob`、`cbx-storage-sqlite`、`cbx-ocr`、`cbx-updater`；
   - 引擎与状态机：`cbx-engine`（5,000 条 SoA `HotIndex` + 单写者 `CoreEngineActor` 发布 `ArcSwap<RenderSnapshot>`）、`cbx-shell-fsm`（纯函数 `ShellFsm` + `FocusStack`）；
   - UI 与宿主：`cbx-ui-primitives`（瘦身 `gpui-kit`、精选本地 SVG、`GlassTokensCache`、统一 `UiScale`）、`cbx-app`（唯一 `FocusDriver`、`GpuImageRegistry`、事件驱动零轮询运行时、零 `rusqlite`、零 `target_os`）。

---

## 2. 单点排障定位表

| 故障现象 | 唯一落刀目录 |
| :--- | :--- |
| Windows 圆角/白边/拖拽限宽/录屏保护 | `crates/platform/win/cbx-win-window-frame` |
| Windows `Win+V` 钩子或 `SendInput` 粘贴 | `crates/platform/win/cbx-win-input` |
| Windows 拖出文本/图片/文件到外部应用 | `crates/platform/win/cbx-win-drag` |
| Windows 托盘/自启/单实例 Named Event 唤醒 | `crates/platform/win/cbx-win-desktop` |
| macOS 无边框/Space 切换/Accessory 策略 | `crates/platform/macos/cbx-macos-window-frame` |
| macOS 悬停预览/托盘弹窗尺寸贴合、圆角裁剪与原生阴影 | `crates/platform/macos/cbx-macos-window-focus` |
| macOS Vision OCR / Keychain / `.app` 事务更新 | `crates/platform/macos/cbx-macos-system` |
| Linux X11 粘贴注入或 XDND 拖拽 | `crates/platform/linux/cbx-linux-x11-input-drag` |
| Linux Wayland 剪贴板读写与隐私提示 | `crates/platform/linux/cbx-linux-wayland-clipboard` |
| 一键清除历史保留收藏与账号 | `crates/cbx-storage-sqlite` + `crates/cbx-engine` + `crates/cbx-app/src/views/settings_view.rs` |
| 全局界面 100%~140% 等比缩放 | `crates/cbx-ui-primitives/src/scale.rs` + `crates/cbx-ui-primitives/src/components.rs` |

---

## 3. 自动化架构公理门禁

由 `cargo test -p cbx-model --test architecture_axioms` 自动校验全部架构不变量。
