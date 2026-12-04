# ClipboardX 工程规范与架构宪章 (`AGENTS.md`)

> 本文件为 ClipboardX 仓库的最高工程与 UI 设计契约。所有开发、重构、测试与代码审查必须严格遵守。

## 0. 工程协作与经验沉淀入口

- **改动代码前必读**：[LESSONS.md](LESSONS.md)（按日期计次演进的实战踩坑库；同一问题出现 ≥3 天即晋升规范/机器门禁）。
- **代码规范与强验收门禁**：[docs/code-standards.md](docs/code-standards.md)（一提交一目标、故意打坏红绿验收、多 Agent worktree 防撞、Commit Body 审计留痕、Tag ≠ Release）。
- **子系统契约文档**：[docs/subsystems/README.md](docs/subsystems/README.md)（含 [11-Crate 物理隔离契约](docs/subsystems/platform-isolation.md)；改子系统边界须同提交同步更新）。
- **社区 PR 安全熔断与致谢**：[docs/contributors.md](docs/contributors.md)（Harm-First 安全预检、分级署名与人工裁决边界）。

---

## 1. 产品定位

- **目标平台**：Windows / macOS / Linux（Windows 与 macOS 体验优先；Linux X11 全功能支持，Wayland 原生协议优先 + 优雅降级）。
- **核心原则**：纯离线单机、MIT 开源、极速无感直贴、双库全量透明加密（`history.db` + `vault.db`）、系统原生 + 按需插件化 OCR、零后台遥测。

---

## 2. 11-Crate 物理隔离六边形架构与严格 DAG 依赖

```text
ClipboardX/
├── Cargo.toml                           # Workspace 配置与强制 lint（11 个成员 crate）
├── rustfmt.toml                         # 统一格式化配置
├── locales/                             # 编译期嵌入 i18n (zh-CN.yml / en-US.yml)
├── assets/                              # 图标、品牌资源与内嵌字体
└── crates/
    ├── clipboardx-model/                # [SSOT][forbid(unsafe)] 领域模型、强类型枚举、PlatformCapabilities、DisplaySession、SelfUpdateStrategy、ThemeTokens、配置 Schema、Port Traits、领域错误
    ├── clipboardx-platform-shared/      # [forbid(unsafe)] 纯安全共享基座：6 大正交 Trait + 几何/多屏坐标/窗口角色/单实例锁/隐私标记/拖放编解码/键位算法
    ├── clipboardx-platform-win/         # [unsafe 隔离区] Windows Win32/DWM/OLE/WH_KEYBOARD_LL（focus/input/hotkey_hook/window/transition/display/drag_ole/system）
    ├── clipboardx-platform-macos/       # [unsafe 隔离区] macOS AppKit/CGEvent/AX/NSScreen（objc_bridge/focus/input/window/display/drag_cocoa/system）
    ├── clipboardx-platform-linux/       # [unsafe 隔离区] Linux X11(dlopen libX11/libXrandr/libXtst 零 enigo) + Wayland（x11_dl/focus/input/window/display/drag_xdnd/system）
    ├── clipboardx-platform/             # [forbid(unsafe)] 纯安全统一门面：按 cfg(target_os) 仅链接当前平台 OS crate；提供序列号防自回环、粘贴前验靶、Wayland 轻量防风暴、热键状态机与托盘
    ├── clipboardx-storage/              # [forbid(unsafe)] 加密持久化：SQLCipher 双库、CAS XChaCha20 Blob、缩略图缓存、密钥环与信封加密
    ├── clipboardx-core/                 # [forbid(unsafe)] 纯业务逻辑：内容解析、多维检索(FTS5/拼音/正则/模糊)、去重淘汰、Ditto 迁移、.cbx 归档
    ├── clipboardx-ocr/                  # [forbid(unsafe)] OCR 适配器：系统原生 + 在线/本地插件管理 + 子进程池
    ├── clipboardx-updater/              # [forbid(unsafe)] 三端零胶水更新闭环：Releases 签名清单、Ed25519 验签、SHA-256 校验、策略探测与原子替换/事务回滚
    └── clipboardx-app/                  # [forbid(unsafe)] GPUI 桌面端：消费 PlatformCapabilities 与 shell/policy.rs，业务/UI 层零 #[cfg(target_os)]（shell/ 壳层与弹窗几何编排、history/ 列表动作对话框与 preview/ 多模态预览、vault/、settings/、theme/）
```

