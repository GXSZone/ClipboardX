# ClipboardX 子系统契约与领域知识索引 (`docs/subsystems/README.md`)

> 本目录存放 ClipboardX 核心子系统的设计真相与边界契约。
> 改动任一子系统前，请先查阅对应参考文档并对照真实源码验证。

---

## 子系统契约清单

| 领域 / 子系统 | 职责与核心内容 | 文档路径 |
| :--- | :--- | :--- |
| **22-Crate 平台隔离与单点排障** | 三层同异分离、三端排障定位表、跨端剪贴板序列/隐私/macOS 重试不变量与公理门禁 | [platform-isolation.md](platform-isolation.md) |
| **存储、检索与同步** | 置顶序号、热索引分页、冷搜索候选、CAS/保险箱/AEAD 边界与 WebDAV 同步及凭据保存契约 | [storage-and-sync.md](storage-and-sync.md) |
| **运行时、双进程 IPC 与更新器** | 声明式 CLI、双进程 IPC v2 与有界写线程、受管线程自愈、自更新原子替换与 OCR 归档闸门 | [runtime-ipc-and-updater.md](runtime-ipc-and-updater.md) |
| **窗口外壳、交互与预览** | 顺序粘贴队列、多屏几何与菜单宽限、分层预览缓存与动态脱敏、UI 无障碍及形式化模型检验 | [shell-and-interaction.md](shell-and-interaction.md) |
| **GPUI 借用期重入边界** | 持 GPUI 借用期间禁止同步调用可重入原生 API 的规则与已知点清单（评审规则，非自动门禁） | [gpui-reentrancy-boundaries.md](gpui-reentrancy-boundaries.md) |

## 全局工程治理索引

| 文档 | 职责 | 路径 |
| :--- | :--- | :--- |
| **全局架构宪章（SSOT）** | Workspace 严格 DAG、Rust 2024 门禁、务实瘦身依赖与高内聚原则 | [../../AGENTS.md](../../AGENTS.md) |
| **工程代码规范与强验收门禁** | 变更原则、红绿验收、双二进制门禁、多 Agent 防撞纪律与发版核查 | [../code-standards.md](../code-standards.md) |
| **社区 PR 安全与致谢规范** | Harm-First 安全熔断、署名致谢规则与维护边界 | [../contributors.md](../contributors.md) |
| **实战经验教训库** | 机器门禁速查表与不可静态检查的高频实战踩坑 | [../../LESSONS.md](../../LESSONS.md) |

---

## 同步维护规范

1. **同提交同步更新**：凡修改了某子系统的职责边界、公开接口、状态机流转、平台兼容策略或失败降级行为，**必须在同一提交中同步更新对应的子系统文档**；严禁提前写入尚未合入主干代码的行为假设。
2. **单一事实、拒绝流水账与易过期计数**：文档描述长期有效的不变量与边界约束并链接真实文件路径与符号名；严禁手工维护历史提交哈希追溯表，也不在正文写死易随版本漂移的测试数或公理条数。
3. **严禁堆砌过程性草稿**：本目录只保留长期有效的架构真相；临时头脑风暴、重构过程方案或一次性执行计划严禁提交入库。
