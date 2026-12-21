# M13：Phase 4 Wave 3 — 会话、服务商/OAuth、记忆引擎与设备同步迁入 Rust（消除 `dim-host` 双跳）

> **所属阶段**：Phase 4 Wave 3 ｜ **前置依赖**：`M12` ｜ **解锁下游**：`M14`
> **文档清理规范**：本波次迁入验收并移除对应 Node 领域代码后，**必须在同一 PR 中执行 `git rm .sdd/nsh-migration/modules/M13-rust-wave3-domain-sync.md`** 并更新 [PROGRESS.md](../PROGRESS.md) 为 `✅ Done（文档已清理）`。

---

## 1. 波次目标与架构跃迁

本波次是整个去 Node 化进程中**性能与架构收益最大的一次合并**：
- 当前主对话每发一条消息要经历：`NSH UI → ext Rust → Node Headless Core → Unix Socket → Rust dim-host → 回调 Node ProductGateway → 再回 dim-host`。
- 依托 `M12` 已到位的统一 Rust 存储层（`deepchat-storage`），将 **会话管理、服务商目录与 OAuth、记忆编排、知识库编排与设备自动同步** 迁入 Rust，并与 `native/dim-host` 融合成**统一 Rust 核心服务（`deepchat-daemon` 或内嵌服务）**，**彻底消灭 Node ↔ `dim-host` 双跳网关与重复缓存**！

---

## 2. 待迁出 Node 模块清单（约 12 万行核心业务）

| 领域 | 现有 Node 目录 | 关键保留不变量（参考 `docs/decisions/` & `docs/requirements/`） |
|---|---|---|
| **1. 会话与代理桥接** | `src/main/session/`（63 文件）、`src/main/agent/dim/`（59 文件）、`src/main/tape/`（51 文件）、`src/main/orchestration/`（11 文件） | 直接对接 `dim-agent-runtime` / `SessionStore` / `TimelineStore`；保留物理运行因果持久化（先记事实再投影）、未知效果停放不重放、`deepchat/input-representation` 扩展事实与时间线检查器投影。 |
| **2. 服务商目录与 OAuth** | `src/main/provider/`（65 文件，含 `auth/chatgpt`、`auth/xaiGrok`、`auth/githubCopilot*`、`catalog/`） | 严格维持服务商身份 / 传输协议 / 模型能力三层分离、聚合模型两阶段解析、生成参数有效请求策略不破坏用户保存值、ChatGPT 官方登录与单飞凭据刷新轮换（不恢复旧 Codex 路径）。 |
| **3. 记忆引擎与知识库编排** | `src/main/memory/`（69 文件）、`src/main/knowledge/`（8 文件）、`src/main/nowledgeMem/`（1 文件） | 保持三层质量证据、无内容运行诊断（有界数值/布尔/时间/封闭枚举）、按智能体限额清理、基于 `M12` 精确向量扫描 + FTS5 混合检索；知识库与记忆严格区分查询与索引用途。 |
| **4. 设备自动同步与备份** | `src/main/sync/`（29 文件，含 `host/`、`peer/`、`replica/`） | 保持领域单元 LWW（修改时间 + 设备 ID 决胜）、墓碑传播、派生向量留本机、准入前等待原生执行空闲并写唯一接收入库回执（`NativeReplicaRecovery` 持久化日志与原子回滚）；**不再需要跨进程关闭/重启 `dim-host` 的冷切换开销**！ |
| **5. 文件解析与导出** | `src/main/file/`（20 文件）、`src/main/exporter/`（10 文件） | 用 Rust 生态替换文档读取（PDF/DOCX/XLSX/ODT/PPTX 按文档顺序提取）与 Markdown/HTML/JSON 导出，保留零温度等字段原值。 |

---

## 3. 目标架构合并方式

