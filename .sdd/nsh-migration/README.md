# DeepChat → NSH 迁移实施工作区

本目录是 `feat/nsh-migration` 分支的**实施期临时工程手册与进度看板**，用于让任意开发者（或协作 Agent）认领任一模块后无需反复翻查全局背景即可直接开工。

> **⚠️ 文档生命周期与强制清理规范（必须遵守）**
>
> 1. **仅限实施期使用**：`modules/M*.md` 是为开发落地编写的详细施工文档（包含具体代码路径、契约文件、接口设计与验收命令），**不属于**仓库长期文档（`docs/`）。
> 2. **模块完工即删除（PR 硬门禁）**：当某个模块（如 `M01`）完成全部代码实现、验收自检与 Code Review、准备合入分支时，**必须在同一个 PR（或收尾 Commit）中执行 `git rm .sdd/nsh-migration/modules/Mxx-*.md` 清理该模块文档**，并在 [PROGRESS.md](./PROGRESS.md) 中将其标记为 `✅ Done（文档已清理）`、补齐合入 PR/Commit 记录，同时勾选 [plan.md](./plan.md) 对应条目。
> 3. **禁止保留“已完成的施工文档”**：代码、类型与测试是完工后的唯一真相；Code Reviewer 有权对“功能已实现但未删除对应 `Mxx` 文档”的 PR 直接 Request Changes。
> 4. **全量收官清理**：当首版本切换完成或 Phase 4 收官后，按规范把长期有效的非代码决策提炼至 `docs/requirements/` 或 `docs/decisions/`，随后删除整个 `.sdd/nsh-migration/` 目录。

---

## 目录索引

| 文件 | 角色 | 何时清理 |
|---|---|---|
| [spec.md](./spec.md) | 架构总规范 RFC（约束、不变量、验收标准） | 迁移目标整体收官时提炼并删除 |
| [plan.md](./plan.md) | 阶段总追踪清单（Phase 0–4） | 迁移目标整体收官时删除 |
| [PROGRESS.md](./PROGRESS.md) | **开发进度看板与模块文档清理台账** | 全部 `M00`–`M15` 清理后随目录删除 |
| `modules/M00`–`M15` | 按功能模块拆分的详细开工手册（共 16 份） | **对应模块开发验收完毕即随 PR 删除** |

---

## 全局模块依赖图（哪些可并行开发）

```mermaid
flowchart TD
    M00["M00: Phase 0 风险 PoC (Gate 0)"] --> M01["M01: src/main 去 Electron 化与 HostPort"]
    M00 --> M03["M03: NSH 骨架 / 主题 / i18n / dc-ui-nsh"]
    M01 --> M02["M02: Headless Core 守护进程与本机 RPC 总线"]
    M02 --> M04["M04: ext/deepchat-native Rust 扩展底座"]
    M03 --> M04

    M04 --> M05["M05: 桌面外壳与核心对话 UI"]
    M04 --> M06["M06: 工作区 / 代码 / Diff / 终端 UI"]
    M04 --> M07["M07: 高频基础设置 UI"]

    M05 --> Gate2{"Gate 2: Alpha 验收"}
    M06 --> Gate2
    M07 --> Gate2

    Gate2 --> M08["M08: 长尾设置与观测检查器 UI"]
    Gate2 --> M09["M09: MCP Apps / Mermaid / YoBrowser / 插件与 CLI"]
    M08 --> M10["M10: 三端打包公证 / 无损升级 / Electron 退役"]
    M09 --> M10

    M10 --> M11["M11: Rust Wave 1 基础设施与媒体"]
    M11 --> M12["M12: Rust Wave 2 加密主库与精确向量扫描"]
    M12 --> M13["M13: Rust Wave 3 会话 / 服务商 / 记忆 / 同步"]
    M13 --> M14["M14: Rust Wave 4 CLI / 调度 / 技能 / ACP / 插件 / 远控"]
    M14 --> M15["M15: Rust Wave 5 MCP 收敛与常驻 Node 退役"]
```

---

## 新人 / 协作 Agent 认领开工 5 步走

1. **查看看板**：打开 [PROGRESS.md](./PROGRESS.md)，挑选前置依赖已标 `✅ Done` 且当前为 `⬜ Todo` 的模块。
2. **锁定认领**：在 [PROGRESS.md](./PROGRESS.md) 将对应模块状态改为 `🚧 In Progress`，填写认领人与子分支名（建议从 `feat/nsh-migration` 切出 `feat/nsh-mXX-<slug>`）。
3. **按手册实施**：打开 `modules/Mxx-*.md`，严格按其中的文件清单、接口约定与验收标准开发；改动期间保持仓库既有代码规范（pnpm only、Oxfmt 单引号无分号 100 列、Conventional Commits）。
4. **运行验证**：跑通该模块手册指定的自检命令以及仓库全局检查（`pnpm run format:check && pnpm run i18n && pnpm run lint && pnpm run typecheck` + 最小相关测试集）。
5. **完工删文档（必做）**：在收尾 PR 中：
   - `git rm .sdd/nsh-migration/modules/Mxx-*.md`
   - 更新 [PROGRESS.md](./PROGRESS.md) 状态为 `✅ Done（文档已清理）` 并记录 PR / Commit
   - 勾选 [plan.md](./plan.md) 对应切片
