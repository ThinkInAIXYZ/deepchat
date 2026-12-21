# M05：桌面多窗口外壳与核心对话主路径 UI（无悬浮球/悬浮窗）

> **所属阶段**：Phase 2 ｜ **前置依赖**：`M04`（可与 `M06`、`M07` 并行开发） ｜ **解锁下游**：`Gate 2`、`M08`、`M09`
> **文档清理规范**：本模块开发验收并合入后，**必须在同一 PR 中执行 `git rm .sdd/nsh-migration/modules/M05-nsh-ui-shell-chat.md`** 并更新 [PROGRESS.md](../PROGRESS.md) 为 `✅ Done（文档已清理）`。

---

## 1. 模块目标

交付 NSH 桌面主壳与最核心的用户路径：**多窗口应用壳（主窗口 + 设置窗容器 + 按需解锁弹窗，显式不实现悬浮球与悬浮窗）、托盘与全局快捷键、首次引导、左侧会话与 Agent 侧边栏、主对话区（流式消息列表 + 思考/工具/审批/附件/媒体块 + `RichEditor` 聊天输入器）**，达到内部日常高频可用的 Alpha 质量。

---

## 2. 参考现有代码（功能对标清单）

- **应用外壳与导航**：
  - `src/renderer/src/App.vue`、`src/renderer/src/components/AppBar.vue`
  - `src/renderer/src/components/WindowSideBar.vue`（46 KB）、`WindowSideBarSessionItem.vue`
  - `src/renderer/src/pages/WelcomePage.vue`、`NewThreadPage.vue`、`src/renderer/src/components/onboarding/*`
- **主对话与消息渲染**：
  - `src/renderer/src/features/chat-page/*`、`src/renderer/src/features/chat-session/*`
  - `src/renderer/src/components/chat/MessageList.vue`、`ChatTopBar.vue`、`ChatStatusBar.vue`、`ChatSearchBar.vue`、`ScrollToLatestPill.vue`、`PendingInputLane.vue`、`ChatInteractionDock.vue`、`DimQuestionBatch.vue`、`MessageListCompaction.vue`
  - `src/renderer/src/components/message/*`（27 个文件：`MessageItemUser`、`MessageItemAssistant`、`MessageBlockContent`、`MessageBlockThink`、`MessageBlockToolCall`、`MessageBlockActivityGroup`、`MessageBlockAction`、`MessageBlockQuestionRequest`、`MessageBlockSearch`、`MessageBlockImage`/`Audio`/`Video`、`MessageBlockError`、`MessageBlockGuardStop`、`MessageToolbar`、`SelectedTextContextMenu`）
- **对话输入框**：
  - `src/renderer/src/components/chat/ChatInputBox.vue`、`ChatInputToolbar.vue`、`AttachmentShelf.vue`、`nodes/*`（fileReference/skillChip/sessionReference/commandForm）、`mentions/*`
  - `src/renderer/src/components/chat-input/*`（McpIndicator、SessionSkillsIndicator、useInputHistory、useDragAndDrop）
  - `src/renderer/src/components/ModelChooser.vue`、`ModelSelect.vue`、`ChatConfig.vue`
- **涉及核心路由与事件**：
  - Routes：`sessions.routes.ts`、`chat.routes.ts`、`runs.routes.ts`、`approvals.routes.ts`、`models.routes.ts`、`providers.routes.ts`、`onboarding.routes.ts`、`window.routes.ts`、`database-security.routes.ts`、`file.routes.ts`、`media.routes.ts`、`audio.routes.ts`、`startup.routes.ts`
  - Events：`sessions.events.ts`、`chat.events.ts`、`runs.events.ts`、`approvals.events.ts`、`app-runtime.events.ts`、`startup.events.ts`

---

## 3. 目标模块结构与关键技术方案

```text
apps/desktop-nsh/src/
├── shell/
│   ├── AppShell.tsx              # <Window id="main"> + <Window id="settings"> + <Window id="unlock">
│   ├── TitleBar.tsx              # 自定义隐藏标题栏（windowDrag + titleBar() 安全区适配 macOS 红绿灯/Win 按钮）
│   ├── DesktopIntegration.ts     # Tray / Application Menu / GlobalShortcut / UrlScheme / openFiles / quitRequest
│   └── DatabaseUnlockDialog.tsx  # 仅在 Core 状态为 unlock_required 或加密迁移确认时弹出
├── stores/
│   ├── sessionStore.ts           # signal/computed 会话列表、当前选中会话、分页与搜索状态
│   ├── chatStreamStore.ts        # 流式块快照、pending queue、运行状态与审批队列
│   ├── modelCatalogStore.ts      # 可用服务商与模型列表、当前选择
│   └── uiLayoutStore.ts          # 侧边栏折叠、右侧工作区开关、设置窗打开与导航路由
└── features/
    ├── onboarding/               # WelcomePage + 首次配置引导
    ├── sidebar/                  # Sidebar + 虚拟化 SessionList（置顶/分组/搜索/右键菜单/重命名/删除）
    ├── chat/
    │   ├── ChatView.tsx          # ChatTopBar + MessageList + PendingInputLane + ChatComposer + ChatStatusBar
    │   ├── MessageList.tsx       # 基于 nsh <List>：单一滚动所有者、不抢夺用户回滚、增量向上加载历史
    │   ├── blocks/               # TextViewBlock / ThinkBlock / ToolCallBlock / ActivityGroup / ApprovalBlock /
    │   │                         # QuestionBatchBlock / MediaBlocks (Image/Video/Audio) / ErrorBlock / GuardStopBlock
    │   └── MessageSearchBar.tsx  # 利用 TextView searchMatches + revealRange 实现原生消息内搜索高亮
    └── composer/
        ├── ChatComposer.tsx      # 基于 nsh/base RichEditor（maxHeight 自适应增长 + IME 组合防误发）
        ├── extensions.ts         # Mention / FileRef / SkillChip / SessionRef / CommandForm 原子节点扩展
        ├── SuggestionPopover.tsx # 响应 @ / 触发的虚拟化候选列表 + 键盘上下/回车拦截
        ├── AttachmentShelf.tsx   # 图片粘贴、文件拖放、系统文件选择器与附件准备弹窗
        └── ComposerToolbar.tsx   # 模型选择器、思考强度、技能/MCP 指示器、ChatConfig 弹层
```

