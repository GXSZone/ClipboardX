# 历史记录、交互和回归验证契约

## 置顶顺序与写入

活动记录的置顶序号从 1 连续递增。相同输入顺序下，移动只改变源和目标之间的序号，其他记录相对顺序保持；空位移（目标槽位等于原槽位）直接返回且不产生额外写盘或 `sync_oplog` 记录。单删和批删复用同一路径。[本地写入](../../crates/cbx-storage/src/history_maintenance.rs) 与 [逐条远端写入](../../crates/cbx-storage/src/history_sync.rs) 在事务中使用 `shift_pin_neighbors`。冲突合并也须释放被替代项的槽位。这个契约没有假设并发多端编辑会收敛。

[迁移](../../crates/cbx-storage/src/migrations.rs) 通过 `compact_pin_orders` 按旧序号和 ID 压实重复、稀疏和极大序号，并幂等维护带前导 `lifecycle_state` 的覆盖部分索引 `idx_items_pin_order` 与 `idx_items_unpinned_updated`（不依赖硬 `INDEXED BY` 提示），分别支持置顶列表/重排与 [record_paste_usage](../../crates/cbx-storage/src/history_repo.rs) 提升时间戳的 O(1) 短路查询，代价是索引空间和写入维护。

[性质与回归](../../crates/cbx-storage/tests/historical_bug_properties.rs) 使用独立向量核对操作序列、双向移动、旧库和哈希冲突。手工基准用 5 万条记录和 1024 条置顶，分别报告每组 32 次操作的均值。

```powershell
cargo test -p cbx-storage --test historical_bug_properties benchmark_pin_and_paste_moves_in_50k_history -- --ignored --nocapture
```

## 热索引与分页

[HotIndex](../../crates/cbx-engine/src/hot_index.rs) 保持 ID、槽位和排序表一一对应。重复 ID 以后一次输入为准，置顶、收藏、带分组或标签的项受保护。批量装载先选取保留集合，再建立掩码和排序表。受保护项可超过软上限。单项更新用二分定位，交换删除时同步修正槽位。

[引擎](../../crates/cbx-engine/src/engine/mod.rs) 从 SQLite 排序前缀和全部受保护记录构造部分镜像。`cold_ceiling` 保守地限制遗漏记录的最大时间与 ID 排序键；执行 `clear_unpinned` 清空未保护项时会同步清空 `cold_ceiling`，避免陈旧上界阻断后续快速路径。仅空查询、未指定分组且非收藏页可以走部分镜像快速路径，须取满一页且末项置顶或严格新于冷记录上界。无法确认时回到 SQLite。完整镜像无此限制。

[微基准](../../crates/cbx-engine/tests/perf_benchmarks.rs) 分开计量 5000 条中更新和删除各 500 次，以及 25000 条候选装载至 5000 条的耗时。输入构造在计时外，结果取五轮中位数。该基准不包含 SQL 和 UI。

```powershell
cargo test --release -p cbx-engine --test perf_benchmarks perf_hot_mutations -- --ignored --nocapture
```

## 冷搜索候选

[HistoryStore::query_direct_candidates](../../crates/cbx-storage/src/history_queries.rs)（`query_search_candidates` 直接委托至同一路径）只返回直接候选，避免把最近窗口的模糊命中当成全库结果。[冷查询搜索服务](../../crates/cbx-engine/src/cold_query.rs) 保留结构过滤，普通文本没有直接命中且长度不超过 24 个字符时流式扫描所有符合过滤条件的行。该路径最坏需要遍历全库。直接命中和长词不走此回退。

[冷热差分测试](../../crates/cbx-engine/tests/invariants_formal.rs) 比较查询结果，并用 246 条记录验证窗口两端的子序列命中。测试范围不保证任意长词或混合直接与模糊命中时的全局等价。

## 启动、双进程 IPC 与重启

