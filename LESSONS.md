<!-- reviewed-through: 480649c (2026-12-07 11:15 +0800) -->
# ClipboardX 实战经验教训库 (`LESSONS.md`)

> 本文件记录已合入变更、社区 Issue 与多 Agent 协作中真实踩过的坑。**改动代码前必读。**
>
> **运作规则（经验进化飞轮）**：
> 1. 每次复盘近期提交时，重点审计三件事：**哪些改动很快被二次打补丁重修？哪些本不该合入？哪些验证过薄？**
> 2. 每条教训必须包含 **规则（Rule）→ 原因（Why）→ 铁证（Evidence：真实 Commit / Issue / 日期）→ `Seen`（在不同日期被复盘命中的次数）**。
> 3. **三犯入典**：同一模式在 **3 个不同日期** 反复出现时，将其晋升至 [docs/code-standards.md](docs/code-standards.md)，并优先转化为 `crates/clipboardx-model/tests/architecture_axioms.rs` 或单元测试的**机器强制门禁**。
> 4. **定期压缩防膨胀**：当历史条目过长时，将已固化的旧流水归档于 Git 历史，正文仅保留高信号速查规则，控制上下文开销。

---

## 活跃教训（按模块归类）

### 1. macOS 后台线程严禁调用依赖 HIToolbox 主队列断言的按键模拟库
- **规则**：macOS 的粘贴与按键模拟必须直接使用线程安全的原生 `CoreGraphics`（`CGEventCreateKeyboardEvent` + `CGEventPost`），全仓严禁引入 `enigo`。
- **原因**：`enigo` 在解析 `Key::Unicode('v')` 时会调用 `TISCopyCurrentKeyboardInputSource()`，在后台粘贴线程执行会直接触发 HIToolbox `_dispatch_assert_queue_fail` 导致 `EXC_BREAKPOINT (SIGTRAP)` 闪退。
- **铁证**：Issue `#2`、commit `a480885`、`569180b`、`e4640dc`（已固化为架构公理 `axiom_no_enigo_dependency_in_workspace`）。
- **Seen**：2（2026-12-03, 2026-12-04）

### 2. macOS 菜单栏常驻应用必须显式维持 `Accessory` 激活策略
- **规则**：macOS 启动与窗口收起/隐藏路径必须确保 `NSApp` 处于 `NSApplicationActivationPolicyAccessory`，避免 Dock 栏出现无响应的残留图标。
- **原因**：GPUI 窗口创建或激活过程可能将应用切回常规前台应用策略，导致主面板收起后 Dock 图标仍滞留且点击无响应。
- **铁证**：Issue `#2`、commit `a480885`、`50f6dd1`。
- **Seen**：1（2026-12-04）

### 3. macOS 自更新必须走 `.app` 整包原子事务，并守住超时与软链清理
- **规则**：macOS 不得做单二进制原地覆盖；必须 `ditto` 解压验签后同卷 `renamex_np(RENAME_SWAP)` 交换整包，启动等待必须设置有限超时（60s），清理暂存目录时同步清理悬空 `active` 软链，且全部事务状态机收敛在 `clipboardx-updater`。
- **原因**：仅替换 Mach-O 二进制会破坏 `.app` 整体签名；无上限轮询会导致升级 helper 永不退出；残留悬空软链会干扰下次更新探测。
- **铁证**：Issue `#6`、PR `#7`、commit `60dc37c`、`a480885`、`6fc658f`（已固化为 `axiom_no_macos_update_module_in_app`）。
- **Seen**：2（2026-12-04）

### 4. OS 凭据库稳定性属于平台能力，启动失败严禁静默退出
- **规则**：
  1. 严禁在 `clipboardx-storage` 或 `clipboardx-app` 里用 `#[cfg(target_os)]` 硬编码凭据存储差异；必须由三端 OS crate 在 `PlatformCapabilities.secret_store_policy` 动态探测（Windows 凭据库 / macOS 检测稳定 `TeamIdentifier` 区分正式签名与 ad-hoc / Linux 检测 D-Bus Secret Service 可用性）。
  2. `AppRuntime::bootstrap()` 失败时必须弹出跨平台原生错误框（`show_native_confirm_dialog`）展示具体原因与日志目录路径，严禁仅 `eprintln!` 后静默退出。