**严格 DAG 依赖边（严禁反向、越层或循环依赖）**：
- `clipboardx-model`：不依赖任何内部 crate。
- `clipboardx-storage`、`clipboardx-ocr`、`clipboardx-platform-shared`：仅依赖 `clipboardx-model`。
- `clipboardx-platform-win`、`clipboardx-platform-macos`、`clipboardx-platform-linux`：仅依赖 `clipboardx-model` 与 `clipboardx-platform-shared`；**三端 OS crate 之间严禁互相依赖**。
- `clipboardx-platform`：依赖 `clipboardx-model`、`clipboardx-platform-shared`，且通过 `[target.'cfg(...)'.dependencies]` 仅条件链接当前目标平台的单个 OS crate（`clipboardx-platform-{win,macos,linux}`）。
- `clipboardx-updater`：仅依赖 `clipboardx-model` 与 `clipboardx-platform`。
- `clipboardx-core`：仅依赖 `clipboardx-model` 与 `clipboardx-storage`。
- `clipboardx-app`：仅依赖 `clipboardx-model`、`clipboardx-core`、`clipboardx-storage`、`clipboardx-platform`、`clipboardx-ocr` 与 `clipboardx-updater`；**严禁直接依赖三端 OS crate 或 `clipboardx-platform-shared`**。

### 2.1 三端差异隔离与单点排障映射表

> **核心隔离铁律**：平台差异被物理锁定在各自的 OS crate 内，通过 `clipboardx-platform-shared` 的 6 大正交 Trait（`SystemBackend` / `FocusBackend` / `InputBackend` / `WindowBackend` / `DisplayBackend` / `DragBackend`）与 `clipboardx-model::PlatformCapabilities` 向上收敛——**修改任一端问题绝不牵动核心业务与其他两端**。

| 平台 / 层级 | 故障域 / 差异点 | 唯一改动入口文件 |
| :--- | :--- | :--- |
| **Windows** | `WH_KEYBOARD_LL` 全局热键与系统保留键（`Win+V`）录制 | `crates/clipboardx-platform-win/src/hotkey_hook.rs` |
| **Windows** | `SendInput` 原子粘贴/连填、物理键鼠状态轮询 | `crates/clipboardx-platform-win/src/input.rs` |
| **Windows** | 前台窗口捕获/恢复/验靶、插入符（Caret）位置与运行应用枚举 | `crates/clipboardx-platform-win/src/focus.rs` |
| **Windows** | 透明阴影、`WM_NCHITTEST` 穿透、无边框拖放缩放与置顶角色 | `crates/clipboardx-platform-win/src/window.rs` |
| **Windows** | DWM Cloak + 冻帧幕布零撕裂原子窗口切换 | `crates/clipboardx-platform-win/src/transition.rs` |
| **Windows** | OLE `DoDragDrop` / `IDataObject` 跨应用原生拖出 | `crates/clipboardx-platform-win/src/drag_ole.rs` |
| **Windows** | 多屏 HiDPI 工作区、剪贴板序列号/保密格式与单实例 Mutex | `crates/clipboardx-platform-win/src/{display,system}.rs` |
| **macOS** | Objective-C / AppKit / CG / AX FFI 桥接与内存守卫 | `crates/clipboardx-platform-macos/src/objc_bridge.rs` |
| **macOS** | 外部应用焦点激活/验靶、AX 插入符查询与运行应用枚举 | `crates/clipboardx-platform-macos/src/focus.rs` |
| **macOS** | 无 Dock 驻留（`Accessory`）、全屏 Spaces 置顶与窗口边界 | `crates/clipboardx-platform-macos/src/window.rs` |
| **macOS** | `CGEvent` 原子粘贴/按键、`AXIsProcessTrusted` 实时权限探测 | `crates/clipboardx-platform-macos/src/input.rs` |
| **macOS** | 异构 Retina 多屏每屏 `backingScaleFactor` 工作区换算 | `crates/clipboardx-platform-macos/src/display.rs` |
| **macOS** | `NSDraggingSession` 原生拖出、`NSPasteboard` 序列号/UTI 与 `renamex_np` | `crates/clipboardx-platform-macos/src/{drag_cocoa,system}.rs` |
| **Linux** | `libX11` / `libXrandr` / `libXtst` 动态 `dlopen` 符号与错误处理 | `crates/clipboardx-platform-linux/src/x11_dl.rs` |
| **Linux** | XTest 原子粘贴（零 `enigo`）与 `XQueryKeymap` / `XQueryPointer` | `crates/clipboardx-platform-linux/src/input.rs` |
| **Linux** | XDND v5 源协议跨应用原生拖出 | `crates/clipboardx-platform-linux/src/drag_xdnd.rs` |
| **Linux** | EWMH 焦点/验靶、无边框拖放缩放与 XRandR 多屏工作区 | `crates/clipboardx-platform-linux/src/{focus,window,display}.rs` |
| **Linux** | X11 / XWayland / 纯 Wayland 能力分级与 X11 `TARGETS` 保密探测 | `crates/clipboardx-platform-linux/src/system.rs` |
| **三端凭据策略** | 三端凭据保管策略探测（`SecretStorePolicy`：Win 凭据库 / macOS 签名 `TeamIdentifier` / Linux D-Bus Secret Service） | `crates/clipboardx-platform-{win,macos,linux}/src/system.rs` |
| **共享基座** | 6 大正交 Trait 契约、几何算法、角色互斥表、保密标记表、拖放编解码 | `crates/clipboardx-platform-shared/src/{traits,geometry,window_roles,privacy_markers,drag_codec,keymap,single_instance}.rs` |
| **纯安全门面** | 序列号防自回环、Wayland 轻量防风暴、粘贴前验靶、双模热键状态机 | `crates/clipboardx-platform/src/{clipboard,privacy,bridge,hotkey}.rs` |
| **UI 策略层** | 能力驱动的 UI 差异（阴影边距、缩放/贴纸拖动方式、快捷键文案） | `crates/clipboardx-model/src/capabilities.rs`、`crates/clipboardx-app/src/shell/policy.rs` |

