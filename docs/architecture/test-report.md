# ClipboardX 架构重构测试覆盖率与结果报告

> 基线：`main` `c8a86a4`（v0.8.23），重构后完成 22-Crate 分层拆分。  
> 测试环境：Windows x86_64 MSVC（`rustc` 1.100.1 / `cargo` 1.100.1，`cargo-llvm-cov` 0.9.4，`llvm-tools` 已安装）。  
> 数据日期：2026-12-22。所有数字均来自本仓库实际执行结果，未使用推测值。

## 1. 门禁与执行结果

| 检查项 | 命令 | 结果 |
| :--- | :--- | :--- |
| 格式 | `cargo fmt --all -- --check` | 通过（exit 0） |
| 全目标编译 | `cargo check --workspace --all-targets` | 通过（exit 0） |
| 全仓 Clippy | `cargo clippy --workspace --all-targets -- -D warnings` | 通过（exit 0） |
| 薄守护 Clippy | `cargo clippy -p cbx-app --bin clipboardx-daemon --no-default-features -- -D warnings` | 通过（exit 0） |
| 全定测试 | `cargo test --workspace --all-targets` | 通过：**1645 passed / 0 failed / 4 ignored**，80 个测试套件 |
| 架构公理 | `cargo test -p cbx-model --test architecture_axioms` | 通过：**48 passed / 0 failed / 2 ignored** |
| 跨目标 Linux Clippy | `cargo clippy --target x86_64-unknown-linux-gnu -p cbx-platform-linux -p cbx-platform -p cbx-platform-shared --all-targets -- -D warnings` | 通过（exit 0） |
| 跨目标 macOS Clippy | `cargo clippy --target x86_64-apple-darwin -p cbx-platform-macos -p cbx-platform -p cbx-platform-shared --all-targets -- -D warnings` | 通过（exit 0） |
| 守护依赖闭包 | `cargo tree -p cbx-app --no-default-features -e normal` 过滤 `gpui|cbx-ui-|cbx-sync|ureq|tokio` | 0 条匹配（零 GPU/UI/TLS 闭包） |
| 重构指标 | `python tools/refactor_metrics.py --summary` | `long_functions_ge_200=0`，`files_at_or_above_1300=0`，`glob_reexports=0`，`error_string_payload_variants=0` |
| 覆盖率采集 | `cargo llvm-cov --workspace --all-targets --summary-only` | 通过（exit 0），覆盖率见第 3 节 |

## 2. 测试分层与方法学覆盖矩阵

| 测试类型 | 覆盖方式与代表锚点 | 结果/说明 |
| :--- | :--- | :--- |
| 红绿 TDD | 见第 4 节；每项重构均通过临时变异/断言反转确认能产生行为级失败，恢复后全绿 | 已记录真实失败断言与恢复结果 |
| 属性测试 | `crates/cbx-ipc/tests/property_ipc_v2.rs`（proptest）；`crates/cbx-daemon/tests/daemon_cli_properties.rs`；`crates/cbx-ui-core/tests/formatting_contract.rs`；`crates/cbx-sync/tests/compat_sync_fixtures.rs`（固定 seed 0xC0FFEE）；`crates/cbx-updater/tests/compat_updater_fixtures.rs`（固定 seed 0xF1CE）；既有 `cbx-platform-shared` / `cbx-engine` / `cbx-storage` / `cbx-shell-fsm` 属性测试 | 全部通过；随机用例固定 seed/案例数，可复现 |
| 反例测试 | IPC 噪声/截断/非法 UTF-8/版本失配；存储损坏库、缺列、未来 schema v9；指针未来版本/损坏 TOML；同步/更新错误版本、篡改签名、路径穿越、symlink、条目洪水；平台隐私/权限/错误降级反例 | 全部通过，均按 Fail-Closed 断言 |
| 等价类划分 | IPC 帧类型（合法/无前缀/空/非法 JSON/超限/CRLF）；CLI 参数等价类与组合；配置完整/缺失热键/旧字段/非法类型；存储指针三种状态；同步 cache/status 字段缺省与错误类型 | 已形成单元/集成断言矩阵 |
| 边界值测试 | IPC 帧 32 MiB 精确/超限边界与 DEK 长度 0/1/62–66；`--paste-slot` 0/1/9/10/边界；相对时间 45s/60s 等阈值；归档 256 MiB 常量与条目洪水；历史 schema v1/v3→v4、vault v1→v2 | 全部通过 |
| 场景化集成测试 | `crates/cbx-ui-shell/src/headless_*_tests.rs`（注入内存剪贴板，无头 GPUI）；`crates/cbx-storage/tests/compat_storage_migrations.rs` open→list/search/snapshot→close→reopen；`crates/cbx-sync` 多端收敛与离线缓存；`crates/cbx-updater` 归档评估/staging；`crates/cbx-daemon` CLI/宿主场景 | 全部通过；测试使用临时目录/隔离运行时，不污染宿主机 |
| 兼容性测试 | `crates/cbx-ipc/tests/golden_ipc_v2.rs`；`crates/cbx-engine/tests/compat_config_fixtures.rs`；`compat_storage_pointer.rs`；`crates/cbx-storage/tests/compat_storage_migrations.rs`；`crates/cbx-sync/tests/compat_sync_fixtures.rs`；`crates/cbx-updater/tests/compat_updater_fixtures.rs` | 全部通过；静态夹具保存在各 crate `tests/fixtures/compat/` |
| 性能与资源测试 | `crates/cbx-engine/tests/scale_50k_benchmark.rs`（50,000 条数据水合 `< 2,500ms`、五维检索预算、裁剪一致性）；`perf_benchmarks.rs`；见第 5 节实测 | 通过；预算未放宽 |
| 架构公理与契约 | `crates/cbx-model/tests/architecture_axioms.rs` + `tests/axioms/**`：精确 22-Crate DAG、零跨端依赖、unsafe 隔离、非平台零 `target_os`、薄组合根、daemon 零 GPU、文档链接/路径同步、文件与函数规模 | 48 passed / 2 ignored（维护辅助） |

