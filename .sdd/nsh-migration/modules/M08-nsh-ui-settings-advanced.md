# M08：长尾设置页、技能与插件中心、观测检查器 UI

> **所属阶段**：Phase 3 ｜ **前置依赖**：`M05`、`M06`、`M07`（Gate 2 通过后可与 `M09` 并行开发） ｜ **解锁下游**：`M10`
> **文档清理规范**：本模块开发验收并合入后，**必须在同一 PR 中执行 `git rm .sdd/nsh-migration/modules/M08-nsh-ui-settings-advanced.md`** 并更新 [PROGRESS.md](../PROGRESS.md) 为 `✅ Done（文档已清理）`。

---

## 1. 模块目标

补齐除 `M07` 之外的全部设置域、技能与插件中心以及高级观测检查器界面，实现业务管理能力的 **100% 桌面功能追平**（仍严格不包含已移除的悬浮球/悬浮窗）。

---

## 2. 参考现有代码与契约映射（按子域分组，支持多人并行分包）

| 子域 | 参考 Vue 组件 | 涉及 Routes / Events |
|---|---|---|
| **A. 记忆系统与无内容健康诊断** | `MemorySettings.vue` + 9 个 `Memory*Panel.vue` + `NowledgeMemSettings.vue` + `chat/MemoryTurnDialog.vue` | `memory.routes.ts`, `nowledgeMem.routes.ts` / `memory.events.ts` |
| **B. 知识库管理** | `KnowledgeBaseSettings.vue`、`BuiltinKnowledgeSettings.vue`、`ExternalKnowledgeSettings.vue`、`KnowledgeFile.vue`、`KnowledgeFileItem.vue` | `knowledge.routes.ts` / `knowledge.events.ts` |
| **C. 技能与插件中心** | `src/renderer/src/pages/plugins/*`（17 个文件：`PluginsHubPage`、`PluginsCatalogPage`、`OfficialPluginDetailPage`、`McpPluginsPage`、`OcrPluginsPage`、`SkillsPluginsPage`、`UserPluginDetails`、`UserPluginInstallDialog`、`FreefallPermissionsCard`、`skills/*`）+ `PluginsSettings.vue` | `plugins.routes.ts`, `skills.routes.ts`, `skillSync.routes.ts` / `plugins.events.ts`, `skills.events.ts`, `skillSync.events.ts` |
| **D. 外部代理（ACP）与 DeepChat Agents** | `AcpSettings.vue`、`AcpDebugDialog.vue`、`DeepChatAgentsSettings.vue`、`src/renderer/src/components/acp/*`（4 个文件） | `acp-auth.routes.ts`, `acp-extensions.routes.ts` / `acp-auth.events.ts`, `acp-extensions.events.ts` |
| **E. 远程通道、定时任务、通知钩子** | `RemoteSettings.vue`、`RemoteChannelDefaults.vue`、`CronJobsSettings.vue`、`cronJobs/*`、`NotificationsHooksSettings.vue` | `remote-control.routes.ts`, `cronJobs.routes.ts`, `notification.routes.ts` / `notification.events.ts` |
| **F. 数据、数据库安全与设备同步** | `DataSettings.vue`、`TunnelSyncSettings.vue`、`DashboardSettings.vue`、`EnvironmentsSettings.vue`、`DebugSettings.vue` | `sync.routes.ts`, `syncHost.routes.ts`, `syncPeer.routes.ts`, `database-security.routes.ts`, `device.routes.ts`, `debug.routes.ts`, `performance.routes.ts` / `sync.events.ts` |
| **G. OCR 与工具链管理** | `OcrSettings.vue`、`ToolchainsSettings.vue`、`toolchains/ToolchainKindCard.vue` | `ocr.routes.ts`, `toolchains.routes.ts` / `toolchains.events.ts` |
| **H. 时间线与轨迹检查器** | `src/renderer/src/components/tape-inspector/*`（10 个文件）、`src/renderer/src/components/trace/TraceDialog.vue` | `sessions.routes.ts`（inspector 路由）, `runs.routes.ts` |

---

## 3. 目标模块布局