- **原因**：macOS 开源包使用 ad-hoc 签名时每次发版 `cdhash` 变化，导致 `login.keychain-db` 反复弹窗授权，拒权后从 Finder 启动完全无提示闪退；Linux 极简 WM（如 Niri/Hyprland）若未安装 keyring daemon 也会遇到同类启动失败。
- **铁证**：Issue `#10`、commit `d13de46` 及后续 `SecretStorePolicy` 架构演进（已固化为 `axiom_no_target_os_leak_in_storage`）。
- **Seen**：2（2026-12-04）

### 5. UI 状态展示必须消费真实后端能力探针，严禁“假就绪”
- **规则**：OCR 就绪态、自动粘贴、全局热键、原生拖放、自更新方式等所有平台相关 UI 展示与交互，必须统一消费 `OcrProvider::is_available()`、`PlatformCapabilities` 与 `SelfUpdateStrategy`，不得假设所有系统都具备同一能力。
- **原因**：Linux 无系统原生 OCR 时设置页仍显示「Native · 就绪」并静默跳过识别，误导用户。
- **铁证**：Issue `#5`、commit `a480885`、`51e9ba2`。
- **Seen**：1（2026-12-04）

### 6. 预览布局不得写死早期固定窗口尺寸，且缩略图与原图必须分层解耦
- **规则**：
  1. 自适应预览容器必须响应实际可用宽高并受原图逻辑像素上限约束，不得写死类似 `340×134` 的固定盒模型。
  2. 列表行缩略图（`thumb_ref`，320px）与主预览大图（`blob_ref` 原图）必须分层缓存；全尺寸原图缓存必须设定独立条目/字节上限并在隐窗/休眠时释放 GPU 纹理。
- **原因**：在可拉伸大窗和平铺 WM（Niri/Hyprland）下，写死尺寸造成大面积留白；主预览复用 320px 缩略图会导致“1:1 原图”与大窗自适应明显发糊。
- **铁证**：Issue `#9`、commit `51e9ba2`。
- **Seen**：1（2026-12-04）

### 7. Windows 宿主机改动非 Windows 平台代码必须交叉静态验证，并跟踪新版 Rust Clippy
- **规则**：修改 `clipboardx-platform-{macos,linux}`、`clipboardx-updater` 或条件编译分支后，必须在提交前使用 `clippy-driver --edition=2024 -D warnings` 模拟对应 `target_os` + `aarch64`/`x86_64` 编译检查；固定大小切片分块（含测试代码）统一使用 `as_chunks::<N>()`（禁用 `chunks_exact(N)`），C 字符串统一用 `c"..."` 字面量。
- **原因**：仅在本机 Windows 跑 `cargo clippy` 会跳过 macOS/Linux 条件编译分支；Rust 1.100 新增的 `clippy::chunks_exact_to_as_chunks` 已两次导致 CI `-D warnings` 爆红。
- **铁证**：commit `86eeda5`、`50f6dd1`、`569180b`、`4f8a2b2`。
- **Seen**：3（2026-12-04；已多次触发，新增代码含单测须全量遵守）

### 8. 多 Agent 并行协作与 Windows PowerShell 命令行纪律
- **规则**：
  1. 多 Agent 并发开发必须使用独立 git worktree，严禁跨会话共用索引或覆盖他人未提交改动；提交前必须核对 `git show --stat HEAD` 与 commit 说明完全一致。
  2. 在 Windows PowerShell 5.1 中发送含反引号的 Markdown（如 `gh issue comment`）必须使用单引号 here-string (`@' ... '@`)，严禁双引号包裹导致反引号被转义成 `\`。
- **原因**：双引号中反引号是 PowerShell 转义符，会导致 GitHub 评论排版错乱；共享索引极易串入其他会话的文件。
- **铁证**：Issue `#8` 评论排版修复、本次 11-crate 多波并行重构实践。
- **Seen**：1（2026-12-04）

