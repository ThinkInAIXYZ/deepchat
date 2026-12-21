# M07：高频基础设置 UI（通用 / 外观 / 服务商与模型 / MCP 基础配置）

> **所属阶段**：Phase 2 ｜ **前置依赖**：`M04`（可与 `M05`、`M06` 并行开发） ｜ **解锁下游**：`Gate 2`、`M08`
> **文档清理规范**：本模块开发验收并合入后，**必须在同一 PR 中执行 `git rm .sdd/nsh-migration/modules/M07-nsh-ui-settings-core.md`** 并更新 [PROGRESS.md](../PROGRESS.md) 为 `✅ Done（文档已清理）`。

---

## 1. 模块目标

搭建 NSH 设置独立窗口的导航骨架（`SettingsShell`），并优先完成日常使用频率最高的 **4 大基础设置域**，使 NSH Alpha 版本能够完全脱离 Electron 完成模型配置、账号登录与 MCP 工具接入：
1. **通用与外观设置**（默认模型、语言、字体、浅深主题、代理、隐私、日志、命令 Shell、文件上传）
2. **服务商与模型目录管理**（内置服务商列表、新增自定义服务商、API Key 与自定义头、连通性检测、模型启用/参数配置、Ollama/Azure/Bedrock/Vertex/VoiceAI 特化表单、ChatGPT/GitHub Copilot/Grok 官方 OAuth 登录）
3. **提示词设置**（系统提示词与自定义 Prompt 模板）
4. **MCP 基础配置**（总开关、服务列表、新增/编辑服务、工具/资源/提示词查看、ModelScope MCP 同步、企业身份与 OAuth 认证入口）

---

## 2. 参考现有代码（功能对标清单）

- 设置总壳：`src/renderer/settings/App.vue`、`src/renderer/settings/components/control-center/*`、`SettingsOverview.vue`、`SettingsLeaveGuardDialog.vue`、`AboutUsSettings.vue`、`ReleaseNotes.vue`
- 通用与显示：
  - `CommonSettings.vue`、`common/`（`CommandShellSettingsSection`、`DefaultModelSettingsSection`、`LoggingSettingsSection`、`PrivacySettingsSection`、`ProxySettingsSection`、`UploadFileSettingsSection`）
  - `DisplaySettings.vue`、`display/FontSettingsSection.vue`（**注意：移除其中的悬浮球开关项！**）
  - `PromptSetting.vue`、`prompt/*`
  - `ShortcutSettings.vue`
- 服务商与模型：
  - `ModelProviderSettings.vue`、`ModelProviderSettingsDetail.vue`、`ProviderSettingsShell.vue`、`ProviderCatalog.vue`、`AddProviderFlow.vue`、`ProviderApiConfig.vue`、`ProviderCustomHeadersEditor.vue`、`ProviderModelList.vue`、`ProviderModelManager.vue`、`AddCustomModelButton.vue`、`ProviderRateLimitConfig.vue`、`ProviderConfigImportDialog.vue`、`ProviderDeeplinkImportDialog.vue`
  - 特化服务商：`OllamaProviderSettingsDetail.vue`、`AzureProviderConfig.vue`、`BedrockProviderSettingsDetail.vue`、`VertexProviderSettingsDetail.vue`、`VoiceAIProviderConfig.vue`、`GeminiSafetyConfig.vue`
  - OAuth：`ChatGPTAuth.vue`、`GitHubCopilotOAuth.vue`、`GrokOAuth.vue`
- MCP 基础配置：
  - `McpSettings.vue`、`ModelScopeMcpSync.vue`、`src/renderer/src/components/mcp-config/*`（10 个文件）
- 涉及路由与事件：
  - Routes：`settings.routes.ts`、`config.routes.ts`、`providers.routes.ts`、`models.routes.ts`、`oauth.routes.ts`、`mcp.routes.ts`、`shortcut.routes.ts`、`system.routes.ts`、`upgrade.routes.ts`
  - Events：`settings.events.ts`、`config.events.ts`、`providers.events.ts`、`models.events.ts`、`oauth.events.ts`、`mcp.events.ts`

---

## 3. 目标模块结构与减重设计

> **降本增效关键**：原 Vue 设置页总计 4.3 万行，存在大量重复表单样板。在 NSH TSX 中应先建立 **声明式设置表单原语（`SettingsPageShell` + `SettingsSectionCard` + `SettingsFieldRow` + `SettingsLeaveGuard`）**，通过配置数组驱动同类表单，目标将净代码量压缩 35–45%。

