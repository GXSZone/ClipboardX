# GPUI 借用期重入与原生调用边界规则（已知点清单）

> 本文档把 `LESSONS.md` 第 5 条（持 GPUI `&mut App` / `&mut Context` / `&mut Window` 借用期间严禁同步调用会触发 Win32 模态循环或同步 `WndProc`/AppKit 主线程回调的原生 API）沉淀为可评审的规则与已知点清单。
> 该约束目前是**评审规则 + 静态清单**，尚未做成自动公理门禁（需要跨函数调用图分析，误报/漏报成本高）；后续若引入自动检查，应以本文清单为正例基线。
> 改动 `crates/cbx-ui-shell/src/` 或 `crates/cbx-ui-core/src/platform_bridge.rs` 中与原生窗口帧、可见性、拖拽、阴影区同步相关的代码时，必须逐条对照本文。

---

## 1. 规则

1. **持有 GPUI 借用期间只做纯计算与状态写入**：`&mut App`、`&mut Context`、`&mut Window` 借用存活期间，不得同步调用 `SetWindowPos`、`ShowWindow`、`DoDragDrop`、同步 `SC_SIZE` 或任何会同步派发 `WM_MOVE`/`WM_SIZE`/`WM_NCCALCSIZE` 的 API。
2. **原生窗口变更必须延后**：可见性、位置、尺寸、置顶、激活、阴影命中区等原生副作用统一通过 `cx.spawn(async move { ... })`、`window.defer(...)` 或平台侧 `PostMessageW` 异步投递，在 `async` 顶层执行；执行前用单调 `bounds_gen`/`focus_gen`/`geom_gen` 令牌确认仍是最新请求。
3. **`window.draw` / `render` 期间禁止原生窗口操作**：渲染函数只能读快照并安排后续任务；任何 `window_frame.*` 原生调用都不得出现在 `render` 同步路径中。
4. **跨屏浮窗必须动态查目标屏缩放率**：使用 `monitor_scale_factor_at` / 目标工作区对应缩放，禁止复用主屏或缓存缩放。
5. **平台回调不得反向同步进入 GPUI**：`window_frame`/`window_focus` 实现不得在同步回调中调用 GPUI 更新；跨线程通知只经无锁队列 + wakeup。
6. **新增调用点须登记**：在本清单中新增一行（文件、函数、API、是否已延后、令牌/保护措施）；删除调用点时同步删行。

---

## 2. 已知点清单

### 2.1 已延后（符合规则）

| 位置 | API | 延后机制 |
| :--- | :--- | :--- |
| `crates/cbx-ui-shell/src/effect_main_window.rs` `schedule_main_window_placement` | `set_main_window_min_visual_size`、`sync_native_shadow_region_scaled`、`apply_main_window_visual_bounds`、`set_main_window_topmost` 等 | `cx.spawn(async move ...)` + `bounds_gen`/`focus_gen` 令牌 |
| `crates/cbx-ui-shell/src/effect_executor.rs` `schedule_main_window_hide` | `set_main_window_visible(false)` | `cx.spawn` + 令牌，Wayland 回退 `window.remove_window()` |
| `crates/cbx-ui-shell/src/effect_executor.rs` `finish_shrink_to_panel`、`place_panel_and_wait`、`schedule_clamped_resize`、`spawn_atomic_drawer_expand` | `sync_native_shadow_region_scaled`、`apply_main_window_visual_bounds` | `cx.spawn` + `geom_gen` 令牌 |
| `crates/cbx-ui-shell/src/effect_blind_drag.rs` `BlindDragTracker::on_mouse_move` | `move_main_window_visual_to`、`begin_native_window_drag`、`window.start_window_move` | `cx.spawn` + `move_gen` 令牌（`start_window_move` 仅 Wayland 路径） |
| `crates/cbx-ui-shell/src/layout_transition.rs` `step_animations`（`move_main_window_visual_to` 调用点） | `move_main_window_visual_to` | `cx.spawn` 异步动画帧 |
| `crates/cbx-ui-shell/src/workspace_view.rs` `finish_blind_drag` | `sync_native_shadow_region_scaled`、`apply_main_window_visual_bounds`、`move_main_window_visual_to` | `cx.spawn(async move ...)` + `geom_gen`/`move_gen` |
| `crates/cbx-ui-shell/src/capsule_morph.rs` `finish_shrink_to_capsule_idle` 的非原子/原子收缩分支、`restore_full_panel` | `sync_native_shadow_region_scaled`、`apply_main_window_visual_bounds` | `window_geom_task = cx.spawn` 异步顶层（位于 `win_handle.update` 闭包之后） |
| `crates/cbx-ui-shell/src/workspace_render.rs` `prepare_render_frame` 的过大胶囊自愈分支 | `sync_native_shadow_region_scaled`、`set_main_window_min_visual_size`、`set_main_window_max_visual_size` | `cx.spawn` 延后执行；自愈阴影同步携带 `geom_gen` 令牌确认状态仍有效，渲染路径不再同步触碰原生窗口 API |

### 2.2 已静态复核的同步调用（受控例外）

