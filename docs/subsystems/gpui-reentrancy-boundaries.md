# GPUI 借用期重入与原生调用边界规则（已知点清单）

> 本文档把 `LESSONS.md` 第 5 条（持 GPUI `&mut App` / `&mut Context` / `&mut Window` 借用期间严禁同步调用会触发 Win32 模态循环或同步 `WndProc`/AppKit 主线程回调的原生 API）沉淀为可评审的规则与已知点清单。
> 该约束目前是**评审规则 + 静态清单**，尚未做成自动公理门禁（需要跨函数调用图分析，误报/漏报成本高）；后续若引入自动检查，应以本文清单为正例基线。
> 改动 `cbx-app/src/shell/` 或 `platform_bridge.rs` 中与原生窗口帧、可见性、拖拽、阴影区同步相关的代码时，必须逐条对照本文。

---

## 1. 规则

1. **持有 GPUI 借用期间只做纯计算与状态写入**：`&mut App`、`&mut Context`、`&mut Window` 借用存活期间，不得同步调用 `SetWindowPos`、`ShowWindow`、`DoDragDrop`、同步 `SC_SIZE` 或任何会同步派发 `WM_MOVE`/`WM_SIZE`/`WM_NCCALCSIZE` 的 API。
2. **原生窗口变更必须延后**：可见性、位置、尺寸、置顶、激活、阴影命中区等原生副作用统一通过 `cx.spawn(async move { ... })`、`window.defer(...)` 或平台侧 `PostMessageW` 异步投递，在 `async` 顶层执行；执行前用单调 `bounds_gen`/`focus_gen`/`geom_gen` 令牌确认仍是最新请求。
3. **`window.draw` / `render` 期间禁止原生窗口操作**：渲染函数只能读快照并安排后续任务；任何 `window_frame.*` 原生调用都不得出现在 `render` 同步路径中。
4. **跨屏浮窗必须动态查目标屏缩放率**：使用 `monitor_scale_factor_at` / 目标工作区对应缩放，禁止复用主屏或缓存缩放。
5. **平台回调不得反向同步进入 GPUI**：`window_frame`/`window_focus` 实现不得在同步回调中调用 GPUI 更新；跨线程通知只经无锁队列 + wakeup。
6. **新增调用点须登记**：在本清单中新增一行（文件、函数、API、是否已延后、令牌/保护措施）；删除调用点时同步删行。

---

## 2. 已知点清单（基线 `8c0eceb`）

### 2.1 已延后（符合规则）

| 位置 | API | 延后机制 |
| :--- | :--- | :--- |
| `crates/cbx-app/src/shell/effect_main_window.rs:113` `schedule_main_window_placement` | `set_main_window_min_visual_size`、`sync_native_shadow_region_scaled`、`apply_main_window_visual_bounds`、`set_main_window_visible`、`set_main_window_topmost`、`set_main_window_capture_protection` 等 | `cx.spawn(async move ...)` + `bounds_gen`/`focus_gen` 令牌 |
| `crates/cbx-app/src/shell/effect_executor.rs:571` `schedule_main_window_hide` | `set_main_window_visible(false)` | `cx.spawn` + 令牌，Wayland 回退 `window.remove_window()` |
| `crates/cbx-app/src/shell/effect_executor.rs:969` `schedule_clamped_resize`、`:1020` `spawn_atomic_drawer_expand`、`:866` `finish_shrink_to_panel` | `sync_native_shadow_region_scaled`、`apply_main_window_visual_bounds` | `cx.spawn` + `geom_gen` 令牌 |
| `crates/cbx-app/src/shell/effect_blind_drag.rs:53` `BlindDragTracker::on_mouse_move` | `move_main_window_visual_to`、`begin_native_window_drag`、`window.start_window_move` | `cx.spawn` + `move_gen` 令牌（`start_window_move` 仅 Wayland 路径） |
| `crates/cbx-app/src/shell/layout_transition.rs:362`（`move_main_window_visual_to` 调用点） | `move_main_window_visual_to` | `cx.spawn` 异步动画帧 |
| `crates/cbx-app/src/shell/workspace_view.rs:778` `finish_blind_drag` | `sync_native_shadow_region_scaled`、`apply_main_window_visual_bounds`、`move_main_window_visual_to` | `cx.spawn(async move ...)` + `geom_gen`/`move_gen` |

### 2.2 待复核 / 潜在风险点（同步上下文中出现原生调用）

以下调用点位于同步函数中（非 `cx.spawn` 异步任务），当前依赖平台实现为“非重入/只记录状态”，**尚未逐一做真机重入验证**；后续拆分 `effect_executor.rs` / `capsule_morph.rs` 时必须优先复核并迁入延后路径：

| 位置 | 函数 | API | 说明 |
| :--- | :--- | :--- | :--- |
| `crates/cbx-app/src/shell/capsule_morph.rs:365`、`:393` | `prepare_silent_capsule_restore` | `sync_native_shadow_region_scaled` | 同步函数内调用；需确认调用方是否处于 GPUI 更新借用中 |
| `crates/cbx-app/src/shell/capsule_morph.rs:481`、`:555` | `finish_shrink_to_capsule_idle` | `sync_native_shadow_region_scaled` | 同上 |
| `crates/cbx-app/src/shell/capsule_morph.rs:874` | `restore_full_panel` | `sync_native_shadow_region_scaled` | 同上 |
| `crates/cbx-app/src/shell/capsule_morph.rs:1027`、`:1128` | 设置切换同步分支 | `sync_native_shadow_region` | 与动画调度混在同一函数 |
| `crates/cbx-app/src/shell/workspace_render.rs:190`（`impl Render for AppWorkspaceView`，由 `workspace_view.rs` 拆分） | `render` | `sync_native_shadow_region_scaled` | **渲染函数内同步调用**，应优先迁出 |
| `crates/cbx-app/src/shell/panel_open.rs:450`、`:456` | 主窗口创建回调 `cx.open_window(..., |window, cx| ...)` | `sync_native_shadow_region`、`set_main_window_capture_protection` | 处于 GPUI 窗口构建回调中；需确认 `set_client_inset`/`configure_custom_shadow_window` 是否触发同步重排 |
| `crates/cbx-app/src/shell/panel_open.rs:86`、`:234` | `ensure_window` → `present_existing_window` 主窗口显隐同步分支 | `sync_native_shadow_region` | 同上 |
| `crates/cbx-app/src/shell/panel_open.rs:590` | `settle_opened_window` 窗口 `update` 闭包（被动 overlay 求和） | `sync_native_shadow_region` | 在 `any_handle.update(cx, ...)` 回调内调用原生同步 |
| `crates/cbx-app/src/shell/effect_executor.rs:315` | `sync_native_shadow_region(window, ..)` | `window.set_client_inset`、`set_client_corner_radii`、`sync_native_shadow_region_scaled` | 调用方需保证在延后上下文；该函数本身是同步的 |
| `crates/cbx-app/src/platform_bridge.rs:340` | `start_sticker_window_drag` | `window.start_window_move()` | 仅 Wayland 路径；调用方需为事件/异步上下文 |

注：`sync_native_shadow_region_scaled` 最终调用 `WindowFrameBackend::configure_custom_shadow_window`；在 Windows 实现中该调用涉及 `SetWindowPos(SWP_FRAMECHANGED)` 类重排，属于规则 1 重点防范对象。表中行号以 Phase 4 结构收敛后的 `refactor/phase0-baseline` 源码为准，重构移动代码后需同步更新。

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