### 关键交互与架构约束（必须守住）
1. **严格单一滚动所有者**（对齐 `docs/requirements/chat-and-session-ui.md`）：
   - `MessageList` 是聊天区唯一滚动所有者；`TextView` 自身不嵌套独立纵向滚动。
   - 用户向上回滚查看历史时，`autoFollow` 置为 `false` 并显示 `ScrollToLatestPill`，后台流式输出绝不强行把视图拉回底部；仅在用户主动发送新消息或点击回到底部按钮时恢复跟随。
2. **流式 Markdown 与 Mermaid 占位**：
   - 使用 `<TextView markdown={...} options={{ streaming: isStreaming, math: true, alerts: true }} selectable />`。
   - 对 `mermaid` 代码块在 `M05` 先通过 `extensions: [{ name: "mermaid", language: "mermaid" }]` 预留 `renderCustom` 扩展点（Alpha 期展示高亮源码 + 占位卡片，由 `M09` 无缝替换为离屏矢量图 + 交互预览）。
3. **无悬浮球 / 悬浮窗**：
   - `DesktopIntegration.ts` 配置 `Tray.set({ icon, onClick: () => Window.get("main")?.focus(), menu: [...] })` 与 `GlobalShortcut.register(userShortcut, toggleMainWindow)`。
   - 完整实现 `Application.on("reopen")`、`Application.on("secondInstance")`、`Application.on("openFiles")`、`UrlScheme.on("open")`（处理 `deepchat://` 深链）、`Application.on("quitRequest")`（确保 Core 优雅关停）。
4. **预留工作区右侧插槽**：`ChatView` 外层使用 `ResizablePanelGroup`，右侧面板插槽留给 `M06` 挂载，设置窗口内容插槽留给 `M07`/`M08` 挂载。

---

## 4. 实施步骤清单

- [ ] **Step 1**：实现 `AppShell.tsx`、`TitleBar.tsx`、`DesktopIntegration.ts`、`DatabaseUnlockDialog.tsx`（含多窗口状态共享与退出优雅关闭流程）。
- [ ] **Step 2**：实现 `sessionStore.ts`、`chatStreamStore.ts`、`modelCatalogStore.ts`、`uiLayoutStore.ts`，对接 `M04` 客户端并订阅核心事件流。
- [ ] **Step 3**：实现 `onboarding/`（首次启动无模型引导、新建对话空态页 `NewThreadView`）与 `sidebar/`（会话分组、虚拟化列表、搜索过滤、右键菜单、重命名/置顶/删除确认）。
- [ ] **Step 4**：实现 `chat/MessageList.tsx` 及全部消息块组件（`TextViewBlock`、`ThinkBlock`、`ToolCallBlock`、`ActivityGroup`、`ApprovalBlock`、`QuestionBatchBlock`、`MediaBlocks`、`ErrorBlock`、`MessageToolbar`、右键引用/复制、消息内查找 `MessageSearchBar`）。
- [ ] **Step 5**：实现 `composer/`（`RichEditor` 输入器、IME 组合态保护、`@`/`/` 候选浮层、自定义原子节点芯片、图片粘贴与文件拖放、输入历史、附件栏、模型选择器与 `ChatConfig` 参数调节）。
- [ ] **Step 6**：编写针对核心对话主路径的 `nsh test` 无头 UI 测试（新建会话、输入发送、流式渲染更新、工具审批确认、会话切换不丢草稿）。

---

## 5. 验收与自检命令

- [ ] `nsh check apps/desktop-nsh && nsh test apps/desktop-nsh` 全部通过。
- [ ] 三端桌面实测完整对话闭环：引导 → 选模型 → 发送带附件/提及消息 → 观察流式 Markdown/表格/公式/代码块/思考块/工具审批 → 停止/重试/分支编辑 → 重启恢复历史。
- [ ] 实测长会话回滚不抢焦点、中文输入法回车不误发、自定义标题栏拖拽与红绿灯/窗口按钮无遮挡、托盘与全局快捷键正常唤起主窗。
- [ ] 配合 `M06`、`M07` 执行 Gate 2 性能对标并把数据回填 [PROGRESS.md](../PROGRESS.md)（冷启动下降 ≥50%，多窗总内存下降 ≥40%，静止态 UI CPU ≈ 0）。

---

## 6. 收尾清理清单（PR 合入前必做）

- [ ] 清理开发期调试面板或临时日志。
- [ ] 在同一 PR 中执行 `git rm .sdd/nsh-migration/modules/M05-nsh-ui-shell-chat.md`。
- [ ] 更新 [PROGRESS.md](../PROGRESS.md) 中 `M05` 状态为 `✅ Done（文档已清理）`。
- [ ] 勾选 [plan.md](../plan.md) 中 `2.4`。
