# ClipboardX 维护与排障手册

> 本文档面向维护者：按“故障现象 → 唯一落刀文件/ crate”定位问题，采集脱敏诊断证据，执行存储迁移/更新回滚与构建测试发布检查。
> 平台隔离原则的权威定义见 [platform-isolation.md](../subsystems/platform-isolation.md)；整体结构见 [overview.md](overview.md)；扩展改动流程见 [extension-guide.md](extension-guide.md)。

---

## 1. 单点排障地图（症状 → 唯一落刀文件）

### 1.1 平台三端（只改对应 OS 包的目标故障域单文件）

> 全仓仅三个 OS 平台包允许 `unsafe`；三端互不依赖，同包兄弟能力文件之间禁止横向 `use`。Windows/macOS 每个故障域只有一个根文件；Linux 按 `common/`、`x11/`、`wayland/` 分组，组间禁止互引。

| 故障现象 | 唯一落刀文件 / crate |
| :--- | :--- |
| Windows 圆角/白边/拖拽限宽/录屏保护/常驻显隐/窗口过渡 | `crates/platform/cbx-platform-win/src/window.rs`（FFI：`src/ffi/win32_hwnd.rs`、`src/ffi/layered_curtain.rs`、`src/ffi/popup_hwnd.rs`） |
| Windows 系统路径定位（`explorer.exe /select`、`\\?\`/UNC、`file://`）、确认弹窗、默认编辑器、WinMM 音效、WinRT OCR | `crates/platform/cbx-platform-win/src/system.rs` + `src/ffi/audio.rs` |
| Windows `Win+V` 钩子静默卸钩自愈、`SendInput` 粘贴、冲突修饰键恢复 | `crates/platform/cbx-platform-win/src/input.rs` + `src/ffi/kbd_hook.rs`；钩子引擎/全局热键在 `src/input_hook_engine.rs`、`src/input_win_hotkey.rs`；键名映射在 `src/ffi/kbd_hook_keymap.rs` |
| Windows 剪贴板监听/90ms 合并/`CF_HDROP` 本地卷探盘/挂起延迟渲染/双格式图片/隐私标记 | `crates/platform/cbx-platform-win/src/clipboard.rs`（FFI：`src/ffi/win32_clip.rs`） |
| Windows 屏幕放大镜像素网格采样（含负坐标副屏） | `crates/platform/cbx-platform-win/src/display.rs` |
| Windows 原生拖出文本/图片/文件与浮动徽章 | `crates/platform/cbx-platform-win/src/drag.rs`（FFI：`src/ffi/ole_data_object.rs`、`src/ffi/ole.rs`） |
| Windows 托盘/自启/`TaskbarCreated` 自愈/`DisabledHotkeys` 接管 | `crates/platform/cbx-platform-win/src/desktop.rs` |
| Windows 焦点捕获/还原/辅助弹窗协调 | `crates/platform/cbx-platform-win/src/focus.rs` |
| macOS 无边框全透明画布/阴影边距/动态 `contentMinSize`/Space 切换/Accessory 策略/盲拖门禁 | `crates/platform/cbx-platform-macos/src/window.rs`（FFI：`src/ffi/appkit.rs`、`src/ffi/objc.rs`、`src/ffi/objc_abi.rs`） |
| macOS 放大镜采样/异构双屏 `backingScaleFactor`/多屏工作区 | `crates/platform/cbx-platform-macos/src/display.rs`（FFI：`src/ffi/cocoa_display.rs`） |
| macOS `NSPasteboard` 读写/`changeCount` 重试/隐私标记/UTF-16 回退/TIFF→PNG | `crates/platform/cbx-platform-macos/src/clipboard.rs`（FFI：`src/ffi/pasteboard.rs`、`src/ffi/appkit.rs`、`src/ffi/objc_abi.rs`） |
| macOS 原生拖出窗口选择与校验 | `crates/platform/cbx-platform-macos/src/drag.rs` |
| macOS `NonactivatingPanel` 焦点排空/被动 keyWindow/弹窗阴影 | `crates/platform/cbx-platform-macos/src/focus.rs`（FFI：`src/ffi/ax_cg.rs`） |
| macOS 合成输入/辅助功能提示/CGEvent 过滤 | `crates/platform/cbx-platform-macos/src/input.rs`（FFI：`src/ffi/ax_cg.rs`） |
| macOS 托盘/零 GPU 常驻事件泵/原生胶囊/双进程热分离/软件光栅呈现 | `crates/platform/cbx-platform-macos/src/desktop.rs` + `src/ffi/daemon_host.rs` + `src/ffi/capsule.rs` + `patches`（`Cargo.toml` 中 `[patch.crates-io]`） |
| macOS Vision OCR/Keychain 签名探针/`.app` 原子交换/内存回收 | `crates/platform/cbx-platform-macos/src/system.rs` + `src/ffi/vision_sec.rs` + `src/ffi/memory.rs` |
| Linux 托盘（纯 Rust KSNI D-Bus）/自启/单实例唤醒 | `crates/platform/cbx-platform-linux/src/common/desktop.rs` |
| Linux 能力分级/显示采样/纯 Wayland 门控 | `crates/platform/cbx-platform-linux/src/common/display.rs`（FFI：`src/ffi/x11_pixel_sampler.rs`、`src/ffi/x11.rs`） |
| Linux X11 剪贴板读写/`INCR`/属性撕裂缝 | `crates/platform/cbx-platform-linux/src/x11/clipboard.rs`（FFI：`src/ffi/x11.rs`、`src/ffi/x11_conn.rs`、`src/ffi/x11_clipboard.rs`、`src/ffi/x11_incr.rs`） |
| Linux X11 粘贴注入/XDND 拖拽 | `crates/platform/cbx-platform-linux/src/x11/input.rs`、`crates/platform/cbx-platform-linux/src/x11/drag.rs` |
| Linux X11 焦点/窗口外框/临时弹窗 | `crates/platform/cbx-platform-linux/src/x11/focus.rs`、`crates/platform/cbx-platform-linux/src/x11/window.rs` |
| Linux Wayland 原生 Data-Control 协议/GNOME 伴生桥/Portal Clipboard | `crates/platform/cbx-platform-linux/src/wayland/clipboard.rs` + `src/ffi/wayland_wire.rs`、`src/ffi/wayland_data_control.rs`、`src/ffi/wayland_data_control_pipe_io.rs`、`src/ffi/unix_ancillary.rs`、`src/ffi/gnome_extension.rs`、`src/ffi/gnome_bridge.rs`、`src/ffi/portal_clipboard.rs`、`src/ffi/wl_cli.rs` |
| Linux Wayland 全局热键/RemoteDesktop/EIS 直贴/原生窗口/拖拽降级 | `crates/platform/cbx-platform-linux/src/wayland/input_drag.rs`、`crates/platform/cbx-platform-linux/src/wayland/window.rs` + `src/ffi/eis.rs`、`src/ffi/eis_wire.rs`、`src/ffi/eis_keymap.rs`、`src/ffi/portal.rs`、`src/ffi/portal_remote_desktop.rs` |
| Linux 系统整合（Portal 注册、GNOME 扩展安装、密钥策略、GPU 亲和、编辑器） | `crates/platform/cbx-platform-linux/src/common/system.rs`（FFI：`src/ffi/dbus.rs`、`src/ffi/portal_desktop.rs`、`src/ffi/portal_watchdog.rs`、`src/ffi/gpu_affinity.rs`、`src/ffi/libc_ext.rs`） |
| 跨端剪贴板编解码/隐私标记/防自回环/热键 FSM/拖放编解码/单实例锁/窗口身份策略（无 OS API 差异） | `crates/platform/cbx-platform-shared/src/` 对应模块（`clipboard/`、`input/`、`drag/`、`desktop.rs`、`window_frame.rs`、`window_focus.rs`、`window_identity.rs`、`window_state.rs`、`display.rs`、`system.rs`、`audio_cue.rs`） |
| 跨能力粘贴/自动填充编排、能力后端装配 | `crates/platform/cbx-platform/src/lib.rs`（`PlatformBundle`、`PlatformBackends`、`PasteTiming`） |

