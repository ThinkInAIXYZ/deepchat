# M14：Phase 4 Wave 4 — 本地控制面、定时调度、技能、ACP、插件监督与远控通道迁入 Rust

> **所属阶段**：Phase 4 Wave 4 ｜ **前置依赖**：`M13` ｜ **解锁下游**：`M15`
> **文档清理规范**：本波次迁入验收并移除对应 Node 子系统与后台工作进程后，**必须在同一 PR 中执行 `git rm .sdd/nsh-migration/modules/M14-rust-wave4-control-channels.md`** 并更新 [PROGRESS.md](../PROGRESS.md) 为 `✅ Done（文档已清理）`。

---

## 1. 波次目标

将所有**外围常驻后台服务、代理控制面与生命周期监督者**从剩余的 Node Sidecar 迁入统一 Rust 核心（`native/deepchat-core/`），彻底消除剩余的 2 个独立 Node 后台工作子进程（`schedulerUtilityHost`、`backgroundExecUtilityHost`），让除 MCP 之外的全部后台能力收敛为单一低功耗 Rust 进程。

---

## 2. 待迁出 Node 模块清单（约 8 万行）

| 子系统 | 现有 Node 目录 | 核心产品与安全约束（参考 `docs/requirements/`） |
|---|---|---|
| **1. 本地 CLI 控制面** | `src/main/cli/`（24 文件，10.8k 行） | 只监听本机并校验调用者、能力范围、一次性请求关联与参数摘要；应用退出时先拒新请求再有界取消活跃任务；启动器更新仅改可证明归属且未被篡改的文件；严禁凭据进入终端输出。 |
| **2. 持久化定时任务调度** | `src/main/scheduler/`（14 文件，含 `schedulerUtilityHost`） | 基于 Rust `cron` 表达式解析 + 电源挂起恢复补偿，直接写入 `M12` 统一 SQLite 库并触发 `M13` Rust 会话执行，**退役 `schedulerUtilityHost` 独立子进程**。 |
| **3. 后台命令执行与工具目录** | `src/main/tool/`（27 文件）+ `src/main/agent/shared/process/`（含 `backgroundExecUtilityHost`）+ `src/main/toolchains/`（12 文件） | 统一进程树清理、WSL/Git Bash 支持（保持近期 `8cab92f58` 语义）、封闭逐工具权限裁决、**退役 `backgroundExecUtilityHost` 独立子进程**。 |
| **4. 技能三层模型与同步** | `src/main/skill/`（36 文件，12.4k 行） | 保持全局包 / Agent 绑定 / Session 选择三层授权与运行期快照；单一变更门 + 暂存校验可恢复替换；导入外部技能不自动启用目标 Agent；ACP 不获得完整本地技能正文。 |
| **5. 外部代理协议（ACP）** | `src/main/agent/acp/`（全部 ACP 目录） | 能力协商决定可用操作；本地事实源 + 远端目录关联 + 指纹去重；不重放被拒绝提示；结合 `M11` Rust PTY 实现终端交互登录与重连至多一次重试。 |
| **6. 插件生命周期监督者与钩子** | `src/main/plugin/`（13 文件）+ `src/main/hook/`（6 文件）+ `src/main/approval/`（3 文件） | 唯一监督边界管理 `freefall`/`cua`/`feishu`/`nowledge-mem`/`memcode` 与用户插件；首次调用校验发布摘要/平台签名/文件集合；崩溃残留触发隔离；默认最小环境变量；停用卸载彻底清理全部资源。 |
| **7. 远程消息通道（Remote Control）** | `src/main/remote/`（54 文件，21.2k 行） | 飞书（WebSocket/HTTP 回调替代 `@larksuiteoapi/node-sdk`）及其他远控通道在 Rust 异步任务中低功耗常驻，直连 `M13` Rust 会话执行与投递。 |

---

## 3. 实施步骤清单

- [ ] **Step 1**：迁入 **后台命令执行、工具权限裁决与工具链管理**（退役 `backgroundExecUtilityHost`），接管 `tools.*`、`approvals.*`、`toolchains.*`。
- [ ] **Step 2**：迁入 **定时任务调度器**（退役 `schedulerUtilityHost`），接管 `cronJobs.*`。
- [ ] **Step 3**：迁入 **技能三层管理与同步** 及 **插件唯一生命周期监督者 + 钩子系统**，接管 `skills.*`、`skillSync.*`、`plugins.*`、`computerUse.*`。
- [ ] **Step 4**：迁入 **外部代理协议（ACP）运行时与目录**，接管 `acp-auth.*`、`acp-extensions.*`。
- [ ] **Step 5**：迁入 **本地 CLI 控制面服务端**（`src/cli/` 保持现有终端协议完全兼容，或一并编译为 Rust 单文件 `deepchat` CLI 二进制！），接管 `cli.*`。
- [ ] **Step 6**：迁入 **远程消息通道运行时**，接管 `remote-control.*`，移除 `@larksuiteoapi/node-sdk`、`cron-parser`、`@agentclientprotocol/sdk`、`acp-extension-core` 等 Node 依赖。

---

## 4. 验收与自检命令

- [ ] 三端验证 `deepchat` CLI 全量命令（状态查询、审批确认、文件/OCR/模型调用、应用退出失败闭合）。
- [ ] 验证定时任务跨系统休眠/唤醒触发、运行记录持久化和取消。
- [ ] 验证技能导入/改名冲突/覆盖确认/Agent 隔离与运行期快照不变性。
- [ ] 验证至少 1 个真实 ACP 外部代理的认证、会话目录、导入、继续、关闭与断连诊断。
- [ ] 验证 macOS Freefall 与 Win/Linux CUA 插件的按需启动、完整性校验失败阻断、崩溃隔离与卸载清理。
- [ ] 验证飞书远程通道消息收发、绑定与默认会话策略。
- [ ] 进程监控确认 `schedulerUtilityHost` 与 `backgroundExecUtilityHost` 已彻底消失。
- [ ] `cargo test`、`nsh check`、`nsh test` 与仓库 `lint`/`typecheck` 全绿。

---

## 5. 收尾清理清单（PR 合入前必做）

- [ ] 删除已退役的 `src/main/schedulerUtilityHostEntry.ts`、`src/main/backgroundExecUtilityHostEntry.ts` 及 Wave 4 对应 Node 目录。
- [ ] 在同一 PR 中执行 `git rm .sdd/nsh-migration/modules/M14-rust-wave4-control-channels.md`。
- [ ] 更新 [PROGRESS.md](../PROGRESS.md) 中 `M14` 状态为 `✅ Done（文档已清理）` 并更新进程数与内存对比数据。
- [ ] 勾选 [plan.md](../plan.md) 中 `4.4`。
