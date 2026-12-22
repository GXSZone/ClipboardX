# 运行时、双进程 IPC、更新器与 OCR 闸门契约 (`docs/subsystems/runtime-ipc-and-updater.md`)

> 本文档定义 ClipboardX 声明式 CLI、双进程零 GPU 守护通信协议、受管后台线程、自更新替换流程及 OCR 插件归档安全边界。

---

## 1. 声明式 CLI 与启动流程

- [cli_options](../../crates/cbx-engine/src/paths.rs) 由声明式 [ALL_CLI_OPTION_SPECS](../../crates/cbx-model/src/cli_spec.rs) 唯一驱动，跳过可执行文件名，独立的 `--data-dir`、`--open-settings`、`--paste-slot` 与 `--start-macos-update` 各绑定下一词（即使该词以连字符开头）；未绑定的 `--` 与内部更新器命令 `--install-macos-update` 结束后续选项解析。
- 数据目录采用最后一个非空覆盖值。[模式识别](../../crates/cbx-daemon/src/daemon/mod.rs) 与 [重启参数构造](../../crates/cbx-daemon/src/daemon/launch.rs) 共用同一解析规则，主程序与守护进程入口保持一致。
- **薄入口与模式归属**：`cbx-app` 仅保留 `src/main.rs` 与 `src/daemon_main.rs` 两个入口；GPUI 启动、早期 CLI 分发（`--ui-worker`/`--check-update-once`/`--sync-webdav-once`/伴生桥/`--daemon-smoke-test`/`--smoke-test`）与单实例/守护委托位于 [startup.rs](../../crates/cbx-ui-shell/src/startup.rs)，原生冒烟流程位于 [smoke.rs](../../crates/cbx-ui-shell/src/smoke.rs)，无头一次性更新/同步实现位于 [cli_ops.rs](../../crates/cbx-runtime/src/cli_ops.rs)。

---

## 2. 双进程 IPC v2 与有界写线程

- **帧边界与抗驱动噪声**：双进程 stdio 管道线协议由纯安全 `cbx-ipc` 包装载，[ipc.rs](../../crates/cbx-ipc/src/ipc.rs) 中统一经 `read_next_ipc_frame` 按原始字节流扫描（上限 `MAX_IPC_FRAME_BYTES = 32 MiB`，退出前零化缓冲），忽略图形或输入法驱动向 `stdout` 混入的非 UTF-8 字节而不切断管道。
- **命令与通知类型隔离**：`WorkerToDaemonMsg` 在类型层拆分为强制回执的 `Command { req_id, command: DaemonCommand }`、被动查询 `QueryVaultDek { req_id }` 与单向 `Notice { notice: DaemonNotice }`（协议版本 `WORKER_IPC_PROTOCOL_VERSION = 2`）。
- **单一分发与防陈旧执行**：[ipc_dispatch.rs](../../crates/cbx-daemon/src/daemon/ipc_dispatch.rs) 在 `!is_current` 时入口直接返回，已退休 worker 的滞后命令不再执行；所有 `DaemonCommand` 在唯一出口统一发送 `Ack`。
- **非阻塞有界写通道**：[worker_bridge.rs](../../crates/cbx-runtime/src/daemon/worker_bridge.rs) 与 [worker_process.rs](../../crates/cbx-daemon/src/daemon/worker_process.rs) 使用有界写队列与专用 writer thread，UI 主线程与守护主循环不得在写锁内阻塞；逐帧 ACK 超时返回 `AckUncertain` 以便上层区分未送达与送达状态不确定；写帧等待超时同样按不确定处理（帧仍在队列中可能被刷出），`send_command` 继续等待关联 ACK 后才返回结果或 `AckUncertain`。

---

## 3. 受管后台线程、自愈与配置落盘