### 1.2 业务与运行时（纯安全 crate）

| 故障现象 | 唯一落刀文件 / crate |
| :--- | :--- |
| 历史库 schema/迁移/v1–v4 兼容/未来版本拒绝 | `crates/cbx-storage/src/migrations.rs`（夹具：`crates/cbx-storage/tests/fixtures/compat/`） |
| 置顶顺序/写入/GC/缩略图/缓存淘汰 | `crates/cbx-storage/src/history_maintenance.rs`、`crates/cbx-storage/src/history_repo.rs`、`crates/cbx-storage/src/crypto.rs` |
| 保险箱数据库/加密信封/会话门禁 | `crates/cbx-storage/src/vault.rs`、`crates/cbx-storage/src/aead_envelope.rs`、`crates/cbx-storage/src/vault_envelope.rs` |
| 系统密钥环/本地主密钥/同步凭据保存 | `crates/cbx-storage/src/keyring.rs`、`crates/cbx-runtime/src/host/storage_worker.rs` |
| 热索引/混合检索/语义解析/脱敏 | `crates/cbx-engine/src/hot_index.rs`、`crates/cbx-engine/src/search.rs`、`crates/cbx-engine/src/semantic.rs`、`crates/cbx-engine/src/redaction.rs` |
| 单写者引擎卡顿/快照不更新/命令串行 | `crates/cbx-engine/src/actor.rs`、`crates/cbx-engine/src/engine/mod.rs`、`crates/cbx-engine/src/snapshot.rs` |
| 数据目录解析/便携模式/迁移指针事务 | `crates/cbx-engine/src/paths.rs`、`crates/cbx-engine/src/storage_migration.rs` |
| 配置加载/损坏恢复/旧字段归一化 | `crates/cbx-engine/src/config.rs`、`crates/cbx-model/src/settings.rs`、`crates/cbx-runtime/src/runtime/config_persister.rs` |
| 双进程 IPC 帧编解码/版本握手/路径 | `crates/cbx-ipc/src/ipc.rs` |
| 守护进程命令分发/配置重载/worker 进程管理/主循环 | `crates/cbx-daemon/src/daemon/ipc_dispatch.rs`、`crates/cbx-daemon/src/daemon/config_reload.rs`、`crates/cbx-daemon/src/daemon/worker_process.rs`、`crates/cbx-daemon/src/daemon/host.rs`、`crates/cbx-daemon/src/daemon/host_loop.rs` |
| 守护进程启动/单实例/重启/last-args 解析/daemon smoke | `crates/cbx-daemon/src/daemon/launch.rs`、`crates/cbx-daemon/src/daemon/mod.rs`、`crates/cbx-runtime/src/daemon/shared.rs` |
| UI worker 客户端 RPC/超时/不确定 ACK/待机交接 | `crates/cbx-runtime/src/daemon/worker_bridge.rs`、`crates/cbx-runtime/src/daemon/state.rs` |
| 运行时引导/后台线程自愈/配置落盘/OCR/粘贴队列 | `crates/cbx-runtime/src/runtime/mod.rs`、`crates/cbx-runtime/src/runtime/worker_supervisor.rs`、`crates/cbx-runtime/src/runtime/config_persister.rs`、`crates/cbx-runtime/src/runtime/paste_executor.rs`、`crates/cbx-runtime/src/runtime/paste_queue_runtime.rs` |
| 剪贴板 watcher 启动/重试/原始事件处理 | `crates/cbx-runtime/src/host/background_workers.rs`、`crates/cbx-runtime/src/host/confidential_scrubber.rs` |
| 日志写入/轮转/预算/脱敏/崩溃钩子 | `crates/cbx-runtime/src/logging.rs` |
| `--diagnose` 报告/脱敏字段 | `crates/cbx-runtime/src/diagnose.rs` |
| WebDAV E2EE 同步/缓存/状态/冲突/收敛 | `crates/cbx-sync/src/engine.rs`、`crates/cbx-sync/src/engine_repo.rs`、`crates/cbx-sync/src/e2ee.rs`、`crates/cbx-sync/src/cache.rs`、`crates/cbx-sync/src/status.rs`、`crates/cbx-sync/src/webdav.rs`、`crates/cbx-sync/src/webdav_xml.rs` |
| 局域网扫码秒传 | `crates/cbx-sync/src/lan_drop/mod.rs`、`crates/cbx-sync/src/lan_drop/http.rs`、`crates/cbx-sync/src/lan_drop/network.rs`、`crates/cbx-sync/src/qr.rs` |
| 更新清单验签/频道判定/SemVer | `crates/cbx-updater/src/manifest.rs`、`crates/cbx-updater/src/github.rs`、`crates/cbx-updater/src/http.rs` |
| 更新下载/归档闸门/原子替换/双二进制/AppImage/启动健康/恢复通知 | `crates/cbx-updater/src/installer.rs`、`crates/cbx-updater/src/dual_tar.rs`、`crates/cbx-updater/src/lifecycle.rs`、`crates/cbx-updater/src/macos_bundle.rs`、`crates/cbx-updater/src/macos_stage.rs`、`crates/cbx-updater/src/macos_verify.rs` |
| OCR 插件安装/验签/归档闸门/子进程池 | `crates/cbx-ocr/src/installer.rs`、`crates/cbx-ocr/src/catalog.rs`、`crates/cbx-ocr/src/archive_gate.rs`、`crates/cbx-ocr/src/plugin.rs`、`crates/cbx-ocr/src/registry.rs` |
| 外壳状态机/焦点栈/顺序粘贴队列/几何/菜单宽限 | `crates/cbx-shell-fsm/src/fsm.rs`、`crates/cbx-shell-fsm/src/focus_stack.rs`、`crates/cbx-shell-fsm/src/paste_queue.rs`、`crates/cbx-shell-fsm/src/dock_geometry.rs`、`crates/cbx-shell-fsm/src/popup_geometry.rs`、`crates/cbx-shell-fsm/src/menu_policy.rs`、`crates/cbx-shell-fsm/src/policy.rs` |
| UI 焦点/窗口外壳/胶囊/托盘/预览/贴纸/启动/冒烟 | `crates/cbx-ui-shell/src/focus_controller.rs`、`crates/cbx-ui-shell/src/effect_executor.rs`、`crates/cbx-ui-shell/src/capsule.rs`、`crates/cbx-ui-shell/src/tray_menu.rs`、`crates/cbx-ui-shell/src/hover_preview/`、`crates/cbx-ui-shell/src/pin_sticker.rs`、`crates/cbx-ui-shell/src/startup.rs`、`crates/cbx-ui-shell/src/smoke.rs` |
| 历史面板/预览缓存/批量操作/右键/拖拽/脱敏展示 | `crates/cbx-ui-history/src/preview_cache.rs`、`crates/cbx-ui-history/src/actions.rs`、`crates/cbx-ui-history/src/batch_actions.rs`、`crates/cbx-ui-history/src/overlays.rs`、`crates/cbx-ui-history/src/right_pane.rs`、`crates/cbx-ui-history/src/drag_paste.rs` |
| 设置中心/九页表单/存储位置页面/同步凭据页面/热键页 | `crates/cbx-ui-settings/src/settings_render.rs`、`crates/cbx-ui-settings/src/{general,window_sticker,hotkeys,appearance,vault,privacy,storage,ocr,about}.rs`、`crates/cbx-ui-settings/src/storage_location.rs`、`crates/cbx-ui-settings/src/sync_card.rs` |
| 保险箱 UI 状态/凭据面板 | `crates/cbx-ui-vault/src/lib.rs`、`crates/cbx-ui-vault/src/unlock_panel.rs`、`crates/cbx-ui-vault/src/detail_editor.rs`、`crates/cbx-ui-vault/src/list_pane.rs` |
| UI 主题/原语/控件/字体切换 | `crates/cbx-ui-primitives/src/theme.rs`、`crates/cbx-ui-primitives/src/bento.rs`、`crates/cbx-ui-primitives/src/controls.rs`、`crates/cbx-ui-primitives/src/window_root.rs` |
| 双二进制入口/全局分配器 | `crates/cbx-app/src/main.rs`、`crates/cbx-app/src/daemon_main.rs`、`crates/cbx-app/Cargo.toml` |

