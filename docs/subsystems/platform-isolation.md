# 13-Crate 三层同异分离与单点排障契约 (`docs/subsystems/platform-isolation.md`)

> 本文档是 ClipboardX 13-Crate 三层同异分离架构的运行时契约与单点排障地图。
> 变更本页描述的 Trait 边界、DAG 规则或门面接口时，须在同一提交同步更新本文档与 `crates/cbx-model/tests/architecture_axioms.rs`。

---

## 1. 三层同异分离与唯一事实来源

1. **领域模型层（`crates/cbx-model`）**
   - `#![forbid(unsafe_code)]`，零内部依赖。
   - 唯一定义 `ClipRowMeta` / `ColdClipDetail`、`VaultRowMeta` / `VaultSecretDetail`、`FilterTab`、`SmartSubtype`、`SettingsTab`、`ShortcutAction`、`ThemeTokens`、`ThemeSignature`、`AppConfig`、`PlatformCapabilities`、`CapabilityState`、`HoverPopupSurfaceStrategy`、`SecretStorePolicy`、`SelfUpdateStrategy`、`CocoaMultiDisplaySpace`、进程级 `global_window_roles()`、`wayland_window_app_id()`、`TrayMenuAction` 与领域错误。
   - `tests/architecture_axioms.rs` 作为全仓编译与测试期架构护栏。
2. **跨端共性契约与共享算法层（`crates/platform/cbx-platform-shared`）**
   - `#![forbid(unsafe_code)]`，仅依赖 `cbx-model`，统一承载 8 大正交能力契约与 100% 跨端无 OS API 共享算法：
     - `window_frame`（无边框、圆角、阴影、录屏保护、常驻显隐 `set_main_window_visible`、拖拽限宽、原子窗口过渡）
     - `window_focus`（前景应用记录/还原、辅助弹窗协调、失焦探测与光标悬停检测）
     - `display`（多屏工作区、光标屏定位、DPI 缩放、X11 工作区与 `WM_CLASS` 字节解析）
     - `clipboard`（零黑盒原生剪贴板事件处理器 `NativeChangeProcessor`、多格式编解码、纯 HTML 可见文本回填、UNC 网络路径零阻塞防护、隐私标记开关短路、序列号防自回环与 RAII 还原守卫）
     - `input`（零 `enigo` 粘贴与按键注入、物理键态查询、全局热键槽位规划与触发状态机）
     - `drag`（跨应用原生拖出编解码、临时文件托管与 RAII 拖拽状态守卫）
     - `desktop`（系统托盘契约、开机自启路径转义与防 AppTranslocation/AppImage 陷阱、单实例锁与唤醒 IPC）
     - `system`（能力探测契约、系统原生 OCR 契约、回滚安全原子目录交换、外部 URL 与文件定位安全校验）
3. **三端物理隔离单包层（`crates/platform/cbx-platform-{win,macos,linux}`）**
   - **全仓唯一允许 `unsafe_code` 的隔离区**，每块 `unsafe` 必附 `// SAFETY:`。
   - **三端互不依赖**，且同端内部严格划分为两层：
     - **同端基建层 (`src/ffi/`)**：Win32 HWND/子类化/分层幕布/键盘钩子/OLE COM vtable、macOS Objective-C Runtime/AppKit/AX/CoreGraphics/Security、Linux `dlopen(libX11/libXrandr/libXfixes/libXtst)` 动态符号表与纯 Rust `zbus`（零外部 `dbus-send` 子进程）在同端只写一份，彻底消除跨文件重复 FFI；
     - **故障域单文件层**：
       - Windows (`cbx-platform-win/src/{clipboard,desktop,display,drag,focus,input,system,window}.rs`)
       - macOS (`cbx-platform-macos/src/{clipboard,desktop,display,drag,focus,input,system,window}.rs`)
       - Linux (`cbx-platform-linux/src/common/{desktop,display,system}.rs` + `x11/{clipboard,drag,focus,input,window}.rs` + `wayland/{clipboard,input_drag,window}.rs`)
   - **兄弟能力文件零横向引用公理**：各故障域单文件只能依赖本包 `crate::ffi`、`cbx_platform_shared` 与 `cbx_model`，**严禁兄弟能力文件之间互相 `use`**（Linux 下同时禁止 `common`、`x11`、`wayland` 跨组互引），`src/ffi/` 亦严禁反向引用能力文件。
