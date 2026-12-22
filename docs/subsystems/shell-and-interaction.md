# 窗口外壳、交互、预览与形式化验证契约 (`docs/subsystems/shell-and-interaction.md`)

> 本文档定义顺序粘贴队列、多屏几何与弹窗定位、预览缓存与展示层动态脱敏、UI 原语无障碍契约，以及独立形式化不变量模型校验边界。

---

## 1. 顺序粘贴队列

- [SequentialPasteQueue](../../crates/cbx-shell-fsm/src/paste_queue.rs) 使用 `peek` 读取待贴项，满载时可回收已消费前缀；`retain_items` 稳定过滤并修正游标；停止已耗尽的录制后，下次从空队列开始。
- [AppRuntime](../../crates/cbx-runtime/src/runtime/paste_queue_runtime.rs) 是唯一消费方。后台捕获可追加并回收已消费前缀；加载与剪贴板写入期间释放队列锁，写入与派发确认成功并复核队首后再推进游标。`advance_sequential_paste_queue` 通过 `Result` 返回失败，加载或写入失败时保留重试位置。
- `reconcile_paste_queue` 必须经 [CoreEngineActor::missing_clip_ids](../../crates/cbx-engine/src/actor.rs) 确认记录缺失才清理；搜索结果不可见、分页截断或引擎不可用均不能作为条目已删除的依据。
- 跨进程 IPC 的写帧等待（500ms）超时不等同于未送达：帧已进入有界写队列，仍可能被 writer 线程刷出并被执行。send_command 与 elaunch_daemon 在写超时后继续等待关联 ACK（总预算不变），否则返回 AckUncertain，避免顺序粘贴队列在 daemon 稍后执行同一命令时重复粘贴。ActiveUiWorker::send 仅在管道真正断开时返回 false，短暂队列满按背压有限重试，不退休健康 worker。

---

## 2. 多屏几何、弹窗定位与菜单宽限

- [work_span_bounds](../../crates/cbx-model/src/display_space.rs) 在可容纳窗口时优先保持请求边距，空间不足则取剩余空间的一半向下取整；工作区采用半开区间，最近像素按右/下端点减一计算，跨极端坐标使用无符号距离与扩宽累加防溢出。
- [停靠](../../crates/cbx-shell-fsm/src/dock_geometry.rs) 与 [弹窗](../../crates/cbx-shell-fsm/src/popup_geometry.rs) 共用边距规则。开启 `follow_cursor_monitor`（默认开启；`FollowCursor` 模式隐含开启且不覆写已保存值）时，多屏快捷键唤出优先以鼠标所在显示器为目标工作区并按目标屏真实缩放率求解物理尺寸；`ScreenCenter` 居中于目标工作区，`RememberLast` 跨屏时按源/目标屏缩放率与边距做比例重映射。
- 跨屏唤出同步经 `migrate_capsule_placement_to_monitor` 迁移 GPUI 胶囊停靠边或自由相对位置；macOS 双进程 `PrepareStandbyHandoff` 交接与退回待机时同步更新原生胶囊 `placement` 与持久化坐标；已可见面板在另一块屏触发快捷键时原地重定位至鼠标所在屏。
- [菜单关闭策略](../../crates/cbx-shell-fsm/src/menu_policy.rs) 统一托盘菜单与单栏外置右键菜单的 80ms 外部点击宽限与 220ms 失焦宽限判定；本进程持有前台且无外部点击时不误关菜单。
- [next_hover_bridge_action](../../crates/cbx-shell-fsm/src/hover_corridor.rs) 在指针回到主面板（over_main_window）时返回 KeepOpen 并清除调用方的离开时间戳，防止悬停预览在鼠标停留于主窗口时被过期宽限关闭。

---

## 3. 预览缓存与展示层动态脱敏

- [ClipSummary::same_persisted_state](../../crates/cbx-model/src/clip.rs) 通过穷举字段解构校验全部持久化摘要字段（仅排除查询期瞬态 `match_snippet`），防止新增字段漏判缓存失效；[ImageViewportState](../../crates/cbx-app/src/history/preview_cache.rs) 绑定 `(ClipItemId, content_hash)`，保证列表后台刷新和元数据变更不重置大图 1:1 缩放与平移，仅在切换条目或内容哈希变更时归零。
- [LayeredPreviewRedactor](../../crates/cbx-engine/src/redaction.rs) 将敏感内容脱敏解耦至展示层：入库与编辑始终在 `clip_items.preview_text` 持久化干净摘要，旧库固化的 `masked_preview` 通过 [search_texts_by_id](../../crates/cbx-storage/src/history_queries.rs) 在读取路径按需无损还原而不改写历史库。默认 Layer 1（`DeterministicSpanDetector`）零依赖同步执行 Span 级局部打码，同步覆盖列表行标题与搜索片段 `match_snippet`，并预留 `SensitiveDetector`（Layer 2）供可选沙箱插件叠加。

---

## 4. UI 原语、无障碍与主题同步

- [window_root.rs](../../crates/cbx-ui-primitives/src/window_root.rs) 与 [controls.rs](../../crates/cbx-ui-primitives/src/controls.rs) 选区复制在捕获阶段处理快捷键、保留首尾空白，并通过统一复制通道触发自写抑制与提示音。
- [bento.rs](../../crates/cbx-ui-primitives/src/bento.rs) 的开关控件提供 `Role::Switch`、ARIA 状态与描述与 tab stop；键盘聚焦后 `Enter`/`Space`（无修饰键）与可访问性 `Click` 动作和鼠标点击共用同一激活回调，禁用状态不可聚焦且不触发回调（由 `headless_switch_tests` 守护）。
- [theme.rs](../../crates/cbx-ui-primitives/src/theme.rs) 主题同步在修改组件主题后刷新 Base 语义 token 与窗口，避免主题切换后出现局部残留色。

---

## 5. 形式化不变量与模型检验边界

| 机制 | 可验证的命题 | 适用前提与限制 |
| :--- | :--- | :--- |
| [整数模型](../../tools/verify_invariants.py) | 置顶移动/插入/移除范围与顺序、槽位交换删除单射、受保护分区、页尾上界、队列计数、对称边距与距离范围 | 14 个命题先验证前提可满足，再证伪否定式。依赖初始置顶稠密、冷记录上界有效等前提；不替代 Rust/SQL 实现验证。 |
| [外壳广度优先遍历](../../crates/cbx-shell-fsm/tests/fsm_model_check.rs) | 每个可达抽象状态的焦点、生命周期与弹窗约束，遍历至队列为空 | 覆盖四组平台能力与两种失焦策略（模态深度 `0..=2`），省略时钟信息且限定事件集，不推出任意调度活性。 |
| 性质与差分测试 | 动作序列后的置顶顺序、热索引排序与保护项、页面及候选、粘贴游标、显示器位置 | 有限用例可检出反例；真实系统窗口、剪贴板投递与跨进程行为仍需对应平台实测验证。 |

独立整数模型需本地 Python 环境安装 `z3-solver`（不纳入应用依赖），复核命令：

```powershell
python tools/verify_invariants.py
cargo test -p cbx-shell-fsm --test fsm_model_check exhaustive_bfs -- --nocapture
```
