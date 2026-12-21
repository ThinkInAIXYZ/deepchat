# M06：工作区面板、代码/差异审查与原生终端 UI

> **所属阶段**：Phase 2 ｜ **前置依赖**：`M04`（可与 `M05`、`M07` 并行开发） ｜ **解锁下游**：`Gate 2`、`M09`
> **文档清理规范**：本模块开发验收并合入后，**必须在同一 PR 中执行 `git rm .sdd/nsh-migration/modules/M06-nsh-ui-workspace-terminal.md`** 并更新 [PROGRESS.md](../PROGRESS.md) 为 `✅ Done（文档已清理）`。

---

## 1. 模块目标

用 NSH 原生开发者组件（`ResizablePanelGroup`、`Tree`、`Editor`、`DiffView`、`Terminal`、`Tabs`）重写 DeepChat 右侧工作区与终端面板，替代原有 `WorkspacePanel`、`@pierre/diffs`、`stream-diffs`、`@xterm/xterm` 与 `ghostty-web`，实现原生级流畅度的文件浏览、代码查看、Git Diff 审阅、交互式终端及实时子代理委派监控面板。

---

## 2. 参考现有代码

- 右侧面板与工作区组件：
  - `src/renderer/src/components/sidepanel/ChatSidePanel.vue`
  - `src/renderer/src/components/sidepanel/WorkspacePanel.vue`、`WorkspaceViewer.vue`
  - `src/renderer/src/components/sidepanel/viewer/`（`WorkspaceCodePane.vue`、`WorkspaceDiffView.vue`、`WorkspaceInfoPane.vue`、`WorkspacePreviewPane.vue`、`WorkspaceSvgPreview.vue`）
  - `src/renderer/src/components/sidepanel/TerminalPanel.vue`、`terminalShortcut.ts`
  - `src/renderer/src/components/sidepanel/LiveDelegationPanel.vue`
  - `src/renderer/src/components/workspace/WorkspaceFileNode.vue`
- 路由与事件契约：
  - Routes：`workspace.routes.ts`、`project.routes.ts`、`terminal.routes.ts`、`artifacts.routes.ts`、`orchestration.routes.ts`
  - Events：`workspace.events.ts`、`project.events.ts`、`terminal.events.ts`、`orchestration.events.ts`

---

## 3. 目标模块结构与组件映射

```text
apps/desktop-nsh/src/features/sidepanel/
├── ChatSidePanel.tsx            # 右侧多模式容器（工作区 / 预览 / 终端 / 子代理委派 / 浏览器占位），挂载进 M05 的 ResizablePanelGroup
├── workspace/
│   ├── WorkspacePanel.tsx       # 顶部工作区目录切换 + 搜索 + 刷新 + "在外部应用中打开"菜单 + 虚拟化文件树
│   ├── WorkspaceFileTree.tsx    # 基于 nsh/base <Tree>（虚拟化、键盘导航、Git 状态徽章、右键打开/复制路径/引用到对话）
│   ├── WorkspaceViewer.tsx      # 多标签页查看器（<Tabs>）
│   ├── CodePane.tsx             # 基于 nsh/base <Editor>（只读/可编辑、行号、语法高亮、折叠、Cmd+F 查找）
│   ├── DiffPane.tsx             # 基于 nsh/base <DiffView>（并排/统一视图切换、词级高亮、未变行折叠、忽略空白）
│   ├── PreviewPane.tsx          # Markdown(TextView) / 图片(Image) / SVG(Image) / 可执行 HTML(独立源 WebView) / 二进制元信息(InfoPane)
│   └── useWorkspaceSync.ts      # 订阅 workspace.events 文件变更增量刷新，不丢失已展开节点与滚动位置
├── terminal/
│   ├── TerminalPanel.tsx        # 多终端标签管理 + 基于 nsh/base <Terminal>（onData / onResize / ref.write）
│   └── useTerminalSession.ts    # 对接 terminal.routes 与合并后的 terminal.data 事件，会话切换/关闭时清理订阅
└── delegation/
    └── LiveDelegationPanel.tsx  # 实时展示多代理委派成员状态、运行进度与跳转查看
```