---

## 3. 单一事实来源（SSOT）与工程原则

1. **SSOT 唯一定义**：`FilterTab`、`SmartSubtype`、`ShortcutAction`、`ThemeTokens`、`AppConfig` 与 `DomainError` 均唯一定义在 `clipboardx-model`，严禁在其他 crate 复制枚举值、魔法字符串或颜色常量。上层一律使用穷尽 `match` 消费。
2. **务实抽象**：仅对多平台/多后端端口定义 Trait（`PlatformBridge`、`OcrProvider`、`SecretStore`、`UpdateVerifier`）；单一实现（`HistoryStore`、`VaultStore`、`CbxArchive`、`ContentInspector`）直接编写具体 `struct`，禁止无意义套壳。
3. **一步到位重构**：直接破坏式替换旧类型与旧字段，严禁保留过渡 shim、废弃别名或死代码。
4. **极简依赖**：纯算法逻辑（颜色空间与 WCAG 对比度、URL 拆解、时间戳格式化、Base64/JWT 解码、单实例锁等）采用零重依赖的标准 Rust 实现。

---

## 4. 代码质量门禁（Rust 2024）

- **强制配置**：`edition = "2024"`，`rust-version = "1.89"`。
- **生产代码 Lint**：`clippy::unwrap_used = "deny"`、`clippy::expect_used = "deny"`、`clippy::panic = "deny"`、`clippy::todo = "deny"`、`clippy::unimplemented = "deny"`。
- **内存安全**：全仓 `unsafe_code = "forbid"`，唯一允许 `unsafe` 的物理隔离例外区收紧为 `crates/clipboardx-platform-{win,macos,linux}/`（其余 8 个 crate 全部强制 `#![forbid(unsafe_code)]` 且源码零 `unsafe`），且每块 `unsafe` 必须附带 `// SAFETY: ...` 不变式说明；密钥与口令字节统一使用 `zeroize::Zeroizing<...>`；剪贴板临时写回与还原操作必须封装 RAII Guard。
- **错误处理与日志**：统一使用 `thiserror` 强类型错误与 `?` 传播；`tracing` 日志严禁输出剪贴板明文、账号或密码。
- **注释与仓库洁净规范**：注释只说明代码明确意图与非显而易见的原因，不夹杂无关信息；**严禁在仓库中提交 `docs/superpowers/` 等过程性 AI 文档**；严禁引入 `enigo` 依赖或在 `clipboardx-app` 业务/UI 层散落 `#[cfg(target_os)]`（仅允许 `shell/policy.rs` 与 `main.rs` 顶部 `windows_subsystem` 声明）。
- **提交前门禁**：`cargo check --workspace --all-targets`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` 必须全绿无警告，禁止通过 `#[allow(...)]` 绕过；其中 `crates/clipboardx-model/tests/architecture_axioms.rs` 自动强制校验：11-crate 无环 DAG、`unsafe` 物理隔离、全仓生产代码零 `#[allow(clippy::*)]`、全仓单文件 `<= 2,500` 行零豁免门禁、零 `enigo`、应用/存储层零 `target_os` 泄漏、品牌资产 SSOT、核心治理与子系统文档在位及禁止 `docs/superpowers/`。
- **测试组织**：单元测试内联于源码底部 `#[cfg(test)] mod tests`；集成/契约测试置于各 crate 的 `tests/` 目录。