[cli_options](../../crates/cbx-engine/src/paths.rs) 由声明式 [ALL_CLI_OPTION_SPECS](../../crates/cbx-model/src/cli_spec.rs) 驱动，跳过可执行文件名，独立的 `--data-dir`、`--open-settings`、`--paste-slot` 与 `--start-macos-update` 各绑定下一词，即使该词以连字符开头；未绑定的 `--` 与内部更新器命令 `--install-macos-update` 结束后续选项解析。目录采用最后一个非空覆盖值。[模式识别](../../crates/cbx-app/src/daemon/mod.rs) 与 [重启参数构造](../../crates/cbx-app/src/daemon/launch.rs) 共用该规则，两个可执行入口复用启动流程。

双进程 stdio 管道在 [ipc.rs](../../crates/cbx-app/src/daemon/ipc.rs) 中统一经 `read_next_ipc_frame` 按原始字节流扫描（上限 `MAX_IPC_FRAME_BYTES = 32 MiB`，退出前零化缓冲），过滤图形/输入法驱动向 `stdout` 混入的任意非 UTF-8 字节而不切断管道。原地替换二进制或 Linux AppImage 的自更新统一返回 `UpdateApplyOutcome::SwappedPendingExitRelaunch`，由宿主在依次释放 `startup_guard`（`update-session.lock`）、`log_guard` 与 `instance_guard`（单实例锁）后，经 `relaunch_if_requested` 剥离 `.cbx-prev` 备份后缀并恢复 Clean-Room 宿主动态库环境再拉起继任进程。

## 顺序粘贴队列

[SequentialPasteQueue](../../crates/cbx-shell-fsm/src/paste_queue.rs) 使用 `peek` 读取待贴项，满载时可以回收已消费前缀。`retain_items` 稳定过滤并修正游标。停止已耗尽的录制后，下次从空队列开始。

[AppRuntime](../../crates/cbx-app/src/runtime/paste_queue_runtime.rs) 是唯一消费方。后台捕获可以追加和回收已消费前缀。加载和剪贴板写入期间释放队列锁，写入成功并复核队首后再推进。`advance_sequential_paste_queue` 用 Result 返回失败，加载或写入失败保留重试位置。成功仅表示剪贴板已接受写入，系统粘贴仍异步执行。

`reconcile_paste_queue` 经 [CoreEngineActor::missing_clip_ids](../../crates/cbx-engine/src/actor.rs) 确认记录缺失才清理。搜索结果不可见、分页截断或引擎不可用均不能作为已删除的依据。无头测试使用临时存储和可控写入结果。

## 显示器与弹窗

[work_span_bounds](../../crates/cbx-model/src/display_space.rs) 在可容纳窗口时优先保持请求边距，空间不足则取剩余空间的一半向下取整。工作区为半开区间，最近像素按右端点和下端点减一计算。跨极端坐标使用无符号距离并扩宽累加。

[停靠](../../crates/cbx-shell-fsm/src/dock_geometry.rs) 和 [弹窗](../../crates/cbx-shell-fsm/src/popup_geometry.rs) 共用边距规则。托盘初始视觉位置和物理位置须一致，插入点屏幕提示失效时使用在线显示器。240 像素工作区容纳 226 像素窗口时，两端各留 7 像素。开启 `follow_cursor_monitor`（默认开启；`FollowCursor` 模式隐含开启且不覆写用户已保存值）时，多屏快捷键唤出优先以鼠标所在显示器为目标工作区并按目标屏真实缩放率求解物理尺寸；`ScreenCenter` 居中于目标工作区，`RememberLast` 跨屏时按源/目标屏各自缩放率与边距做比例重映射。跨屏唤出同步通过 `migrate_capsule_placement_to_monitor` 迁移 GPUI 胶囊停靠边或自由相对位置以原地折叠，并在 macOS 双进程 `PrepareStandbyHandoff` 交接与退回待机时同步更新原生胶囊 `placement` 与持久化坐标，确保不再回弹旧屏；已可见面板在另一块屏触发快捷键时原地重定位至鼠标所在屏。