```text
NSH UI (TSX)
   │
   ▼
ext/deepchat-native (薄桥) ──▶ deepchat-core-rs (融合原 native/dim-host + deepchat-storage + Wave 1-3 领域)
                                    │
                                    └──(仅 Wave 4-5 尚未迁出的 CLI/Scheduler/Skill/ACP/Plugin/Remote/MCP 路由)──▶ 精简后的 Node Sidecar
```

- **切流顺序（按子域灰度，每一步独立可测）**：
  1. 先迁 **服务商目录 + 模型能力解析 + OAuth 账号刷新**（`providers.*`、`models.*`、`oauth.*`）。
  2. 再迁 **会话目录 + `dim` 代理直连 + 投影存储 + 文件/导出**（`sessions.*`、`chat.*`、`runs.*`、`media.*`、`file.*`、`orchestration.*`），将原 `productGateway.ts` 的 Rust↔Node 回调全部改为进程内 trait 调用！
  3. 再迁 **记忆引擎 + 知识库**（`memory.*`、`knowledge.*`、`nowledgeMem.*`），跑通全套记忆评估门禁。
  4. 最后迁 **设备同步主机/副本与备份导入**（`sync.*`、`syncHost.*`、`syncPeer.*`），复用 `native/dim-host/src/archive_*.rs` 原生归档能力，简化冷切换锁。

---

## 4. 实施步骤清单

- [ ] **Step 1**：搭建 `native/deepchat-core/` Rust workspace crate，整合 `native/dim-host` 的全部插件装配与 `M12` `deepchat-storage`，保留上游 `dim-source` 补丁哈希与 provenance 校验纪律。
- [ ] **Step 2**：迁入服务商目录、能力解析器、ChatGPT/Copilot/Grok OAuth 单飞刷新，通过 Strangler Router 接管 `providers.*`、`models.*`、`oauth.*`。
- [ ] **Step 3**：迁入会话主流程、消息流投影、`dim` 进程内产品上下文与凭据端口、文件解析与导出，接管 `sessions.*`、`chat.*`、`runs.*`、`media.*`、`file.*`、`orchestration.*`。
- [ ] **Step 4**：迁入记忆提取/检索/生命周期/无内容诊断与知识库编排，接管 `memory.*`、`knowledge.*`、`nowledgeMem.*`。
- [ ] **Step 5**：迁入设备同步 Host/Peer/Replica 与手动备份恢复，接管 `sync.*`、`syncHost.*`、`syncPeer.*`。
- [ ] **Step 6**：删除 Node 侧已退役的对应目录及纯 Node 依赖（如 `mammoth`、`pdf-parse-new`、`xlsx`、`turndown`、`google-auth-library`、`@aws-sdk/client-bedrock` 等视 Rust 覆盖度清理），更新 [PROGRESS.md](../PROGRESS.md) 性能数据。

---

## 5. 验收与自检命令

- [ ] 完整复现既有 `smoke:dim` 的 14 项核心契约（运行时集成、附件、推理、媒体、匿名、技能快照、队列、归档、原生同步、标题模型、决策与插件钩子），在 Rust 核心内全部绿灯。
- [ ] 记忆质量门禁（固定语料检索评估、无内容诊断隐私断言、异常关闭恢复）全部通过。
- [ ] 双设备真实同步验收（含活跃会话忙碌等待准入、中途断线续传、删除墓碑、加密配置不泄露同步）。
- [ ] 实测主对话首字延迟（TTFT）与长对话总内存较 Wave 2 再次下降，且零 Node↔`dim-host` 跨进程回调。
- [ ] `cargo test`、`nsh check`、`nsh test` 与全量回归测试通过。

---

## 6. 收尾清理清单（PR 合入前必做）

- [ ] 清理原 `src/main/agent/dim/` 中已失效的跨进程网关胶水代码。
- [ ] 在同一 PR 中执行 `git rm .sdd/nsh-migration/modules/M13-rust-wave3-domain-sync.md`。
- [ ] 更新 [PROGRESS.md](../PROGRESS.md) 中 `M13` 状态为 `✅ Done（文档已清理）`。
- [ ] 勾选 [plan.md](../plan.md) 中 `4.3`。