- **统一线程监督原语**：[worker_supervisor.rs](../../crates/cbx-runtime/src/runtime/worker_supervisor.rs) 提供 `spawn_named_worker`、编译期强制提供错误处理回调的 `spawn_tracked_task`，以及带原子 `needs_respawn` 标记与弱回通知句柄 `ActorWeakSender` 的 `SelfHealingActor`。生产代码禁止用 `let _ =` 或 `.ok()` 丢弃 OS 线程创建错误。
- **单进程调度收敛与静置自愈**：单进程周期更新检查并入 [maintenance_worker.rs](../../crates/cbx-runtime/src/runtime/maintenance_worker.rs) 的最小截止时间统一调度器，减少常驻睡眠线程；`AppRuntime::poll_background_supervisors` 接入外壳自适应心跳，在瞬态 `EAGAIN` 解除后静置期间即可自动恢复维护与同步线程；机密剪贴板写入前必须通过 `ensure_running()` 门禁（Fail-Closed）。
- **重载路径与启动同构**：[apply_daemon_config_reload](../../crates/cbx-daemon/src/daemon/config_reload.rs) 在重载/回滚热键时使用与启动一致的 `caps.portal_global_shortcuts` 判定，Wayland portal 的阻塞 D-Bus 注册/绑定不在 daemon 主循环执行；`ActiveUiWorker::send` 仅在管道断开时返回 false，队列短暂满按背压有限重试，不退休健康 worker。
- **同步与配置一致性**：
  - [sync_worker.rs](../../crates/cbx-runtime/src/runtime/sync_worker.rs) 在 `sync_in_flight_depth > 0` 时阻塞等待而不再自旋；
  - daemon 的 `HistoryMutated` 仅当 engine revision 实际变化时才记录本地变更，auto-sync pull 后同步更新 `last_seen_revision`；
  - 配置重载仅在 `active_ocr_plugin` 变化时释放或刷新 OCR 暖进程；
  - [ConfigPersister](../../crates/cbx-runtime/src/runtime/config_persister.rs) 的 `pending_startup` 仅在配置落盘且 OS 开机自启同步均成功后清除；任一步失败时保留待办并在下次 flush 重试，错误经 `flush` 返回给调用方；支持单调世代刷新与内联落盘兜底。
  - [HostClient::sync_config_reloaded](../../crates/cbx-runtime/src/runtime/host_client.rs) 返回 `ConfigSyncError::{PersistFailed, AckUncertain}`：写盘失败时 [update_config](../../crates/cbx-runtime/src/runtime/mod.rs) 回滚内存到旧快照；写盘已成功但 daemon `ReloadConfig` ACK 超时/断连时保留与磁盘一致的新快照并弹出提示，不再单方面回滚内存造成 UI/磁盘/daemon 三方不一致。
  - 配置演进与失败语义（[config.rs](../../crates/cbx-engine/src/config.rs)、[settings.rs](../../crates/cbx-model/src/settings.rs)）：`AppConfig` 各子结构 `#[serde(default)]`，缺失字段取默认值、未知字段被忽略（向前兼容）；`ConfigStore::load_existing_readonly_for_os` 对缺失文件返回 `Ok(None)` 且不落盘，对类型错误/语法损坏的 `config.toml` 返回 `ErrorCode::Config` 且不改写文件（Fail-Closed）；`load_or_default` 的损坏恢复先备份为 `config.toml.corrupt.<ts>.bak` 再重置默认；`window-state.toml` 与 `config.toml` 完全隔离，损坏时备份并重置窗口几何、不触碰 `config.toml`。`save` 只写 `config.toml`（窗口几何 `skip_serializing`），非默认窗口几何写入独立的 `window-state.toml`。

---

## 4. 自更新、重启与 OCR 归档安全闸门

- **清单验签与原地原子替换**：
  - [github.rs](../../crates/cbx-updater/src/github.rs) 拒绝缺少顶层 `manifest_signature_hex` 的 schema v1 manifest；
  - [dual_tar.rs](../../crates/cbx-updater/src/dual_tar.rs) 支持 Linux `.tar.gz` 双二进制（`clipboardx` + `clipboardx-daemon`）成对校验与累计提取预算控制，按先守护进程后 UI 的顺序原子覆盖，`.old` 备份延后至同版本/同协议 `Ready` 握手后清理；
  - [installer.rs](../../crates/cbx-updater/src/installer.rs) 单二进制更新先做 hardlink 优先、原子 copy 回退的快照而不再提前移走 live 路径；
  - 原地替换二进制或 Linux AppImage 统一返回 `UpdateApplyOutcome::SwappedPendingExitRelaunch`，由宿主在依次释放 `startup_guard`、`log_guard` 与 `instance_guard` 后，经 [relaunch_if_requested](../../crates/cbx-daemon/src/daemon/launch.rs) 剥离 `.cbx-prev` 后缀并恢复 Clean-Room 环境再拉起继任进程。
  - [copy_then_atomic_rename](../../crates/cbx-updater/src/installer.rs) 的 `remove_source` 参数区分暂存安装与快照：单二进制与双二进制的 `snapshot_live_binary_to_backup` 在 `hard_link` 不受支持而回退复制时传 `false`，确保 live 可执行文件永不被快照回退删除。
- **OCR 插件 ID 与归档前置安全闸门**：
  - [validate_plugin_id](../../crates/cbx-ocr/src/catalog.rs) 只接受单个 `Component::Normal` 且不含路径分隔符的插件 ID（拒绝空串、`.`、`..`、尾随点、Windows 保留设备名及含 `/`、`\` 的输入），`uninstall`、安装目录与 `list_installed` 复用同一校验；
  - [normalized_archive_relative_components](../../crates/cbx-ocr/src/archive_gate.rs) 是 ZIP、7z、tar 归档条目的唯一路径校验入口，拒绝控制字符、绝对路径/盘符、`..`、尾随空格/点、Windows 保留设备名、非法字符及归一化小写重复条目（7z 技术清单同时拒绝重复 `Path` 字段）；
  - 7z/tar 列表与解压统一走有界超时与 stdout 上限执行；OCR worker 以独立进程组启动，释放或读取线程启动失败时终止整个进程组，防止孙进程滞留管道导致读线程阻塞。