```text
apps/desktop-nsh/src/features/
├── settings/pages/
│   ├── MemorySettingsPage.tsx          # 子域 A（配置/列表/指令/画像/影响审查/生命周期/无内容诊断面板）
│   ├── KnowledgeBasePage.tsx           # 子域 B（内置与外部知识库 + 文件队列与状态）
│   ├── AcpAndAgentsPage.tsx            # 子域 D（ACP 扩展目录/认证/终端登录/调试 + DeepChat Agents）
│   ├── RemoteControlPage.tsx           # 子域 E（飞书等通道绑定与默认会话策略）
│   ├── CronJobsPage.tsx                # 子域 E（任务列表/Cron 表达式/详情/执行记录/会话选择）
│   ├── NotificationsHooksPage.tsx      # 子域 E
│   ├── DataAndSyncPage.tsx             # 子域 F（备份导入导出、SQLCipher 加密开关与改密、设备配对与同步）
│   ├── OcrAndToolchainsPage.tsx        # 子域 G（OCR 提供方/模型状态 + uv/node 等工具链检测安装）
│   ├── DashboardAndDebugPage.tsx       # 子域 F（使用概览可用 nsh/base/plot 原生图表 + 性能诊断）
├── plugins-hub/
│   ├── PluginsHubView.tsx              # 子域 C（官方插件/用户 Git·ZIP 包安装/技能包三层绑定/外部导入）
│   └── PluginSettingsDialog.tsx        # 替代 Electron pluginSettingsWindow，复用 NSH <Window kind="dialog"> 或 <Dialog>
└── inspector/
    ├── TapeInspectorPanel.tsx          # 子域 H（虚拟化时间线 + 可拖拽分栏 + 事实详情 JSON 视图）
    └── TraceDialog.tsx                 # 子域 H（运行轨迹弹窗）
```

---

## 4. 关键工程与安全约束

1. **记忆无内容诊断红线**（对齐 `docs/requirements/memory.md`）：
   - `MemoryDiagnosticsPanel` 只渲染有界数值、布尔、时间与封闭枚举（延迟、降级原因、队列、向量资源、服务压力），严禁展示任何记忆原文、查询文本或服务商原始异常。
2. **技能三层授权与外部导入规则**（对齐 `docs/requirements/plugins-and-skills.md`）：
   - 明确区分“全局技能包安装”、“Agent 级绑定”与“Session 级勾选”；导入外部工具技能时绝不隐式自动启用目标 Agent，覆盖冲突必须经二次确认。
   - 用户新安装插件默认禁用，安装前清晰呈现来源、提交、命令、端点与环境变量需求。
3. **电脑操作平台门禁**：
   - 在插件中心与设置中严格遵循后端返回的平台能力声明：macOS 14+ 只展示 Freefall，Windows/Linux 只展示 CUA，不支持平台明确隐藏或提示降级。
4. **插件设置窗口收敛**：
   - 原 Electron `src/main/desktop/pluginSettingsWindow.ts` 独立窗口在 NSH 中收敛为受控 `<Window id="plugin-settings" kind="dialog">` 或 `<Sheet>`，插件无法自行弹出失控窗口。
5. **图表组件替代**：
   - `DashboardSettings` 或诊断统计图直接使用 `nsh/base/plot`（`Plot`、`Bar`、`Line`、`Area`）原生绘制，无需引入 `@unovis` 或浏览器图表库。

---

## 5. 实施步骤清单

- [ ] **Step 1**：完成子域 A（记忆管理 + 无内容健康诊断 + NowledgeMem）与子域 B（知识库与文件索引队列）。
- [ ] **Step 2**：完成子域 C（插件中心、官方/用户插件安装审查、技能三层绑定、外部工具技能导入、插件设置窗）。
- [ ] **Step 3**：完成子域 D（DeepChat Agents、ACP 扩展与认证弹窗、终端登录弹窗 `Terminal` 复用）与子域 G（OCR 与工具链）。
- [ ] **Step 4**：完成子域 E（远控通道、定时任务、通知钩子）与子域 F（数据备份导入导出、SQLCipher 数据库加密开关/改密、设备配对与自动同步、Dashboard 与 Debug）。
- [ ] **Step 5**：完成子域 H（`TapeInspectorPanel` 时间线检查器与 `TraceDialog`），接入主对话页快捷入口。
- [ ] **Step 6**：将全部页面注册进 `M07` 的 `SettingsWindow` 与主壳导航，移除所有 Phase 2 占位项。

---

## 6. 验收与自检命令

- [ ] `nsh check apps/desktop-nsh && nsh test apps/desktop-nsh` 通过。
- [ ] 逐域实机冒烟：记忆开关与健康诊断（无原文泄漏）、知识库添加/检索、技能安装与 Agent 绑定隔离、定时任务创建与运行查看、数据库加密开启/重启解锁/关闭、设备同步状态展示、Tape Inspector 时间线浏览。
- [ ] 仓库检查通过：`pnpm run format:check && pnpm run i18n && pnpm run lint && pnpm run typecheck`。

---

## 7. 收尾清理清单（PR 合入前必做）

- [ ] 在同一 PR 中执行 `git rm .sdd/nsh-migration/modules/M08-nsh-ui-settings-advanced.md`。
- [ ] 更新 [PROGRESS.md](../PROGRESS.md) 中 `M08` 状态为 `✅ Done（文档已清理）`。
- [ ] 勾选 [plan.md](../plan.md) 中 `3.1`。