以下调用点位于同步函数或 GPUI 回调中（非 `cx.spawn` 异步顶层），已完成静态复核（尚无真机重入实测）。在当前平台实现下：
- Windows `configure_custom_shadow_window` 在 `bind_window_role` 首次安装 subclass 后只记录 chrome 状态并做幂等检查，不调用 `SetWindowPos`/`ShowWindow`；
- macOS `configure_custom_shadow_window` 会同步更新 `NSWindow` 透明阴影与最小尺寸属性；
- Linux `configure_custom_shadow_window` 仅记录 chrome 状态；
- `window.set_client_inset` / `set_client_corner_radii` 在 Win/macOS 后端为 no-op，Linux 后端会更新客户端几何。

后续若修改上述平台实现或新增调用点，必须重新复核本表并优先迁入延后路径。

| 位置 | 函数 | API | 复核结论与保留原因 |
| :--- | :--- | :--- | :--- |
| `crates/cbx-ui-shell/src/capsule_morph.rs` `prepare_silent_capsule_restore` | `restore_capsule_from_fullscreen` 的 `handle.update` 闭包、`enter_mini_capsule_idle` 同步路径 | `sync_native_shadow_region_scaled` | 仅记录胶囊半径；有工作区时返回的 `MainWindowPlacement` 还会由 `schedule_main_window_placement` 在异步任务中再次同步；直接调用用于无工作区回退和即时 chrome 状态 |
| `crates/cbx-ui-shell/src/capsule_morph.rs` `open_settings_target`、`exit_settings` 的同步分支 | 设置页切换同步分支 | `sync_native_shadow_region` | 分支不改变窗口尺寸，圆角已为 `LayoutSpec::WINDOW_RADIUS`，保留为防御性重同步；包含 Linux 客户端圆角设置，需保留 `Window` 借用 |
| `crates/cbx-ui-shell/src/panel_open.rs` `open_fresh_window` 的 `cx.open_window` 创建回调 | 主窗口创建回调 | `sync_native_shadow_region` | 在 `bind_gpui_frame_window_role` 之后调用，保证首帧前建立无边框阴影与客户端圆角；延后会导致首帧闪烁 |
| `crates/cbx-ui-shell/src/panel_open.rs` `present_existing_window` | 主窗口恢复显隐同步分支（`handle.update` 闭包） | `sync_native_shadow_region`、`set_main_window_capture_protection` | 先绑定窗口角色再同步，Windows 下 subclass 已安装；需要在下一次展示前更新阴影与捕获保护 |
| `crates/cbx-ui-shell/src/panel_open.rs` `settle_opened_window` | `any_handle.update(cx, ...)` 回调 | `sync_native_shadow_region` | 新窗口首次展示前同步圆角/阴影；先经 `bind_window_role` 完成 Windows subclass 安装 |
| `crates/cbx-ui-shell/src/effect_executor.rs` `sync_native_shadow_region` | 同步辅助函数本身 | `window.set_client_inset`、`set_client_corner_radii`、`sync_native_shadow_region_scaled` | 纯 `scaled` 变体已由异步任务在借用外调用；含 `&mut Window` 客户区设置的重载仅允许用于上述创建/切换/恢复路径 |
| `crates/cbx-ui-core/src/platform_bridge.rs` `start_sticker_window_drag`（由 `pin_sticker.rs` 鼠标按下回调调用） | 贴纸窗口拖拽 | `window.start_window_move()` | 仅 Wayland 路径；必须在用户鼠标按下手势中同步启动 OS 移动循环 |

注：`sync_native_shadow_region_scaled` 最终调用 `WindowFrameBackend::configure_custom_shadow_window`。本文档以符号名而非易漂移的行号定位调用点；移动代码后请同步检查符号是否仍存在且延后机制未变。

---

## 3. 评审检查清单（每个涉及 shell/原生窗口的提交）

- [ ] 新增的 `window_frame.*` / `window_focus.*` 原生调用是否都在 `cx.spawn`、`window.defer` 或平台异步投递之后？
- [ ] 是否在 `render`、`draw`、`on_mouse_down`、`on_mouse_up` 等同步回调中直接调用了原生窗口 API？
- [ ] 异步任务是否携带单调令牌并在执行前复核？
- [ ] 跨屏路径是否使用目标屏缩放率？
- [ ] 是否更新了第 2 节清单？
- [ ] 相关行为是否有 headless 测试或至少纯函数层测试覆盖（原生调用本身仍须真机验证，并在提交说明中写明未真机实测）？

---

## 4. 与现有契约的关系

- `LESSONS.md` 第 5 条记录历史事故根因（`WM_MOVE`/`WM_SIZE` 同步重入 `AsyncApp::update_window` 导致 `RefCell already borrowed`）。
- `docs/subsystems/shell-and-interaction.md` 描述窗口外壳、几何与预览契约；本文档只补充“借用期重入”这一横切约束。
- 自动公理门禁暂不覆盖本规则；`crates/cbx-model/tests/axioms/refactor_guardrails.rs` 的 A5 仅限制 UI 层对 `Rc<AppRuntime>` 的新增耦合。