---

## 2. 诊断命令与证据采集

> 以下命令以 Windows PowerShell 为例；macOS/Linux 将可执行文件路径替换为对应产物或使用 `cargo run` 等价命令。任何诊断输出禁止包含剪贴板明文、账号、密码或窗口标题。

### 2.1 只读环境诊断（无单实例锁、无副作用）

```powershell
# 从源码构建并运行（Windows PowerShell / 通用）
cargo run -p cbx-app --bin clipboardx -- --diagnose

# 运行已构建二进制
.\target\debug\clipboardx.exe --diagnose

# 指定隔离数据目录进行诊断
.\target\debug\clipboardx.exe --diagnose --data-dir .\tmp-diagnose-data
```

- `--diagnose` 在 `startup_args` 阶段处理，不获取单实例锁、不写配置；输出 Markdown 报告。
- 报告内容：版本/OS/架构、会话与剪贴板监听模式、七项能力三态、原生 OCR 可用性、无序列号的多屏工作区几何、`history.db`/`vault.db` 前 16 字节文件头分类（不打开 SQLite 连接）、脱敏环境布尔值（Wayland/X11/D-Bus/AppImage/Flatpak）、最近 30 条经主目录脱敏的 `WARN`/`ERROR` 日志（只读最多 256 KiB 尾部、单行截断 512 字符）。
- 在 GitHub Issue 中附诊断报告即可，不需要附原始数据库或剪贴板内容。