[菜单关闭策略](../../crates/cbx-shell-fsm/src/menu_policy.rs) 统一托盘菜单与单栏外置右键菜单的 80ms 外部点击宽限与 220ms 失焦宽限判定；本进程持有前台且无外部点击时绝不误关菜单。

## 预览缓存与展示层动态脱敏

[ClipSummary::same_persisted_state](../../crates/cbx-model/src/clip.rs) 通过穷举字段解构校验全部持久化摘要字段（仅排除查询期瞬态 `match_snippet`），防止新增字段漏判缓存失效；[ImageViewportState](../../crates/cbx-app/src/history/preview_cache.rs) 绑定 `(ClipItemId, content_hash)`，保证列表后台刷新和同条元数据变更不重置大图 1:1 缩放与平移，仅在切换条目或内容哈希变更时归零。

[LayeredPreviewRedactor](../../crates/cbx-engine/src/redaction.rs) 将敏感内容脱敏彻底解耦到展示层：入库与编辑始终在 `clip_items.preview_text` 持久化干净摘要，旧库曾固化的 `masked_preview` 通过 [search_texts_by_id](../../crates/cbx-storage/src/history_queries.rs) 在读取路径按需无损还原而不改写历史库。默认 Layer 1（`DeterministicSpanDetector`）零依赖同步执行 Span 级局部打码（覆盖高置信密钥、PEM 私钥、Bearer Token、密钥赋值、高熵秘密、校验通过的银行卡/身份证/手机号），同步防护列表行标题与搜索片段 `match_snippet`，并预留 `SensitiveDetector`（Layer 2）供未来可选沙箱子进程插件叠加。

## WebDAV 节点发现

[WebDavTransport::list_dir_entries](../../crates/cbx-sync/src/webdav.rs) 用 `PROPFIND Depth: 1` 列出远端节点。集合不存在（404）或服务器不支持该方法（405、501）时，使用根清单回退。限流、授权失败、其他非成功响应及响应体读取失败均向调用方报告。读取失败不能按空目录处理，否则会触发远端节点缺失的判断。

## 不变量与证据范围

| 机制 | 可验证的命题 | 适用前提与限制 |
| --- | --- | --- |
| [整数模型](../../tools/verify_invariants.py) | 置顶移动、插入、移除的范围和顺序，槽位交换删除的范围和单射，受保护分区，页尾上界，队列计数，对称边距和距离范围 | 14 个命题分别先要求前提可满足，再检查前提与命题否定不可同时满足。初始置顶稠密、冷记录上界有效、计数范围等是输入前提。模型不验证 Rust 与 SQL 的实现对应关系。 |
| [外壳广度优先遍历](../../crates/cbx-shell-fsm/tests/fsm_model_check.rs) | 对每个新抽象状态检查焦点、生命周期和弹窗约束，遍历至队列为空 | 四组平台能力与两种失焦策略，模态深度 0 到 2。抽象键省略时钟等信息，限定事件集。无法推出任意时间调度下的活性。 |
| 性质与差分测试 | 动作序列后的置顶顺序、热索引排序与保护项、页面及候选、粘贴游标、显示器位置 | 有限用例能找出反例。真实系统窗口、剪贴板投递和跨端进程行为仍需对应平台验证。 |

整数模型需独立 Python 环境安装 `z3-solver`，不加入应用依赖。运行下列命令复核模型及各能力组合的状态计数。

```powershell
python tools/verify_invariants.py
cargo test -p cbx-shell-fsm --test fsm_model_check exhaustive_bfs -- --nocapture
```

## 历史修复追溯

基线为 `e857305`，取该提交及其祖先中标题以 `fix:` 或 `fix(` 开头的 69 个提交，忽略标题前的 BOM。表按风险合并，测试名可直接在仓库中定位。P 表示有关联性质或组合枚举，R 表示有固定回归或差分样例，C 表示需构建或 CI 环境，M 表示存在平台实测项。一个锚点只说明同组中的部分行为有检查，不能推出整个提交已被覆盖。混入功能、重构等其他标题的修复仍需逐项核对。

