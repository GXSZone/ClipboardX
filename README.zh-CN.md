<div align="center">

<img src="assets/brand/app_icon.svg" width="88" height="88" alt="ClipboardX 品牌图标" />

# ClipboardX

[English](README.md) · 简体中文

<p align="center" style="display: flex; justify-content: center; align-items: center; gap: 6px; flex-wrap: wrap;">
  <a href="https://github.com/GXSZone/ClipboardX/releases/latest" style="display: inline-flex; align-items: center;"><img src="https://img.shields.io/github/v/release/GXSZone/ClipboardX?style=flat-square&amp;color=3B82F6" width="94" height="20" alt="Release" style="display: inline-block; vertical-align: middle;" /></a>
  <a href="https://github.com/GXSZone/ClipboardX/blob/main/LICENSE-MIT" style="display: inline-flex; align-items: center;"><img src="https://img.shields.io/badge/License-MIT-22C55E?style=flat-square" width="82" height="20" alt="License: MIT" style="display: inline-block; vertical-align: middle;" /></a>
  <a href="https://www.rust-lang.org/" style="display: inline-flex; align-items: center;"><img src="https://img.shields.io/badge/Rust-2024%20Edition-F59E0B?style=flat-square" width="114" height="20" alt="Rust" style="display: inline-block; vertical-align: middle;" /></a>
  <a href="https://github.com/GXSZone/ClipboardX/releases/latest" style="display: inline-flex; align-items: center;"><img src="https://img.shields.io/badge/Platform-Windows%20%7C%20macOS%20%7C%20Linux-A78BFA?style=flat-square" width="210" height="20" alt="Platforms" style="display: inline-block; vertical-align: middle;" /></a>
  <a href="https://linux.do/" style="display: inline-flex; align-items: center;"><img src="https://img.shields.io/badge/Community-LINUX%20DO-06B6D4?style=flat-square" width="138" height="20" alt="LINUX DO" style="display: inline-block; vertical-align: middle;" /></a>
</p>