### 2.2 原生窗口与双进程冒烟

```powershell
# 原生 GPUI 窗口生命周期冒烟（隔离临时数据目录）
.\target\debug\clipboardx.exe --smoke-test

# 或通过环境变量触发
$env:CLIPBOARDX_SMOKE_TEST = "1"
.\target\debug\clipboardx.exe --data-dir .\tmp-smoke-data
Remove-Item Env:CLIPBOARDX_SMOKE_TEST

# 零 GPU 薄守护 + 临时 UI worker 冒烟
.\target\debug\clipboardx.exe --daemon-smoke-test
# 或
.\target\debug\clipboardx-daemon.exe --daemon-smoke-test
```

- `--smoke-test`：使用隔离临时目录（或显式 `--data-dir`/`CLIPBOARDX_DATA_DIR`），25 秒看门狗；验证托盘、常驻窗口隐藏/复用与关闭/重建；成功输出 `CLIPBOARDX_SMOKE_OK`；失败可见 `CLIPBOARDX_SMOKE_TIMEOUT`、`CLIPBOARDX_SMOKE_BOOTSTRAP_ERR`、`CLIPBOARDX_SMOKE_STORAGE_ERR`、`CLIPBOARDX_SMOKE_TRAY_ERR`、`CLIPBOARDX_SMOKE_FAILED`。需要可用桌面会话/显示服务。
- `--daemon-smoke-test`：使用隔离临时目录，30 秒看门狗；执行剪贴板存储、托盘初始化、完整 `--ui-worker` 拉起/关闭与工作集回收探测，成功输出 `CLIPBOARDX_DAEMON_SMOKE_OK`，失败输出 `CLIPBOARDX_DAEMON_SMOKE_ERR`/`CLIPBOARDX_DAEMON_SMOKE_TIMEOUT`。
- 双进程冒烟需要同目录存在同级 UI 二进制（macOS `.app` 布局为 `ClipboardX-ui` 对应 `ClipboardX`；Linux/Windows 为 `clipboardx` 与 `clipboardx-daemon`）。`clipboardx-daemon` 收到 `--smoke-test`/`--ui-worker`/`--check-update-once`/`--sync-webdav-once` 时会转交同级 UI 二进制；找不到时直接失败退出。

### 2.3 一次性无头操作