### 9. 跨平台 CI 单测不得违背无头运行器、AppKit 主线程与 Apple Silicon `arm64e` 签名约束
- **规则**：
  1. Windows 单测不得假设无头 CI 运行器必然具备交互式窗口站（如 `GetClipboardSequenceNumber()` 无桌面会话时合法返回 `0` → `None`）。
  2. macOS 单测不得在 `cargo test` 工作线程调用强制 AppKit 主线程的 GUI 对象（如 `muda::Menu::new()`）；纯逻辑映射须独立拆测。
  3. macOS `.app` 签名集成测试不得复制系统自带二进制（如 `/usr/bin/true`）再 `codesign --force --sign -` 执行——须编译原生非 `arm64e` 测试桩二进制。
- **原因**：GitHub Actions `windows-latest` 无交互式 WinSta0 会话；`macos-15`（Apple Silicon）下 `muda` 断言主线程 panic，且系统二进制携带 `arm64e` slice，ad-hoc 重签后会被内核 AMFI 直接 `SIGKILL`。
- **铁证**：CI run `47350309145` / `47353502988`、commit `686b4ff`、`dce3255`。
- **Seen**：1（2026-12-04）

### 10. Windows 测试桩禁用 PowerShell 冷启动；macOS `flock` 必须用 RAII 显式 `unlock()`
- **规则**：
  1. Windows 单测模拟 stdio 子进程一律使用纯 `cmd.exe` 内建指令（`@echo off` / `echo` / `set /p`），严禁拉起 `powershell.exe`（高负载 CI VM 上 .NET CLR 冷启动动辄 15–20 秒，会击穿就绪超时）。
  2. macOS / Unix 上通过 `File::try_lock()` 获取的排他 `flock` 必须封装为 RAII Guard 并在 `Drop` 中显式调用 `File::unlock()`，不可依赖裸 `File` `close(2)` 解锁——避免同进程多线程并发 `posix_spawn` 短暂持有内核 `fileglob` 引用导致锁未立即释放。
- **原因**：CI `47361489260` 中 Windows `rapidocr_json_provider_parses_init_banner_and_codes` 因 PowerShell 冷启动超过 15 秒就绪超时失败；macOS `next_startup_retries_ready_cleanup_after_the_installer_exits` 因裸 `File` drop 撞上并行测试 `posix_spawn` 窗口导致 `discard_confirmed` 遭遇 `WouldBlock`。
- **铁证**：CI run `47361489260`、`crates/clipboardx-ocr/src/plugin.rs`、`crates/clipboardx-updater/src/macos_bundle.rs`。
- **Seen**：1（2026-12-04）

### 11. 发版铁律：必须先等 `main` 最终提交三端 CI 100% 全绿，再对同一 SHA 打 Tag
- **规则**：推送版本号升级或任何收尾提交至 `main` 后，严禁同步或提前推送 `vX.Y.Z` tag 触发 Release 流水线；必须确认该提交对应的 `windows-latest` / `macos-15` / `ubuntu-latest` 三端 CI 全部 `success` 后，再对同一 `HEAD` SHA 推送 Release tag。
- **原因**：版本号提交同步推 tag 会导致 CI 尚未通过（甚至失败）时就启动正式构建与发版流程。
- **铁证**：CI run `47361489260` 与已撤回的过早 Release run `47361517966`。
- **Seen**：1（2026-12-04）

### 12. Linux GPUI 应用严禁引入 GTK 托盘后端，且启动烟雾测试必须覆盖托盘生命周期
- **规则**：
  1. `tray-icon` 必须在根 `Cargo.toml` 声明 `default-features = false`，仅在 Linux 目标启用纯 Rust D-Bus `ksni` 特性，严禁启用依赖 GTK 初始化与主循环的 `libappindicator` / `muda-gtk3` / `muda-gtk4`。
  2. `--smoke-test` 必须执行与真实启动一致的托盘创建、动态标签同步与退出清理路径，严禁绕过 `ensure_tray_created()` 造成假绿。
- **原因**：GPUI 进程不初始化 GTK3 运行时，使用 `tray-icon` 默认 `libappindicator` 挂载原生菜单时会直接触发 `GTK has not been initialized` 导致 `SIGABRT`（退出码 `134`）；而 `v0.7.2` 烟雾测试因跳过托盘初始化漏过了该 100% 必现崩溃。
- **铁证**：Issue `#15`、PR `#16`（commit `480649c`）（已固化为 `axiom_linux_tray_uses_ksni_without_gtk_appindicator`）。
- **Seen**：1（2026-12-07）