## 3. 测试覆盖率报告（LLVM 实测）

采集命令：`cargo llvm-cov --workspace --all-targets --summary-only`（Windows x86_64，稳定工具链；行/区域/函数计数来自 LLVM 插桩）。

**总计**：
- **行覆盖**：`101,049 / 142,819` 行命中 **70.75%**
- **区域覆盖**：`151,317 - 45,352 = 105,965` 命中 **70.03%**
- **函数覆盖**：`12,752 - 4,154 = 8,598` 命中 **67.42%**
- **分支覆盖**：当前稳定 LLVM 工具链未提供分支计数器（`0/0`，`-`），分支语义通过等价类/边界/反例/场景测试矩阵覆盖。

| Crate | 测试数（通过） | 行覆盖 | 函数覆盖 | 区域覆盖 |
| :--- | :---: | :---: | :---: | :---: |
| cbx-app（薄入口） | 0（入口由 smoke/指标守护） | 0.00% (0/6) | 0.00% (0/2) | 0.00% (0/6) |
| cbx-daemon | 21 | 25.63% (788/3075) | 30.20% (61/202) | 26.81% (824/3074) |
| cbx-engine | 195 | 84.69% (11459/13531) | 79.08% (975/1233) | 81.59% (12140/14880) |
| cbx-ipc | 23 | 95.84% (392/409) | 100.00% (31/31) | 94.71% (358/378) |
| cbx-model | 143 | 91.44% (4337/4743) | 92.70% (470/507) | 92.58% (5229/5648) |
| cbx-ocr | 37 | 73.91% (2230/3017) | 68.75% (198/288) | 74.30% (2330/3136) |
| cbx-platform（门面） | 10 | 71.03% (434/611) | 70.59% (48/68) | 70.59% (360/510) |
| cbx-platform-linux | 138 | 84.97% (6682/7864) | 80.43% (604/751) | 86.24% (7423/8607) |
| cbx-platform-macos | 61 | 73.69% (1843/2501) | 62.75% (192/306) | 78.50% (2162/2754) |
| cbx-platform-shared | 177 | 81.40% (8552/10506) | 82.15% (842/1025) | 81.20% (9392/11566) |
| cbx-platform-win | 91 | 51.75% (4625/8938) | 57.06% (469/822) | 53.17% (5145/9676) |
| cbx-runtime | 142 | 67.25% (8106/12053) | 69.79% (857/1228) | 68.09% (8463/12430) |
| cbx-shell-fsm | 71 | 93.13% (3093/3321) | 92.95% (211/227) | 92.56% (3459/3737) |
| cbx-storage | 127 | 80.41% (8884/11048) | 58.42% (694/1188) | 70.10% (8368/11937) |
| cbx-sync | 67 | 87.46% (4340/4962) | 79.43% (332/418) | 84.03% (4662/5548) |
| cbx-ui-core | 15 | 72.67% (234/322) | 70.21% (33/47) | 77.94% (272/349) |
| cbx-ui-history | 78 | 73.74% (14733/19979) | 69.43% (1113/1603) | 72.46% (15235/21025) |
| cbx-ui-primitives | 29 | 89.59% (1954/2181) | 87.34% (207/237) | 89.90% (2324/2585) |
| cbx-ui-settings | 31 | 75.98% (8354/10995) | 59.78% (489/818) | 74.13% (7679/10359) |
| cbx-ui-shell | 116 | 33.48% (5230/15621) | 32.41% (352/1086) | 33.71% (5232/15520) |
| cbx-ui-vault | 7 | 51.29% (1194/2328) | 37.08% (66/178) | 47.83% (1156/2417) |
| cbx-updater | 66 | 74.56% (3585/4808) | 72.69% (354/487) | 72.50% (3752/5175) |
| **合计** | **1645**（另 4 ignored） | **70.75%** | **67.42%** | **70.03%** |