```powershell
# 仅执行一次 WebDAV 同步并退出（隔离目录；触发原因/方向为内部参数）
.\target\debug\clipboardx.exe --sync-webdav-once --data-dir .\tmp-sync-data
.\target\debug\clipboardx.exe --sync-webdav-once --sync-trigger=manual --sync-direction=bidirectional --data-dir .\tmp-sync-data

# 仅执行一次更新检查并退出（Fail-Closed 读取 config.toml，绝不写默认配置）
.\target\debug\clipboardx.exe --check-update-once --data-dir .\tmp-update-data
```

- `--sync-webdav-once`：成功输出 `pulled=<N>`；限流时输出 `retry_after=<秒>` 并以失败退出；同步全程持有 `webdav_sync.lock`，不启动 GUI，不常驻网络。
- `--check-update-once`：数据目录未初始化或 `config.toml` 损坏时不发起联网且不落盘（分别返回成功/失败以避免写入默认文件）；`background_auto_update=false` 时清理待更新信息后退出；配置合法且启用自动更新时按 `update_channel` 拉取并校验签名清单。
- 这些一次性模式在单实例锁之前分流，可与正在运行的实例并存（但同步仍受 `webdav_sync.lock` 串行化）。

### 2.4 常规启动与单实例控制

```powershell
# 查看版本与帮助（不获取锁）
.\target\debug\clipboardx.exe --version
.\target\debug\clipboardx.exe --help

# 静默启动到托盘/胶囊、切换面板、快速粘贴槽位、打开设置页
.\target\debug\clipboardx.exe --minimized
.\target\debug\clipboardx.exe --toggle
.\target\debug\clipboardx.exe --paste-slot 3
.\target\debug\clipboardx.exe --open-settings storage

# 强制单进程 GPUI（跳过薄守护与临时 UI worker）
$env:CLIPBOARDX_SINGLE_PROCESS = "1"
.\target\debug\clipboardx.exe
Remove-Item Env:CLIPBOARDX_SINGLE_PROCESS
```

- 重复启动会通过单实例锁与唤醒信号把命令转交现有实例后退出；锁文件 I/O 失败会直接失败退出，不会误唤醒已有实例。
- `--paste-slot <1-9>` 仅在已有实例运行时有效；未运行时提示先启动。

### 2.5 日志路径与脱敏规则

日志位于当前数据目录的 `logs/`（例如默认 Windows：`%LOCALAPPDATA%\ClipboardX\logs`；macOS：`~/Library/Application Support/ClipboardX/logs`；Linux：`$XDG_DATA_HOME/clipboardx/logs`）。

| 进程角色 | 日志文件名前缀 | 单日上限 | 保留策略 |
| :--- | :--- | :--- | :--- |
| 单进程桌面（`Primary`） | `clipboardx.log.YYYY-MM-DD` | 8 MiB/日 | 最多 7 个日文件，目录总预算 32 MiB |
| 常驻薄守护（`Daemon`） | `clipboardx.log.YYYY-MM-DD` | 4 MiB/日 | 负责目录预算清理 |
| 临时 UI worker（`UiWorker`） | `clipboardx-ui.log.YYYY-MM-DD` | 4 MiB/日 | 绝不清理/截断守护日志 |
| 崩溃日志 | `clipboardx-crash.log` | 1 MiB | 由目录预算统一约束 |

- 目录总硬上限 32 MiB；日志写入经过**主目录脱敏**（`/home/<user>`、`/Users/<user>`、`<Drive>:\Users\<user>` → `<HOME>`）、重复行合并与 10 秒内 512 条事件突发限流。
- 崩溃钩子记录脱敏后的 panic 位置与固定占位文本，不记录动态 panic 载荷。
- 应用代码与日志严禁输出剪贴板明文、账号、密码、TOTP、窗口标题；排查隐私问题优先检查日志中是否出现非预期字段，而不是读取用户剪贴板内容。

### 2.6 静态检查与定向回归

```powershell
# 架构公理（22-Crate DAG、隔离、隐私、文档同步等）
cargo test -p cbx-model --test architecture_axioms

# 协议/兼容金样
cargo test -p cbx-ipc
cargo test -p cbx-storage --test compat_storage_migrations
cargo test -p cbx-engine --test compat_config_fixtures --test compat_storage_pointer
cargo test -p cbx-sync --test compat_sync_fixtures
cargo test -p cbx-updater --test compat_updater_fixtures

# 平台隔离相关定向属性/不变量测试
cargo test -p cbx-platform-shared
cargo test -p cbx-shell-fsm
```

---

## 3. 数据目录迁移、回滚与恢复

### 3.1 解析优先级与指针文件

数据根目录解析优先级（高 → 低，见 `crates/cbx-engine/src/paths.rs`）：

1. `--data-dir <PATH>` / `--data-dir=<PATH>`（`DataDirSource::CliArg`）
2. 环境变量 `CLIPBOARDX_DATA_DIR`（`DataDirSource::EnvVar`）
3. 便携标记 `clipboardx.portable` 或 `portable`（可执行文件旁、Linux `$APPIMAGE` 宿主目录、macOS `.app` 父目录），数据落在同目录 `data/`（`DataDirSource::Portable`）
4. OS 默认引导目录下的 `storage-location.toml` 指向的 `custom_data_dir`（`DataDirSource::CustomPointer`）
5. OS 默认数据根目录（`DataDirSource::OsDefault`）