### 13. Windows `GWLP_WNDPROC` 子类化必须按 HWND 独立映射并保留至 `WM_NCDESTROY` 完成
- **规则**：对 GPUI 窗口安装 `GWLP_WNDPROC` 子类化时，严禁用单槽全局静态变量缓存 `ORIG_WNDPROC`，也严禁在调用 `window.remove_window()` 后同步清空 `ORIG_WNDPROC`。必须使用每 HWND 独立转发映射表，并在 `WM_DESTROY` / `WM_NCDESTROY` 完整转发回原始 GPUI `WNDPROC` 后，仅于 `WM_NCDESTROY` 末尾移除该 HWND 条目。
- **原因**：GPUI 在 Windows 上将 `DestroyWindow(hwnd)` 延后到异步任务中执行；若在 `reset_own_window_hwnd()` 时提前清零 `ORIG_WNDPROC`，异步销毁触发的 `WM_DESTROY`/`WM_NCDESTROY` 会改走 `DefWindowProcW` 而被 GPUI 彻底漏接，导致死句柄永久滞留在 GPUI `raw_window_handles` 中，VSync 线程每帧刷屏 `ERROR : 无效的窗口句柄。 (0x80070578)` 并在句柄槽位复用或设备丢失时崩溃。
- **铁证**：Windows 11 崩溃诊断报告（单日 150 万行 `0x80070578` 刷屏 + `0xC0000409` 崩溃）、`crates/clipboardx-platform-win/src/window.rs`。
- **Seen**：1（2026-12-07）

### 14. 持 GPUI `&mut App` / `&mut Context` 借用期间严禁同步调用触发 `WndProc` 的 Win32 定位/激活 API
- **规则**：凡会同步向当前线程窗口派发 `WM_MOVE`、`WM_WINDOWPOSCHANGED`、`WM_DISPLAYCHANGE`、`WM_ACTIVATE` 或 `WM_SHOWWINDOW` 的 Win32 API（`SetWindowPos`、`ShowWindow`、`SetForegroundWindow` 等），严禁在 `ShellController` / `AppWorkspaceView` / `HoverPreviewPopupView` 持 `&mut App` 或 `&mut Context` 借用期间同步调用，必须通过 `cx.spawn(async move |...| { ... }).detach()` 延后至借用释放后执行，并辅以单调代号防旧异步任务覆盖新状态。
- **原因**：Win32 同步派发的 `WM_MOVE` / `WM_DISPLAYCHANGE` 会直接重入 GPUI 窗口过程并二次借用 `RefCell<AppCell>`：`on_moved` 触发 `RefCell already borrowed` 刷屏，而 `on_display_changed` 走 `AsyncApp::update` 裸 `borrow_mut()` 直接 `panic = "abort"`（Windows `__fastfail` `0xC0000409 / FAST_FAIL_FATAL_APP_EXIT`）。
- **铁证**：Windows 11 崩溃诊断报告（启动 254 行 `RefCell already borrowed` + 固定偏移 `0x943345` `0xC0000409` 崩溃）、`crates/clipboardx-app/src/shell/`。
- **Seen**：1（2026-12-07）

---

## 已晋升至 `docs/code-standards.md` / `architecture_axioms.rs` 的规则索引

- **全仓零 `enigo` 依赖** → `axiom_no_enigo_dependency_in_workspace`
- **Linux 托盘强制 KSNI、禁止 GTK / `libappindicator`** → `axiom_linux_tray_uses_ksni_without_gtk_appindicator`
- **`unsafe` 严格锁定在三端独立 OS Crate** → `axiom_unsafe_strictly_isolated_to_platform_os_crates`
- **应用层与存储层零 `target_os` 业务泄漏** → `axiom_no_target_os_leak_in_app`、`axiom_no_target_os_leak_in_storage`
- **严禁提交过程性 AI 草稿目录（`docs/superpowers/`）** → `axiom_no_process_docs_superpowers_directory`
- **中英文 i18n 100% 键对称** → `i18n_symmetry`
- **禁止常量 `chunks_exact(N)`（Rust 1.100 CI 兼容）** → `axiom_no_constant_chunks_exact_in_workspace`