4. **纯安全平台装配门面（`crates/platform/cbx-platform`）**
   - `#![forbid(unsafe_code)]`，全仓唯一通过 `[target.'cfg(target_os = "...")'.dependencies]` 条件链接并装配当前宿主机后端实现、编排跨能力粘贴/自动填充流程并输出 `PlatformBundle` 的模块。
5. **纯安全持久化、业务与桌面端层**
   - 存储与外围：`cbx-storage`（合并 SQLite + CAS Blob 持久化与 Ditto 流式迁移）、`cbx-ocr`、`cbx-updater`；
   - 引擎与状态机：`cbx-engine`（SoA `HotIndex` + 完整正则/拼音/FTS 混合检索 + 单写者 `CoreEngineActor` 发布 `ArcSwap<RenderSnapshot>`）、`cbx-shell-fsm`（纯函数 `ShellFsm` + `FocusStack`）；
   - UI 与宿主：`cbx-ui-primitives`（瘦身 `gpui-kit 0.13.0`、精选本地 SVG、色阶缓存、统一 `UiScale`）、`cbx-app`（单 `FocusDriver`、单 `EffectExecutor`、常驻隐藏主窗口复用与前置焦点归还、设置页全量三态 `CapabilityState` 门控、输入法 `is_composing()` 防误触、单 `storage_worker` 写者、分层 `GpuImageRegistry`、零 `rusqlite`、零 `target_os`）。

---

## 2. 单点排障定位表

| 故障现象 | 唯一落刀文件 |
| :--- | :--- |
| Windows 圆角/白边/拖拽限宽/录屏保护/常驻显隐 | `crates/platform/cbx-platform-win/src/window.rs` |
| Windows `Win+V` 钩子或 `SendInput` 粘贴 | `crates/platform/cbx-platform-win/src/input.rs` |
| Windows 剪贴板非空 `HWND_MESSAGE` 监听、90ms 突发合并、失效 `CF_HDROP` 过滤与双格式图片写入 | `crates/platform/cbx-platform-win/src/clipboard.rs` |
| Windows 拖出文本/图片/文件到外部应用 | `crates/platform/cbx-platform-win/src/drag.rs` |
| Windows 托盘/自启/单实例唤醒 | `crates/platform/cbx-platform-win/src/desktop.rs` |
| macOS 无边框/Space 切换/Accessory 策略 | `crates/platform/cbx-platform-macos/src/window.rs` |
| macOS 悬停预览/托盘弹窗尺寸贴合、圆角裁剪与原生阴影 | `crates/platform/cbx-platform-macos/src/focus.rs` |
| macOS Vision OCR / Keychain 签名探针 / `.app` 原子交换 | `crates/platform/cbx-platform-macos/src/system.rs` |
| Linux 托盘（纯 Rust KSNI D-Bus）/ 自启 / 单实例唤醒 | `crates/platform/cbx-platform-linux/src/common/desktop.rs` |
| Linux X11 粘贴注入或 XDND 拖拽 | `crates/platform/cbx-platform-linux/src/x11/{input,drag}.rs` |
| Linux Wayland 剪贴板受控探针读写、`data-control` 能力探测与隐私探测 | `crates/platform/cbx-platform-linux/src/wayland/clipboard.rs` |
| Linux Wayland XDG Portal `GlobalShortcuts` 会话绑定与输入降级 | `crates/platform/cbx-platform-linux/src/wayland/input_drag.rs` |
| 剪贴板持久化、密码保险箱与 Ditto 迁移 | `crates/cbx-storage/src/` |
| 全局界面等比缩放与无描边色阶 | `crates/cbx-ui-primitives` + `crates/cbx-model/src/settings.rs` |

---

## 3. 自动化架构公理门禁

由 `cargo test -p cbx-model --test architecture_axioms` 自动校验全部架构不变量。