| 提交 | 场景 | 证据类型 | 关联测试 |
| --- | --- | --- | --- |
| `e857305` `87fd470` | macOS 窗口边框、收起与八向缩放 | P+M | `property_resize_handle_layout_and_interactive_box_preserve_invariants`<br>`property_primary_mouse_button_held_matches_bit0_or_cg_signal` |
| `7e10f17` | 快照刷新与搜索提示切换 | P+R | `prop_background_deferral_never_blocks_interactive_filters_or_vault_mutations`<br>`counterexample_search_placeholder_syncs_across_accounts_and_history_tabs` |
| `d5492bc` `9c03838` | 发布依赖与任务跳过 | C | 待环境验证 |
| `cf1e02c` `a150994` `00b3830` `f24f52b` | Linux 会话脚本、权限、依赖与 Weston 启动 | C | 待环境验证 |
| `78169d5` | 父进程断开与同步屏障 | R | `parent_disconnect_unblocks_in_flight_sync_barrier_without_deadlock` |
| `4aaeb35` | 双连接刷新与字符掩码 | P+R | `property_char_mask_prefilter_has_strictly_zero_false_negatives`<br>`formal_dual_connection_sqlite_data_version_tracks_cross_process_writes` |
| `4bf2fda` | Linux 表情回退与闲置 GPU | M | 待环境验证 |
| `02bb9c0` `5274188` `30552c3` `3e630f4` | Portal 注册与 XDG 目录发现 | R+M | `counterexample_portal_registry_app_id_and_desktop_entry_self_heal_for_bare_tarball`<br>`counterexample_all_linux_distro_roots_including_nixos_flatpak_and_xdg_are_discovered` |
| `ab13351` | Linux 内存映射分类 | P+M | `property_smaps_classifier_never_issues_dontneed_on_any_dirty_anonymous_or_relro_vma` |
| `0af7f31` `df13c30` | 中文字体选择优先级 | P | `property_select_ui_font_family_is_order_independent_and_respects_priority` |
| `dddd37b` `6c177f0` | 文件 URI 往返 | P | `property_posix_uri_list_roundtrip_preserves_backslashes_spaces_colons_and_unicode` |
| `533d08f` | 多通道剪贴板防回环 | P | `property_suppressed_write_batch_covers_primary_and_staged_file_representations` |
| `90f5411` | 提示音开关及设备播放 | P+M | `property_sound_cue_resolution_is_total_and_respects_independent_toggles` |
| `1dcf81f` `e8388a8` | 拖动状态与原生拖放调度 | P+M | `property_blind_drag_consumed_never_persists_across_released_hover_or_interactive_press` |
| `c674b37` `226a798` `05c474e` | 浮层关闭、批量选择与全屏恢复 | P+R+M | `property_passive_overlay_poll_never_enters_unpinned_split_brain_and_honors_exemptions`<br>`counterexample_headless_fullscreen_screenshot_capsule_restore_and_in_flight_expand_abort` |
| `e44a833` `f410d91` `940514f` `32f1e07` `4f8a2b2` `86eeda5` `3eac23b` | 条件编译、跨端导入与 Clippy | C | 待环境验证 |
| `08c0af4` | 辅助功能引导冷却 | P+M | `property_accessibility_prompt_cooldown_monotonic_across_intervals` |
| `f9332d0` | 历史面板重复同步主题 | R | `history_panel_new_does_not_resync_already_synced_component_theme` |
| `1b21df9` `0802136` `06c361f` `11e348a` | Wayland 窗口归属、重建与监听 | R+M | `main_panel_app_id_only_targets_native_wayland_compositor` |
| `45216b8` `034fbb3` `8c835c0` | 多屏定位及菜单高度，跨模块变更仅列几何部分 | P+M | `property_external_context_menu_stays_outside_panel_and_inside_work_area`<br>`property_heterogeneous_multi_monitor_placement_always_matches_landed_monitor_dpi` |
| `f329536` `2868202` | OCR 子进程启动重试与超时回收 | R+M | `json_rpc_worker_timeout_reaps_wedged_child_and_releases_lock`<br>`rapidocr_init_timeout_reaps_child_without_deadlock` |
| `dc3dc3a` | Windows 剪贴板区域设置与 HTML | P+R+M | `detects_and_heals_cf_locale_misread_via_retry_or_html_without_blocking_literal_char`<br>`property_cf_html_wrap_and_visible_text_extraction_never_panic` |
| `0d1a0b8` `0911e89` | 窗口句柄隔离与 DPI 变更 | P+M | `property_subclass_chain_table_preserves_hwnd_isolation` |
| `89de801` `480649c` | Linux 托盘代际与启动 | R+M | `tray_generation_guard_prevents_old_instance_drop_from_evicting_new_instance` |
| `4319314` | 前台焦点恢复与粘贴调度 | P+M | `property_auto_paste_dispatch_invariants_across_modes_and_capabilities` |
| `03704f6` | 悬浮预览阴影与表面策略 | P+M | `property_hover_popup_shadow_margin_matches_surface_strategy_invariants` |
| `258c63c` `d13de46` | 本地存储初始化与迁移 | R+M | `local_file_only_secret_store_generates_and_reloads_without_os_keyring` |
| `0edc109` | Windows 托盘失焦关闭 | R+M | `tray_menu_closes_on_outside_click_and_strict_os_foreground_loss` |
| `dce3255` `686b4ff` | 无头运行与 AppKit 主线程 | C+M | 待环境验证 |
| `66f61b2` | 更新包大小限制与临时文件清理 | R | `zip_extraction_rejects_oversized_entry_and_removes_partial_output` |
| `4abb8c8` | OCR 安装及进程管理，锚点覆盖请求超时 | R | `rapidocr_request_timeout_reaps_wedged_child_after_ready` |
| `427c9fa` | 存储引用计数与归档限制 | R | `formal_cas_blob_reference_conservation_across_dedup_pending_eviction_and_gc`<br>`import_rejects_oversized_manifest_and_payload_zip_bombs` |
| `a480885` `caf902b` `fefb895` | macOS 安装恢复与图标、Linux OCR 引导 | R+M | `validates_stage_paths_active_names_and_fallback_zip_extraction` |
| `f05be44` | 置顶连续性、短输入压缩与图像还原 | P+R | `property_pin_order_stays_dense_and_contiguous_after_random_deletes`<br>`property_lz77_lossless_roundtrip_for_arbitrary_bytes`<br>`counterexample_blob_store_restores_png_magic_contract_and_pixels_after_webp_slim` |
| `ee90e78` `4784f65` | 桌面贴图与 DWM 窗口行为 | M | 待环境验证 |
| `13aa604` | 快捷键冲突与平台降级 | R | `fourth_queue_hotkey_slot_validates_conflicts_degrades_gracefully_and_supports_win_hooks` |
| `aa28f63` | Ditto 浮点置顶列与界面颜色 | P+R+M | `regression_real_sticky_columns_and_group_pinning_to_favorites`<br>`property_ditto_favorites_match_any_positive_sticky_column_or_retention_flag` |