```text
apps/desktop-nsh/src/features/settings/
├── SettingsWindow.tsx           # 挂载到 <Window id="settings">，左侧分区导航 + 右侧懒加载页面 + 未保存拦截
├── components/
│   ├── SettingsPageShell.tsx    # 统一页头、面包屑、操作栏与滚动容器
│   ├── SettingsSectionCard.tsx  # 分组卡片容器
│   ├── SettingsFieldRow.tsx     # 标签 + 说明 + 右侧控件（Switch / Select / Input / Button）
│   └── SettingsLeaveGuard.tsx   # 未保存改动切页/关窗确认
├── pages/
│   ├── GeneralSettingsPage.tsx  # 通用（默认模型/Shell/代理/隐私/日志/上传）+ 外观（主题/语言/字体，不含悬浮球）
│   ├── ShortcutsPage.tsx        # 快捷键绑定与重置
│   ├── PromptsPage.tsx          # 系统提示词与自定义 Prompt 管理
│   ├── ProvidersPage.tsx        # 左侧服务商列表（拖拽排序或上下移动）+ 右侧详情/模型管理/测速/OAuth
│   ├── McpSettingsPage.tsx      # MCP 总开关、服务卡片、增改表单、工具/资源/提示词抽屉、脱敏诊断
│   └── AboutPage.tsx            # 版本号、更新日志、检查更新（后续 M10 接入 nsh/updater）
└── providers/                   # 按服务商类型拆分的轻量子表单（OpenAI/Anthropic/Ollama/Azure/Bedrock/Vertex/VoiceAI/OAuth）
```

### 关键安全与行为约束
1. **凭据脱敏红线**（对齐 `docs/requirements/providers-and-auth.md` 与 `docs/requirements/mcp.md`）：
   - UI 层只持有后端返回的脱敏掩码或“已配置”状态；修改 API Key 走 `masked` 输入框单向提交；OAuth 流程统一通过系统外部浏览器 + 本机回调完成，不缓存刷新令牌在 TSX 状态中。
   - MCP 诊断面板只显示脱敏的协议时代、协商结果、扩展与认证状态，绝不展示原始命令、环境变量或令牌。
2. **跨窗即时生效**：
   - 因为 `<Window id="settings">` 与 `<Window id="main">` 共享同一个 NSH 引擎，修改语言、主题、默认模型、启用服务商或 MCP 开关后，主窗口无需等待额外 IPC 转发即同步刷新。
3. **未迁移的长尾设置占位**：
   - 在 `SettingsWindow` 左侧导航中为 `M08` 模块（记忆、知识库、技能/插件、ACP、远控、定时任务、同步、OCR、工具链、数据与安全）预留清晰路由插槽。

---

## 4. 实施步骤清单

- [ ] **Step 1**：实现 `SettingsWindow.tsx` 导航框架、`SettingsPageShell`、`SettingsSectionCard`、`SettingsFieldRow` 与 `SettingsLeaveGuard`。
- [ ] **Step 2**：实现 `GeneralSettingsPage.tsx`（完整承接通用 + 显示 + 字体 + 代理 + 隐私 + 日志 + Shell，明确剔除悬浮球开关）、`ShortcutsPage.tsx`、`PromptsPage.tsx`、`AboutPage.tsx`。
- [ ] **Step 3**：实现 `ProvidersPage.tsx` 及全部服务商子表单（标准 API、自定义头、限速配置、模型列表启用与能力编辑、Ollama 拉取/运行态、Azure/Bedrock/Vertex/VoiceAI、导入配置与深链导入预览弹窗）。
- [ ] **Step 4**：实现 ChatGPT、GitHub Copilot、xAI Grok 官方登录卡片与状态刷新（复用外部浏览器回调流，不携带退役的旧 Codex 路径）。
- [ ] **Step 5**：实现 `McpSettingsPage.tsx`（服务增删改、工具/资源/Prompt 面板、ModelScope 同步、企业身份配置、认证触发与脱敏诊断展示）。
- [ ] **Step 6**：编写 `nsh test` 无头测试覆盖设置窗打开/导航切换、服务商添加与模型启用、未保存离开确认、MCP 开关与语言/主题即时联动。

---

## 5. 验收与自检命令

- [ ] `nsh check apps/desktop-nsh && nsh test apps/desktop-nsh` 通过。
- [ ] 实机验证：从空配置启动 NSH Alpha，在设置窗完成至少 2 家服务商（含 1 个 API Key + 1 个 OAuth 或 Ollama）与 1 个本地 MCP 服务配置，主窗立即可选模型并调用 MCP 工具；修改代理、语言、主题、字体立即生效。
- [ ] 确认界面与日志中无明文 API Key / OAuth Token 暴露。
- [ ] 仓库检查通过：`pnpm run format:check && pnpm run i18n && pnpm run lint && pnpm run typecheck`。

---

## 6. 收尾清理清单（PR 合入前必做）

- [ ] 在同一 PR 中执行 `git rm .sdd/nsh-migration/modules/M07-nsh-ui-settings-core.md`。
- [ ] 更新 [PROGRESS.md](../PROGRESS.md) 中 `M07` 状态为 `✅ Done（文档已清理）`。
- [ ] 勾选 [plan.md](../plan.md) 中 `2.5` 的高频基础设置部分与 `2.6`（待 Gate 2 性能验收完成后一并勾选）。