> `storage-location.toml` 始终位于 **OS 默认引导目录**（`bootstrap_dir`），不随自定义目录移动。前三种来源属于“外部锁定”，此时存储迁移设置被拒绝（`StorageSwitchValidationError::ExternallyLocked`）。

### 3.2 `storage-location.toml` v1 结构

```toml
version = 1
custom_data_dir = "old-data"

[pending_migration]
from_dir = "old-data"
to_dir = "new-data"
target_is_default = false
mode = "migrate_current"

[last_notice]
kind = "rolled_back_error"
target_dir = "new-data"
detail = "simulated interrupted copy"
```

- 枚举使用 `snake_case`：`StorageSwitchMode` 为 `migrate_current` / `attach_existing`；`MigrationNoticeKind` 为 `migrated` / `attached_existing` / `restored_default` / `rolled_back_error`。
- 缺失指针文件返回默认值且不创建文件；损坏 TOML、字段类型错误或 `version != 1`（含未来版本）一律返回配置错误并 **Fail-Closed**，不切换、不触碰源数据。
- 金样夹具：`crates/cbx-engine/tests/fixtures/compat/storage/`（其中 `[pending_migration]`/`[last_notice]` 采用嵌套表结构，与 `StorageLocationConfig` 的 serde 布局一致；这是对指针 TOML 夹具的布局更正）。

### 3.3 迁移执行与自动回滚

1. 设置页选择目标目录 → `inspect_and_plan_storage_switch` 校验：非外部锁定、目标非空、非同一目录、不得互相嵌套、目标可写；已有完整数据集则走 `AttachExisting`，否则走 `MigrateCurrent`。
2. `stage_pending_storage_switch` 把计划原子写入 `storage-location.toml` 的 `pending_migration`。
3. 下次进程启动、打开任何数据库/日志前，`reconcile_pending_storage_migration_in` 执行：
   - **`MigrateCurrent`**：先在目标目录写入 `.cbx-migration-in-progress` sentinel → 逐文件复制并校验大小（失败写入回滚日志）→ 删除 sentinel → **原子提交指针**（`custom_data_dir` 更新）→ 才清理源目录中已迁移条目与瞬态目录（`logs`/`updates`/`paste_staging`/`editor_scratch` 等）。任一步失败：回滚目标中本次新建文件、保留源目录与旧指针、清除 `pending_migration`、记录 `rolled_back_error` 通知，应用仍从原目录安全启动。
   - **`AttachExisting`**：目标若带 `.cbx-migration-in-progress` sentinel 则拒绝挂载半成品；校验可写后仅切换指针并记录通知。
4. 启动后 `take_last_migration_notice` 读取并清除一次性通知，由 UI 展示。

### 3.4 手动恢复步骤（仅在自动回滚后仍无法启动时）

1. **先备份**：完整复制当前 `bootstrap_dir`（含 `storage-location.toml`）与迁移源目录、目标目录；不要先删除任何一边。
2. 检查 `storage-location.toml`：确认 `version = 1`、TOML 合法、路径存在且所有权/权限正确；若文件损坏，先保留副本再恢复/重建最小合法文档（仅包含 `version = 1` 与已验证的 `custom_data_dir`）。
3. 若目标目录残留 `.cbx-migration-in-progress`：该目录是未完成副本，**不得直接挂载**；确认源目录数据集完整（`history.db`、`vault.db`、`config.toml`、`blobs/` 等）后，删除目标目录或保留作取证，再让应用指向源目录/默认目录。
4. 若迁移源目录被误清理/部分清理：停止应用，从备份恢复源目录后重启；应用会按 `pending_migration` 状态或指针重新解析。
5. 触发并读取一次性通知（UI toast）或用隔离目录复跑兼容性测试验证指针语义：

```powershell
cargo test -p cbx-engine --test compat_storage_pointer
```

### 3.5 回退到默认存储目录

- 正常路径：设置 → 存储位置 → 恢复默认目录（`plan_restore_default_storage`，目标为 `bootstrap_dir`，以 `MigrateCurrent`/`AttachExisting` 规则迁移/挂载）；完成后 `storage-location.toml` 的 `custom_data_dir` 被清空或指向等价目录，原自定义目录清理遵循迁移提交规则。
- 外部锁定（`--data-dir`、`CLIPBOARDX_DATA_DIR`、便携模式）下不要手工编辑指针试图绕过锁定；改用移除外部覆盖后重启。

---

## 4. 自更新交换、回滚与重启动恢复

### 4.1 更新目录与文件

| 路径/文件 | 说明 |
| :--- | :--- |
| `updates/` | 下载与解压暂存；启动/维护会调用 `prune_stale_updates_dir` 清理陈旧项 |
| `<exe>.old` / `<app/AppImage>.cbx-prev` | 原地交换保留的上一版本备份 |
| `update-session.lock`（数据目录） | 更新启动健康会话排他锁 |
| `update-recovery.json`（数据目录） | 新版本已打开数据库后失败时保留的恢复通知 |

### 4.2 交换与重启时序