---

## 5. UI 像素级规范（SSOT）

### 5.1 零描边色阶美学
- 非图标元素 **100% 零描边（`0px border`）**，仅通过 **4 级表面色阶（`bg/window` → `bg/surface` → `bg/elevated` → `bg/code`）**、圆角嵌套与双层环境投影建立层次。

### 5.2 窗口尺寸与布局参数 (`px`)

| 视图形态 | 尺寸 | 圆角 | 核心参数 |
| :--- | :--- | :--- | :--- |
| **双栏主面板** | `680 × 420` | `14` | 顶栏 `38`；筛选条 `29`；左列 `246`（row 高 `40`, radius `8`, 标块 `22×22` radius `6`）；右预览卡 `410`（radius `10`）；底栏 `27` |
| **简洁单栏** | `328 × 420` | `14` | 顶栏 `36`；筛选条 `29`；单列 row `312 × 40`；底栏 `27` |
| **设置中心** | `680 × 420` | `14` | 左侧导航 `164`（项高 `30`, radius `7`）；右侧内容区 `492`（radius `10`, 内嵌卡片 radius `9`） |
| **侧边动画** | `680 ↔ 328` | `14` | `180ms`，`cubic-bezier(0.22, 1.0, 0.36, 1.0)`，记忆上次展开态 |
| **悬浮投影** | — | — | 主投影 `offset(0, 18) blur 40 spread -6`（Night `40%` / Light `24%`）；贴合投影 `offset(0, 4) blur 10`（Night `16%` / Light `10%`） |

### 5.3 双模式主题色表

| Token | Night | Light | 用途 |
| :--- | :--- | :--- | :--- |
| `bg/window` | `#14171D` | `#FBFCFE` | 悬浮窗外壳背景（极净白瓷） |
| `bg/surface` | `#1B1F27` | `#FFFFFF` | 预览卡 / 设置内容区 / 外置悬浮卡表面 |
| `bg/input` | `#1A1E26` | `#F3F6FA` | 顶栏搜索输入微凹槽 |
| `bg/elevated` | `#232833` | `#F0F4F9` | 胶囊按钮 / 键帽 / 缩略图底 |
| `bg/hover` | `#2B313E` | `#F2F6FC` | 悬停态底色 |
| `bg/selected` | `#223452` | `#E8F1FF` | 列表/导航选中高亮 |
| `bg/code` | `#111419` | `#F7F9FC` | 代码井 / 预览井 / 分段底槽 |
| `text/primary` | `#F1F5F9` | `#0F172A` | 主标题、正文、主值 |
| `text/secondary` | `#94A3B8` | `#475569` | 副标题、次要文字 |
| `text/muted` | `#64748B` | `#738296` | 时间、来源、说明 |
| `accent/blue` | `#3B82F6` | `#2563EB` | 主强调色、主动作按钮 |
| `accent/blueSoft` | `#1B2F4D` | `#DBEAFE` | 激活筛选标签、信息徽章底 |
| `accent/green` | `#22C55E` | `#16A34A` | 加密状态、有效提示 |
| `accent/greenSoft` | `#122D21` | `#DCFCE7` | 绿色柔底胶囊 |
| `accent/amber` | `#F59E0B` | `#D97706` | 账号 / 警告徽章强调 |
| `accent/amberSoft` | `#312512` | `#FEF3C7` | 琥珀柔底胶囊 |
| `accent/purple` | `#A78BFA` | `#7C3AED` | 图片 / OCR 徽章强调 |
| `accent/purpleSoft` | `#261E42` | `#EDE9FE` | 紫色柔底胶囊 |
| `accent/red` | `#EF4444` | `#DC2626` | 危险 / 删除 / 错误提示 |

### 5.4 字体与排版
- **字体**：UI `Noto Sans SC`（或系统回退字体）+ 等宽 `Fira Code`。
- **字号**：弹窗主标题 `15px Bold`；搜索输入 `13px`；列表标题 `12px Medium`；副标题/元标签/按钮 `10px~11px`；小徽章 `9px Bold`；色卡主值 `18px Bold`。