## OCR 插件与归档边界

[validate_plugin_id](../../crates/cbx-ocr/src/catalog.rs) 只接受单个 `Component::Normal` 且不含路径分隔符的插件 ID：空串、`.`、`..`、尾随点、Windows 保留设备名（`CON`、`PRN`、`AUX`、`NUL`、`COM1..9`、`LPT1..9`）与任何含 `/`、`\` 的输入均拒绝。`OcrPluginManager::uninstall`、安装目标目录与 `list_installed` 必须复用同一校验，失败不得触碰插件目录父级。

[normalized_archive_relative_components](../../crates/cbx-ocr/src/archive_gate.rs) 是 ZIP、7z、tar 归档条目的唯一路径校验入口：拒绝空路径、控制字符、绝对路径或盘符、`..` 段、尾随空格或点段、Windows 保留设备名与非法文件名字符；ZIP 解压按归一化小写路径去重，`./plugin.json` 与 `Plugin.json` 之类的重复条目一律拒绝；7z 技术清单解析拒绝同一条目重复 `Path` 字段。7z/tar 的列表与解压统一经有界命令执行，带超时与 stdout 字节上限；OCR 插件 worker 以独立进程组启动，释放或读取线程启动失败时终止整个进程组，避免孙进程持有管道导致读线程永久阻塞。

## 剪贴板序列、隐私与文本编解码

- [ClipboardSequenceTracker::record_outcome](../../crates/platform/cbx-platform-shared/src/clipboard/watcher.rs) 在 `Captured` 或 `SkippedByPolicy` 时只结算进入时观察到的 `observed_seq`；读后观察到更新的 `latest_seq` 时保持未结算，保证新复制不被永久跳过。
- [is_windows_confidential_format_value](../../crates/platform/cbx-platform-shared/src/clipboard/privacy_markers.rs) 对 `CanIncludeInClipboardHistory` 缺失或不可读的 DWORD 采取 fail-closed：`None` 视为机密，只有 `Some(1)` 才放行。
- [has_substantive_rtf](../../crates/platform/cbx-platform-shared/src/clipboard/html_codec.rs) 在反斜杠后遇非 ASCII 字符按 UTF-8 字符边界前进，禁止落入多字节字符内部切片。
- Windows 机密写入先写隐私标记再写主载荷与 native formats；watcher `stop` 幂等并清零 HWND；键盘钩子静默脱钩看门狗以 `GetLastInputInfo.dwTime` 判定近期键盘活动。
- macOS pasteboard 写入在全部校验与构造完成后再 `prepareForNewContents`；UTI 匹配忽略 ASCII 大小写；主队列粘贴板 handoff 使用可取消 token 注册表，主队列阻塞时超时方可回收任务且不能泄漏 `Arc`。
- Linux Portal 信号 MatchRule 限定 `sender = org.freedesktop.portal.Desktop`；X11 Claim 校验 `SetSelectionOwner` 与 owner，`SelectionNotify` 校验 `property == prop_atom` 与 requestor；跨格式读取在 owner 变化或同 owner 的 TIMESTAMP 变化时判定撕裂并返回 Busy。

## 存储一致性、搜索与性能

- [HistoryStore::gc_blobs_if_unreferenced](../../crates/cbx-storage/src/history_maintenance.rs) 与 `RetentionRepo::sweep_orphan_blobs` 在连接锁持有期间完成引用复检与 blob 删除，杜绝并发 upsert 复用同哈希后被删的 TOCTOU。
- `purge_expired_otp` 的候选查询、保护列复验与 tombstone 合并进同一 `IMMEDIATE` 事务；`apply_remote_sync_event` 仅在 LWW 守卫通过后才物化远端 inline 图像 CAS；同步组名统一经 `validate_group_name`。
- [VaultStore::init_with_passphrase](../../crates/cbx-storage/src/vault.rs) 在 envelope 写失败时清理新建 `vault.db`、WAL、SHM；`toggle_auto_submit` 与 `delete_entry` 对不存在条目返回 `NotFound`。
- [aead_envelope.rs](../../crates/cbx-storage/src/aead_envelope.rs) 对新凭据/新仓库强制 8 字节下限，同时保留 4 字节以上 legacy 派生路径以打开旧 vault、archive 与 sync 数据；[fs_atomic.rs](../../crates/cbx-storage/src/fs_atomic.rs) 在 Unix 使用 0o600、在 Windows 使用 owner-only ACL。
- 图像解码统一经 `image::Limits`（最大边 16384、最大分配 256 MiB）的有界 helper；[history_queries.rs](../../crates/cbx-storage/src/history_queries.rs) 的 Rust 后置过滤分支使用有界 overfetch `LIMIT`；[history_sync_export.rs](../../crates/cbx-storage/src/history_sync_export.rs) 批量预加载 items、tags 与 canonical formats，避免逐 UUID N+1 查询。
- [HotIndex::upsert_batch](../../crates/cbx-engine/src/hot_index.rs) 在批量分组变更与置顶序号同步时只重排一次；时间线定位缓存按 tab 延迟构建并在任何相关变更后失效。

## 运行时、IPC 与配置

- [sync_worker.rs](../../crates/cbx-app/src/runtime/sync_worker.rs) 在 `sync_in_flight_depth > 0` 时阻塞等待而不再自旋；[ipc_dispatch.rs](../../crates/cbx-app/src/daemon/ipc_dispatch.rs) 在 `!is_current` 时入口直接返回，退休 worker 的命令不再执行。
- 配置重载仅在 `active_ocr_plugin` 变化时释放或刷新 OCR 暖进程；[ConfigPersister](../../crates/cbx-app/src/runtime/config_persister.rs) 的 `pending_startup` 只在保存成功后清除，失败时保留重试。
- daemon 的 `HistoryMutated` 仅当 engine revision 实际变化时才记录本地变更；auto-sync pull 后同步更新 `last_seen_revision`。
- [worker_bridge.rs](../../crates/cbx-app/src/daemon/worker_bridge.rs) 与 [worker_process.rs](../../crates/cbx-app/src/daemon/worker_process.rs) 使用有界写队列和专用 writer thread；逐帧 ACK 超时返回 `AckUncertain`，UI 与守护主循环不得在写锁内阻塞。

## WebDAV 与更新器

- [webdav.rs](../../crates/cbx-sync/src/webdav.rs) 不保留进程期 `ensured_dirs` 缓存跳过 MKCOL，远端目录被清空后可重新建立；`test_connection` 增加真实写探测并清理。
- `compact_local_batches_if_needed` 的错误必须向上传播；`extract_child_filename_from_href` 校验父级目录段等于 `current_dir_leaf`。
- [sync_card.rs](../../crates/cbx-app/src/settings/sync_card.rs) 在连接测试或手动同步成功后，把当前实际使用的 WebDAV 密码与有效 E2EE 主口令写回凭据存储并通知后台 worker 重新加载；测试时表单 E2EE 为空则保留已保存值；未变化的凭据不重复写入。成功提示明确区分凭据已保存与保存失败。
- [github.rs](../../crates/cbx-updater/src/github.rs) 拒绝缺少顶层 `manifest_signature_hex` 的 schema v1 manifest；[dual_tar.rs](../../crates/cbx-updater/src/dual_tar.rs) 对所有条目累计提取预算，[installer.rs](../../crates/cbx-updater/src/installer.rs) 的单二进制更新先做 hardlink 优先、原子 copy 回退的快照而不再移走 live 路径。

## UI、主题与平台边界

- [window_root.rs](../../crates/cbx-ui-primitives/src/window_root.rs) 与 [controls.rs](../../crates/cbx-ui-primitives/src/controls.rs) 选区复制在捕获阶段处理快捷键、保留首尾空白，并通过统一复制通道触发自写抑制与提示音。
- [bento.rs](../../crates/cbx-ui-primitives/src/bento.rs) 的开关控件提供 `Role::Switch`、ARIA 状态与描述、tab stop、Enter/Space 键盘触发和可访问性 Click 动作；禁用状态不可聚焦。
- [theme.rs](../../crates/cbx-ui-primitives/src/theme.rs) 主题同步在修改组件主题后刷新 Base 语义 token 与窗口；[display.rs](../../crates/platform/cbx-platform-macos/src/display.rs) 在许可预检通过时启用取色器，并在旧截图 API 返回 nil 时回退有界 `screencapture` 路径。