覆盖率缺口主要来自依赖宿主机/真实桌面会话的原生交互分支（Windows 真实剪贴板/钩子/托盘、macOS AppKit/NSWindow/AX、Linux X11/Wayland 会话路径）以及平台 UI 渲染/提示层；这些路径通过跨目标静态检查、平台单测、沙箱冒烟与既有 L1/L2 测试矩阵覆盖，但本机 Windows 环境未做真实 macOS/Linux 桌面会话实测，报告如实标注。

## 4. 红绿 TDD 证据

| Task | 守卫测试 | 故意破坏/失败行为 | 恢复后结果 |
| :--- | :--- | :--- | :--- |
| Task 3 `cbx-ipc` | `boundary_frame_limit_accepts_exact_limit_and_discards_oversized_without_losing_next_frame`；`golden_ipc_v2_frames_match_baseline_wire_bytes_exactly` | 将帧上限判断 `<=` 改为 `<` 后精确上限帧失败；将金样 `req_id:42` 改为 `43` 后字节漂移失败 | 恢复后 23 项 IPC 测试全绿 |
| Task 4 `cbx-runtime` | `runtime::worker_supervisor::tests::counterexample_self_healing_actor_recovers_via_idle_poll_without_external_signals` | 破坏 `poll_health_with` 的自愈重拉判断后断言 `actor.poll_health(...)` 红灯 | 恢复后 runtime 测试全绿 |
| Task 5 `cbx-daemon` | `daemon::tests::property_early_cli_and_minimized_parser_invariants_hold_across_arg_permutations` | 移除 `is_start_minimized_requested` 中 `!toggle_requested` 守卫，`--toggle` 覆盖静默别名失败 | 恢复后 daemon 21 项测试全绿 |
| Task 6 UI crates | `formatting_contract::relative_time_equivalence_classes_and_unit_boundaries` | 将 `diff_secs < 45` 改为 `<= 45`，45s 边界输出 `"刚刚"` 而期望 `"1m"` 失败 | 恢复后 UI/契约测试全绿 |
| Task 7 thin app | 薄组合根公理 | 临时在 cbx-app src 目录新增额外模块文件触发公理失败（文件集合 `[daemon_main.rs, extra.rs, main.rs]` ≠ 预期） | 删除后 architecture_axioms 48 passed |
| Task 8 兼容套件 | `future_history_and_vault_schema_versions_fail_closed_without_rewriting_metadata`；配置兼容测试 | 迁移未来 schema v9 曾被旧逻辑覆盖写为当前版本（已修为 Fail-Closed）；断言 `Alt+V` 改 `Alt+X` 产生真实失败 | 夹具与未来版本测试全部通过（5 项存储迁移 + 30 项 config/pointer/sync/updater） |

## 5. 性能与资源实测

| 基准 | 命令 | 实测结果 |
| :--- | :--- | :--- |
| 50,000 条多格式水合 + 五维检索 + 受保护裁剪 | `cargo test -p cbx-engine --test scale_50k_benchmark -- --nocapture` | 1 passed，0 failed，耗时 **21.28s**；既有 2,500ms 水合上限与检索延迟预算全部通过 |
| 热索引/配置读烟雾与懒快照 | `cargo test -p cbx-engine --test perf_benchmarks -- --nocapture` | 2 passed，1 ignored（release 微基准按设计 ignored）；`BENCH_5K: empty_query=89us common_query(http)=6472us rare_query(invoice982)=926us mutex_cfg_clone=476ns arcswap_cfg_load=50ns sink=5020/200000000`；`BENCH_LAZY_SNAPSHOT: visible_write=1378us/op hidden_write=1056us/op wakeup_materialize=502us` |
| 守护依赖闭包 | `cargo tree -p cbx-app --no-default-features -e normal` | 0 条 `gpui|cbx-ui-|cbx-sync|ureq|tokio` 匹配；未在本机执行 release 二进制 RSS ≤10 MiB 真机门禁（需三端 CI/release 环境） |

## 6. 未实测边界与限制

- 本机为 Windows x86_64：macOS AppKit/NSWindow/Vision 与 Linux X11/Wayland/Portal/EIS 的真实桌面会话仅完成跨目标 `cargo clippy` 与单元/夹具测试，未在真机 macOS/Linux 桌面执行端到端交互；对应结论在提交与文档中标记为“未真机实测”。
- Windows 真实中文输入法（IME）首键组合与真实原生剪贴板/钩子/托盘交互未在自动化无头测试中覆盖（无头测试注入内存剪贴板）；保留既有 `--smoke-test` / `--diagnose` 由三端 CI 执行。
- 稳定工具链未提供 LLVM 分支计数器；分支语义通过等价类、边界、反例与场景测试覆盖，不伪造百分比。
- 4 项 ignored 测试为既有维护辅助/发布微基准项（architecture_axioms 2 项、engine perf 1 项、storage 1 项），不属于回归失败。