1. 更新检查通过 `--check-update-once` 完成并写入待更新信息；应用在维护线程/用户确认后下载、验签、暂存并 `verify_staged_file`。
2. `apply_staged_update` 按策略执行：
   - Windows 便携/Linux 可写二进制：`AtomicBinarySwap` → 原子替换并返回 `SwappedPendingExitRelaunch`；
   - Linux AppImage：`LinuxAppImageSwap`；Linux 双二进制：`LinuxDualBinaryTarSwap`（先 daemon 后 UI，成对校验，`.old` 延后清理）；
   - macOS：`MacOsAppBundleTransaction` → 交接 detached helper（`--install-macos-update`）并返回 `HandoffToHelper`；
   - 只读/沙箱：`ExternalManual` → 打开释放页（`OpenedExternalDownload`）。
3. 宿主在退出前依次释放 `startup_guard`、`log_guard`、`instance_guard`，再由 `relaunch_if_requested` 剥离 `.cbx-prev` 后缀、恢复 Clean-Room 环境并拉起继任进程；若 spawn 失败则返回非零退出码。
4. 新进程启动时 `UpdateStartupGuard`：
   - 60 秒健康窗口（`STARTUP_HEALTH_TIMEOUT`）；
   - `mark_opening_data` 之前失败可安全回滚（macOS bundle 状态 `FailedBeforeData` 回滚）；
   - 打开数据库后失败保留恢复副本，写入 `update-recovery.json`，下次启动通过 `take_recovery_notice` 提示并用 `reveal_retained_backup` 定位备份；
   - UI worker 与守护进程版本/协议不一致时，`worker_ready_matches_daemon` 返回 false，守护进程不回收 `.old`/`.cbx-prev`。

### 4.3 手动恢复步骤

1. **不要删除** `.old`、`.cbx-prev` 或 `updates/` 暂存，直到确认新版本稳定运行。
2. 连续启动崩溃/黑屏时，先用隔离目录验证二进制与环境：

```powershell
.\target\debug\clipboardx.exe --smoke-test --data-dir .\tmp-verify-data
.\target\debug\clipboardx.exe --diagnose
```

3. 查看数据目录 `update-recovery.json` 与 `logs/clipboardx*.log*`（已脱敏）确定失败阶段；若新版本尚未打开数据库，通常会自动回滚；若已打开，按恢复通知保留路径取回上一版本副本。
4. 需要回退时：退出所有 ClipboardX 进程，确认无 `clipboardx`/`clipboardx-daemon` 残留，将 `.cbx-prev` 恢复为原文件名（去掉后缀）或把 `.old` 替换回原可执行文件/`.app`；保留用户数据目录不动（旧版本可能无法读取更高 schema，见兼容矩阵）。
5. 检查 `update-session.lock` 无残留进程占用；Windows 可用任务管理器/`Get-Process clipboardx*` 核对，Linux/macOS 用 `ps` 核对。
6. macOS helper 异常：检查 detached helper 日志与 `.app` 备份目录状态；不要同时手工替换正在被 helper 交换的 bundle。

---

## 5. 构建、测试与发布检查清单

### 5.1 提交前本地门禁（Windows PowerShell）

```powershell
cargo fmt --all -- --check
cargo check --workspace --all-targets
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy -p cbx-app --bin clipboardx-daemon --no-default-features -- -D warnings
cargo test --workspace --all-targets
cargo test -p cbx-model --test architecture_axioms
```

- 额外确认守护闭包不含 UI/GPU 依赖（静态检查 + 构建）：

```powershell
cargo check -p cbx-app --bin clipboardx-daemon --no-default-features
cargo check -p cbx-runtime --no-default-features
cargo test -p cbx-model --test architecture_axioms
```

### 5.2 跨目标静态校验（非本机 OS）

改动触及 `crates/platform/cbx-platform-macos`、`crates/platform/cbx-platform-linux`、`cbx-updater`、`cfg(unix)` 分支或三端门面时，在 Windows 宿主机执行交叉 clippy（需先安装对应 Rust target）：

```powershell
cargo clippy --target aarch64-apple-darwin -p cbx-platform -p cbx-platform-macos -p cbx-platform-shared -p cbx-updater -- -D warnings
cargo clippy --target x86_64-apple-darwin -p cbx-platform -p cbx-platform-macos -p cbx-platform-shared -p cbx-updater -- -D warnings
cargo clippy --target x86_64-unknown-linux-gnu -p cbx-platform -p cbx-platform-linux -p cbx-platform-shared -p cbx-updater -- -D warnings
```

- 需要时可按同一 `--target` 追加受影响的业务 crate（如 `-p cbx-sync -p cbx-engine`），但不得把交叉 clippy 结果当作目标 OS 的运行期证据。
- 交叉 clippy 只是静态检查，**不能替代**真机 macOS/Linux 的窗口、托盘、辅助功能、Wayland 合成器、真实剪贴板与更新交换实测。

### 5.3 运行期验证（在目标桌面会话执行）