### 关键工程约束
1. **终端绑定与生命周期**：
   - `Terminal` 组件严格将 `onData` 与 `onResize({ cols, rows })` 回传给 `terminal.routes`；输出只投递给发起终端实例，不得跨窗口或跨会话串流。
   - 关闭终端标签或切换会话销毁面板时必须注销事件监听并按业务策略保留或回收后端 PTY。
   - 注意中文/日文输入法在 `Terminal` 中的光标组字行为（NSH `Terminal` 已原生支持光标处组字与 `onData` 确认发送，需三端实测验证）。
2. **大文件与非 ASCII 文件名**：
   - 保持对含空格、中文及特殊字符文件名的 Git status 与 Diff 展示兼容（参见近期修复提交 `2179a3955`）。
   - 超大文件（如 >2 MB 或二进制文件）不在 `Editor` 中盲目全量载入，降级显示 `InfoPane` 与外部应用打开入口。
3. **HTML/工作区可执行预览安全边界**：
   - 工作区内的 `.html` 文件预览绝不直接用 `file://` 或同源内联加载，必须经由 `M04` 的 `SandboxServer` 独立源 HTTP 地址 + `<WebView allowOrigin={...} />` 加载。
   - SVG 静态预览优先用 NSH `<Image>` 原生渲染（安全无脚本执行）。

---

## 4. 实施步骤清单

- [ ] **Step 1**：实现 `ChatSidePanel.tsx` 容器及与 `M05` 主界面的 `ResizablePanelGroup` 联动（记住面板宽度与展开/收起状态）。
- [ ] **Step 2**：实现 `WorkspacePanel.tsx` 与 `WorkspaceFileTree.tsx`（目录选择、文件树虚拟化展开、文件搜索、文件监听增量刷新、外部应用打开菜单、点击"引用到输入框"联动 `M05`）。
- [ ] **Step 3**：实现 `WorkspaceViewer.tsx`、`CodePane.tsx`（`Editor`）、`DiffPane.tsx`（`DiffView`）与 `PreviewPane.tsx`（Markdown/Image/SVG/沙箱 HTML/InfoPane）。
- [ ] **Step 4**：实现 `TerminalPanel.tsx` 与 `useTerminalSession.ts`（新建/关闭终端、命令输入、窗口缩放 `cols/rows` 同步、快捷键切换显隐、滚回缓冲与清屏）。
- [ ] **Step 5**：实现 `LiveDelegationPanel.tsx` 并接入 `orchestration` 路由与事件。
- [ ] **Step 6**：编写 `nsh test` 无头测试验证文件树展开、Code/Diff 切换与终端输入输出事件闭环。

---

## 5. 验收与自检命令

- [ ] `nsh check apps/desktop-nsh && nsh test apps/desktop-nsh` 通过。
- [ ] 三端实测：打开包含数千文件的代码仓库，文件树滚动无卡顿；查看 1,000+ 行代码与 Git Diff 流畅切换并排/统一视图；终端运行交互式 CLI（如 `vim`/`git log`/彩色输出）与中文输入正常；工作区 HTML 预览走独立源沙箱无越权。
- [ ] 仓库检查通过：`pnpm run format:check && pnpm run lint && pnpm run typecheck`。

---

## 6. 收尾清理清单（PR 合入前必做）

- [ ] 在同一 PR 中执行 `git rm .sdd/nsh-migration/modules/M06-nsh-ui-workspace-terminal.md`。
- [ ] 更新 [PROGRESS.md](../PROGRESS.md) 中 `M06` 状态为 `✅ Done（文档已清理）`。
- [ ] 勾选 [plan.md](../plan.md) 中 `2.5` 的工作区与终端部分。