[下载最新版安装包](https://github.com/GXSZone/ClipboardX/releases/latest) · [观看完整 50 秒有声宣传片](https://github.com/GXSZone/ClipboardX/releases/download/v0.1.0/clipboardx-promo-zh-preview.mp4)

<br />

<img src="assets/screenshots/promo-zh.gif" width="840" alt="ClipboardX 宣传片高光预览" />

</div>

---

## 界面预览（Apple Liquid Glass v2 · 先行版）

> 本分支 `feat/ui-apple-liquid-glass-v2` 为 Liquid Glass v2 独立先行分支，与稳定主分支 `main`（`v0.7.1`）完全分离。

| 双栏主面板：图片预览 & 离线 OCR | 双栏主面板：代码高亮 & 分组浮层 |
| :---: | :---: |
| ![双栏主面板：图片预览与离线 OCR](docs/preview/01-dual-panel-image-ocr.png) | ![双栏主面板：代码高亮与分组浮层](docs/preview/02-dual-panel-code-groups.png) |

| 简洁单栏悬浮窗：极速直贴 & 账号速查 | 账号保险箱：悬浮双栏凭证与自动连填 |
| :---: | :---: |
| ![简洁单栏悬浮窗](docs/preview/03-slim-panel-quick-paste.png) | ![账号保险箱](docs/preview/04-password-vault.png) |

| 设置中心：外观与双主题 | 桌面置顶贴纸全形态（图片 / 代码 / 色卡） |
| :---: | :---: |
| ![设置中心：外观与双主题](docs/preview/05-settings-appearance.png) | ![桌面置顶贴纸全形态](docs/preview/06-pin-stickers-hud.png) |

---

## 核心特性

- **纯原生的 Rust + GPUI 低内存占用**：原生 GPU 自绘渲染，本机实测待机胶囊态专用工作集约 **2.2 MB**，全场景交互（图片悬停弹窗、设置中心、OCR）峰值 **< 20 MB**。
- **悬浮窗 ↔ 贴边光感玻璃胶囊 & 唤起位置三选一**：失焦自动收拢为屏幕边缘 `38×58` 冰雾白磨砂胶囊，复制新内容时蓝绿流光脉冲提示，悬停即弹回、支持盲拖吸边；唤起主面板支持 **自动贴边 / 跟随鼠标 / 记住上次位置** 三种策略，`Ctrl + \` 可在双栏与简洁单栏间 `180ms` 弹性切换。
- **桌面贴纸 / 贴到屏幕（Pin to Screen）**：可将任意截图、文本/代码便签、文件列表或色卡贴到屏幕最顶层独立悬浮（支持多张贴纸同时置顶）；支持左键盲拖、滚轮缩放（`50% ~ 250%`）、`Ctrl + 滚轮` 调透明度（`30% ~ 100%`）、一键复制 / OCR、双击或 `Esc` 快速关闭，并可在设置中自定义贴纸默认透明度与收起行为。
- **全局等比缩放与自定义配色**：支持 `90% ~ 150%`（5% 步进）全局等比界面缩放，窗口宽高、字体、行高与留白同步放大，彻底告别高分屏拥挤；支持任意 `#HEX` 自定义 **面板底色** 与 **主题强调色**（内置多款护眼暖纸 / 低饱和色点），自动派生 4 级零描边色阶并通过 WCAG 对比度保护文字可读性。
- **双模热键与一步直贴**：`Alt + V`（macOS `Cmd + Shift + V`，Windows 支持可选接管 `Win + V`）短按常驻、长按松手即收（内置长按防连发与防搜索框漏字保护）；单击 / `Enter` 无感直贴原窗口，`Ctrl + 1~9` 极速盲贴前 9 条。
- **多维毫秒检索与智能预览**：融合 FTS5 全文、中文拼音首字母/全拼、模糊与正则（`/pattern/`）及前缀过滤（`type:image`、`app:chrome`）；自动解析代码、JSON、JWT、色值（WCAG / OKLCH）、URL（去追踪参数）与图片离线 OCR（支持 WinRT / macOS Vision 与子进程沙箱化离线 OCR 插件，可导入 RapidOCR PP-OCRv4 / PP-OCRv5 离线包）。
- **双库全量加密、账号保险箱与 Ditto 一键迁移**：`history.db` 与 `vault.db` 双库隔离，SQLCipher + 系统密钥环信封加密 + `XChaCha20-Poly1305` Blob 加密；支持 `账号 → Tab → 密码 → Enter` 一键连填并自动还原原剪贴板、密码管理器黑名单、**永不清理 / 不限条数**策略、**Ditto (`Ditto.db`)** 一键只读加密迁移、`.cbx` 加密备份、Linux 原生 Wayland 支持，100% 纯离线零遥测。

---

## 快捷键速查

| 快捷键 | 功能说明 |
| :--- | :--- |
| `Alt + V`（macOS：`Cmd + Shift + V`） | 智能双模呼出 / 收起（短按常驻，长按松手即收） |
| `Ctrl + \` | `180ms` 切换双栏 ↔ 简洁单栏 |
| `Ctrl + Alt + P` | 一键暂停 / 恢复剪贴板监听 |
| `Enter` / 左键单击 | 直接粘贴到原窗口（保险箱页为**一键连填**） |
| `Shift + Enter` | 纯文本粘贴（保险箱页为仅填密码） |
| `Ctrl + 1` ~ `Ctrl + 9` | 极速直贴第 1 ~ 9 条记录 |
| `Ctrl + T`（macOS：`Cmd + T`） | 将当前选中条目贴到屏幕（置顶桌面贴纸） |
| `Esc` | 清空搜索词，再按一次收起回到贴边胶囊或托盘（贴纸内为关闭贴纸） |

---

## 下载安装

前往 [GitHub Releases](https://github.com/GXSZone/ClipboardX/releases/latest) 获取全平台预编译安装包：

| 平台 | 安装包 |
| :--- | :--- |
| **Windows (x86_64)** | `clipboardx-windows-x86_64-setup.exe`（安装器） · `clipboardx-windows-x86_64-portable.zip`（便携版） |
| **macOS (Apple Silicon)** | `clipboardx-macos-aarch64.dmg` · `clipboardx-macos-aarch64.zip` |
| **Linux (x86_64)** | `clipboardx-linux-x86_64.AppImage` · `clipboardx-linux-x86_64.tar.gz` |

> **macOS 首次打开说明**：开源发布包采用 ad-hoc 签名（无付费 Apple 公证）。若从浏览器下载后 Gatekeeper 提示「无法打开 / 已损坏」，将 `ClipboardX.app` 拖入 `/Applications` 后在终端执行一次：
> ```bash
> xattr -dr com.apple.quarantine /Applications/ClipboardX.app
> ```

---

## 仓库架构

ClipboardX 采用 **44-Crate 物理隔离架构**与严格无环 DAG 依赖：18 个核心与上层 crate（领域模型、8 个纯安全平台契约、统一装配门面、双库与 Blob 存储、OCR、自更新、核心引擎、状态机、UI 原语与桌面应用）全部强制 `#![forbid(unsafe_code)]`；所有 OS 原生 FFI 物理隔离在 `crates/platform/{win,macos,linux}/` 下的 26 个单职责微 crate 中（彼此零横向依赖），并按目标平台条件编译链接；全平台实现 **零 `enigo`、零 `syntect`** 依赖，并通过 `PlatformCapabilities` 能力表、OS 序列号防自回环与粘贴前精准验靶实现三端原生解耦，修改单端单一能力零跨端牵连。

| 分层 / Crate 组 | 职责 |
| :--- | :--- |
| `cbx-model` | 唯一事实来源（SSOT）：领域模型、`PlatformCapabilities`、`HoverPopupSurfaceStrategy`、`DisplaySession`、`SelfUpdateStrategy`、主题色表、快捷键、配置 Schema 与自动化架构公理 |
| `crates/platform/contracts/cbx-plat-*`（8 个） | 纯安全正交平台契约：窗口外观、焦点与辅助弹窗、多屏显示、剪贴板、输入与热键、原生拖出、桌面集成（托盘/自启/唤醒 IPC）、系统能力（密钥环/电源/OCR/更新） |
| `crates/platform/win/cbx-win-*`（8 个） | Windows 物理隔离后端（`unsafe` 边界）：Win32/DWM/OLE、`WH_KEYBOARD_LL` 热键钩子、`SendInput` 原子粘贴、零依赖 COM OLE 拖出、Named Event 零轮询唤醒、WinRT OCR 与 `.exe/.old` 原子更新 |
| `crates/platform/macos/cbx-macos-*`（8 个） | macOS 物理隔离后端（`unsafe` 边界）：AppKit/CoreGraphics/AX、`CGEvent` 原子粘贴、卡片贴合原生阴影弹窗、全屏 Spaces 浮层、`NSDraggingSession` 拖出、Vision OCR 与 `.app` 整包事务更新 |
| `crates/platform/linux/cbx-linux-*`（10 个） | Linux 物理隔离后端（`unsafe` 边界）：共享显示/桌面/系统 + X11 `dlopen` `libX11`/`libXrandr`/`libXtst` 与 XDND v5 + Wayland 协议后端 |
| `cbx-platform-bundle` | 纯安全统一平台装配门面（仅按目标 OS 条件链接对应微 crate 组并装配 `PlatformBundle`） |
| `cbx-storage-blob` · `cbx-storage-sqlite` | 加密持久化：SQLCipher 双库（`history.db` + `vault.db`）、CAS `XChaCha20-Poly1305` 存储与策略驱动密钥存储 |
| `cbx-engine` · `cbx-shell-fsm` | SoA 热索引与单写者无锁 `RenderSnapshot` 发布、内容解析、去重淘汰、`.cbx` 加密归档与纯函数壳层/焦点状态机 |
| `cbx-ocr` · `cbx-updater` | 系统原生 OCR 与子进程沙箱化离线插件；Ed25519 + SHA-256 验签的三端零胶水更新器 |
| `cbx-ui-primitives` · `cbx-app` | 瘦身 GPUI 原语（统一 `UiScale` 100%–140%、`GlassTokensCache`、精选本地 SVG 图标）与 `PlatformCapabilities` 驱动的桌面应用（`clipboardx` 主程序） |

---

## 构建与运行

```bash
# 启动桌面应用
cargo run -p cbx-app

# 运行全仓编译检查、Clippy 门禁与单元测试
cargo check --workspace --all-targets
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

---

## 开源协议

基于 [MIT License](LICENSE-MIT) 开源。