```powershell
cargo run -p cbx-app --bin clipboardx -- --diagnose
cargo run -p cbx-app --bin clipboardx -- --smoke-test
cargo run -p cbx-app --bin clipboardx -- --daemon-smoke-test
cargo run -p cbx-app --bin clipboardx -- --sync-webdav-once --data-dir .\tmp-sync
cargo run -p cbx-app --bin clipboardx -- --check-update-once --data-dir .\tmp-update
```

- 记录实际 OS/会话（Windows 版本、macOS 版本与签名状态、Linux X11/Wayland 合成器）、退出码与输出标记。
- 未在真机 macOS/Linux 实测的行为，必须在提交说明与测试报告中如实写明“未真机实测”，不得以交叉 clippy/无头测试代替声明。

### 5.4 发布前核对（Tag ≠ Release）

1. 工作区干净，无未跟踪临时文件；`git show --stat HEAD` 与提交说明一致。
2. 上述本地门禁、跨目标 clippy、目标平台冒烟全部完成并记录结果；`architecture_axioms` 通过。
3. 版本号同步更新：`Cargo.toml`（`workspace.package.version`）、`CHANGELOG.md` 与 `website/src/data/CHANGELOG.md` 完全一致（由文档公理校验）。
4. 若改动外部契约：同步更新 [compatibility-matrix.md](compatibility-matrix.md)、对应子系统文档、兼容夹具与测试。
5. 打 Tag 前 `git fetch --tags` 确认版本唯一；发版后确认 GitHub Actions 完整通过（`cancelled` 不算通过），Windows/macOS（`aarch64` & `x86_64`）/Linux 构建产物、`SHA256SUMS.txt` 与签名清单 `clipboardx-manifest.json` 已上传并标记为 `Latest`。

### 5.5 常见故障速查

| 现象 | 优先检查 | 处置 |
| :--- | :--- | :--- |
| 启动提示数据目录解析失败 | `storage-location.toml` 是否损坏/未来版本；`--data-dir`/环境变量/便携标记 | 按 §3.4 备份后恢复指针或移除外部覆盖 |
| 提示单实例锁获取失败 | 数据目录权限、只读介质、残留锁文件 | 修复目录权限；确认无残留进程；不要强删活跃锁 |
| 启动卡住或提示存储初始化超时 | 日志中的 storage init watchdog 告警（OS Keyring/文件锁） | 检查密钥环服务/锁文件；使用 `--diagnose` 确认密钥存储策略 |
| 剪贴板不捕获 | `--diagnose` 的剪贴板监听模式/权限；日志 watcher 重试告警；macOS 辅助功能权限 | 按 §1.1 定位平台 `clipboard.rs`；Linux Wayland 查看伴生桥/Portal 状态 |
| 自动粘贴无效 | 能力三态（无障碍/合成输入/前台窗口捕获）；目标是否提权 | 确认目标非提权、前台焦点已归还；Wayland 受限环境按 `TokenlessDirect` 或诚实降级 |
| 双进程 IPC 超时/AckUncertain | `worker_process.rs`/`worker_bridge.rs` 排队与断连日志；UI worker 是否崩溃退出 | 检查有界写队列/worker 日志；避免高频阻塞命令；必要时单进程复现 |
| 同步失败/限流 | `webdav_sync_status.json`、`webdav_sync.lock`、日志中脱敏错误摘要；`retry_after=` | 等待限流窗口；核对 HTTPS 端点与凭据存储；检查 `repo_meta.json`/`key_check.cxs` 一致性 |
| 更新校验失败 | 清单签名/URL/SHA-256、频道一致性、`update-recovery.json` | 重新从可信 Release 获取清单；按 §4.3 保留并恢复备份 |
| OCR 插件安装失败 | 插件 ID、Ed25519/SHA-256、归档清单闸门、`plugins/` 权限 | 校验插件包与签名；查看 `cbx-ocr` 侧错误码；不要绕过归档闸门 |
| 设置页能力开关不可用 | `PlatformCapabilities` 三态及原因文案 | 不要伪造能力；按能力状态优化引导或降级提示 |

---

## 6. 文档同步检查清单

改动行为、接口、边界或外部契约后，同一提交内逐项确认：

- [ ] 受影响子系统文档（`docs/subsystems/*.md`）与 `docs/subsystems/README.md` 索引已同步。
- [ ] 外部契约变化已更新 `docs/architecture/compatibility-matrix.md` 与对应金样夹具/测试。
- [ ] 架构边界/公理变化已更新 `docs/architecture/overview.md`、`docs/architecture/extension-guide.md`、`AGENTS.md` 与 `crates/cbx-model/tests/architecture_axioms.rs`。
- [ ] `docs/architecture/standards-verification.md` 涉及新协议/标准时同步补核验行（不擅自放宽状态）。
- [ ] 所有相对 Markdown 链接与 `crates/...` 路径在磁盘上可解析（`cargo test -p cbx-model --test architecture_axioms` 会校验）。
- [ ] CLI 变化已同步 `cbx-model/src/cli_spec.rs`、`website/src/content/docs/{en,zh}/cli.md` 与 `--help`。
- [ ] 双语 locale 键与占位符保持对称；日志与诊断未引入敏感字段。
