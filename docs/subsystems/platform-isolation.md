# 44-Crate 物理隔离与三端契约 (`docs/subsystems/platform-isolation.md`)

> 本文档是 ClipboardX 44-Crate 物理隔离架构的运行时契约与单点排障地图。
> 变更本页描述的 Trait 边界、DAG 规则或门面接口时，须在同一提交同步更新本文档与 `crates/cbx-model/tests/architecture_axioms.rs`。

---

## 1. 分层边界与唯一事实来源

1. **领域模型层（`crates/cbx-model`）**
   - `#![forbid(unsafe_code)]`，零内部依赖。
   - 唯一定义 `ClipRowMeta` / `ColdClipDetail`、`VaultRowMeta` / `VaultSecretDetail`、`FilterTab`、`SmartSubtype`、`SettingsTab`、`ShortcutAction`、`ThemeTokens`、`ThemeSignature`、`AppConfig`、`PlatformCapabilities`、`CapabilityState`、`HoverPopupSurfaceStrategy`、`SecretStorePolicy`、`SelfUpdateStrategy`、`CocoaMultiDisplaySpace`、进程级 `global_window_roles()`、`wayland_window_app_id()`、`TrayMenuAction` 与领域错误。
   - `tests/architecture_axioms.rs` 作为全仓编译与测试期架构护栏。
2. **8 个纯安全平台契约微 Crate（`crates/platform/contracts/cbx-plat-*`）**
   - 全部 `#![forbid(unsafe_code)]`，仅依赖 `cbx-model`：
     - `cbx-plat-window-frame`（无边框、圆角、阴影、录屏保护、常驻显隐 `set_main_window_visible`、拖拽限宽、原子窗口过渡）
     - `cbx-plat-window-focus`（前景应用记录/还原、辅助弹窗协调、失焦探测与光标悬停检测）
     - `cbx-plat-display`（多屏工作区、光标屏定位、DPI 缩放、全屏应用检测）
     - `cbx-plat-clipboard`（零黑盒原生剪贴板事件处理器 `NativeChangeProcessor`、多格式编解码、纯 HTML 可见文本自动回填、UNC 网络路径零阻塞防护、隐私标记开关短路、序列号防自回环与 RAII 还原守卫）
     - `cbx-plat-input`（零 `enigo` 粘贴与按键注入、物理键态查询、全局热键、Win32 低级钩子与 Wayland XDG Desktop Portal `GlobalShortcuts` 契约）
     - `cbx-plat-drag`（跨应用原生拖出编解码、临时文件托管与 RAII 拖拽状态守卫：Windows OLE / macOS Cocoa / Linux XDND）
     - `cbx-plat-desktop`（系统托盘、开机自启路径转义与防 AppTranslocation/AppImage 陷阱、单实例锁与唤醒 IPC）
     - `cbx-plat-system`（能力探测、Fail-Closed 密钥环策略探针、系统原生 OCR、原子目录/二进制更新交换、原生确认框与文件定位）
3. **26 个三端物理隔离实现微 Crate（`crates/platform/{win,macos,linux}/*`）**
   - **全仓唯一允许 `unsafe_code` 的隔离区**，每块 `unsafe` 必附 `// SAFETY:`。
   - **彼此零横向依赖**（同端微 Crate 之间也互不依赖），改任一端单一能力只重编并影响对应 1 个微 Crate：
     - Windows（8 个）：`cbx-win-{window-frame,window-focus,display,clipboard,input,drag,desktop,system}`
     - macOS（8 个）：`cbx-macos-{window-frame,window-focus,display,clipboard,input,drag,desktop,system}`
     - Linux（10 个）：共享 `cbx-linux-{display,desktop,system}` + X11 `cbx-linux-x11-{window-frame,window-focus,clipboard,input-drag}` + Wayland `cbx-linux-wayland-{window,clipboard,input-drag}`
4. **纯安全平台装配门面（`crates/platform/cbx-platform-bundle`）**
   - `#![forbid(unsafe_code)]`，全仓唯一通过 `#[cfg(target_os)]` 条件链接并装配当前宿主机后端实现并输出 `PlatformBundle` 的模块。
5. **纯安全业务与桌面端层**
   - 存储与外围：`cbx-storage-blob`、`cbx-storage-sqlite`、`cbx-ocr`、`cbx-updater`；
   - 引擎与状态机：`cbx-engine`（SoA `HotIndex` 5,000 条软目标，保护收藏/置顶/敏感项 + 完整正则/拼音/FTS 混合检索 + 单写者 `CoreEngineActor` 发布 `ArcSwap<RenderSnapshot>`）、`cbx-shell-fsm`（纯函数 `ShellFsm` + `FocusStack`）；
   - UI 与宿主：`cbx-ui-primitives`（瘦身 `gpui-kit 0.13.0`、精选本地 SVG、`GlassTokensCache`、统一 `UiScale`）、`cbx-app`（单 `FocusDriver`、单 `EffectExecutor`、常驻隐藏主窗口复用与前置焦点归还、设置页全量三态 `CapabilityState` 门控、输入法 `is_composing()` 防误触、单 `storage_worker` 写者、分层 `GpuImageRegistry`、零 `rusqlite`、零 `target_os`）。

---

## 2. 单点排障定位表

| 故障现象 | 唯一落刀目录 |
| :--- | :--- |
| Windows 圆角/白边/拖拽限宽/录屏保护/HWND 子类化生命周期 | `crates/platform/win/cbx-win-window-frame` |
| Windows `Win+V` 钩子或 `SendInput` 粘贴 | `crates/platform/win/cbx-win-input` |
| Windows 剪贴板非空 `HWND_MESSAGE` 监听、90ms 突发合并、失效 `CF_HDROP` 过滤与双格式图片写入 | `crates/platform/win/cbx-win-clipboard` |
| Windows 拖出文本/图片/文件到外部应用 | `crates/platform/win/cbx-win-drag` |
| Windows 托盘/自启/单实例唤醒 | `crates/platform/win/cbx-win-desktop` |
| macOS 无边框/Space 切换/Accessory 策略 | `crates/platform/macos/cbx-macos-window-frame` |
| macOS 悬停预览/托盘弹窗尺寸贴合、圆角裁剪与原生阴影 | `crates/platform/macos/cbx-macos-window-focus` |
| macOS Vision OCR / Keychain 签名探针 / `.app` 原子交换 | `crates/platform/macos/cbx-macos-system` |
| Linux 托盘（纯 Rust KSNI D-Bus）/ 自启 / 单实例唤醒 | `crates/platform/linux/cbx-linux-desktop` |
| Linux X11 粘贴注入或 XDND 拖拽 | `crates/platform/linux/cbx-linux-x11-input-drag` |
| Linux Wayland 剪贴板受控探针读写、`data-control` 能力探测与隐私探测 | `crates/platform/linux/cbx-linux-wayland-clipboard` |
| Linux Wayland XDG Portal `GlobalShortcuts` 会话绑定与输入降级 | `crates/platform/linux/cbx-linux-wayland-input-drag` |
| 一键清除历史保留收藏与账号 | `crates/cbx-storage-sqlite` + `crates/cbx-engine` + `crates/cbx-app/src/settings` |
| 全局界面 90%~150% 等比缩放 | `crates/cbx-ui-primitives` + `crates/cbx-model/src/settings.rs` |

---

## 3. 自动化架构公理门禁

由 `cargo test -p cbx-model --test architecture_axioms` 自动校验全部架构不变量。
