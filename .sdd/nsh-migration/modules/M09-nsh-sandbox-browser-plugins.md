# M09：MCP Apps 双层沙箱、Mermaid 离屏管线、外部浏览器自动化、官方插件与 CLI 闭环

> **所属阶段**：Phase 3 ｜ **前置依赖**：`M05`、`M06`、`M07`（可与 `M08` 并行开发） ｜ **解锁下游**：`M10`
> **文档清理规范**：本模块开发验收并合入后，**必须在同一 PR 中执行 `git rm .sdd/nsh-migration/modules/M09-nsh-sandbox-browser-plugins.md`** 并更新 [PROGRESS.md](../PROGRESS.md) 为 `✅ Done（文档已清理）`。

---

## 1. 模块目标

打通所有涉及**安全沙箱隔离、跨进程原生助手与外部浏览器/CLI 联动**的高难度桌面闭环：
1. **MCP Apps 双层沙箱与交互宿主**（替代 `deepchat-mcp-app://` 与 iframe）
2. **Mermaid / HTML / 信息图渲染管线**（聊天列表静态矢量 + 弹窗交互，规避 Windows WebView2 置顶遮挡）
3. **`YoBrowser` 外部 Chromium CDP 解耦方案**（主应用不捆绑 Chromium）
4. **官方电脑操作插件（macOS Freefall + 权限引导窗 / Win·Linux CUA）与预览画中画**
5. **`deepchat` 命令行控制面与 NSH/Headless Core 闭环联调**

---

## 2. 参考现有代码

- **MCP Apps & HTML 渲染**：
  - `src/main/mcp/apps/`（`appHost.ts`、`sandboxRegistry.ts`、`sandboxProtocol.ts`、`hostViews.ts`）
  - `src/main/htmlRender/document.ts`、`src/renderer/src/components/mcp/*`（8 个文件：`McpAppView`、`HtmlRenderView`、`HostViewFrame`、`McpAppConsentDialog`、`McpElicitationDialog`、`McpSamplingDialog`）
- **Mermaid & 信息图**：
  - `src/renderer/src/components/markdown/MarkdownRenderer.vue`、`InfographicBlock.vue`
- **YoBrowser**：
  - `src/main/desktop/browser/`（`YoBrowserPresenter.ts`、`CDPManager.ts`、`YoBrowserToolHandler.ts`、`BrowserProfileImportService.ts`）
  - `src/renderer/src/components/sidepanel/BrowserPanel.vue`、`src/renderer/src/components/browser/AgentBrowserPiP.vue`
- **电脑操作与权限引导**：
  - `src/main/desktop/computerUse/ComputerUsePreviewPresenter.ts`、`src/main/desktop/preview/AgentPreviewCoordinator.ts`
  - `src/main/desktop/freefallPermissionGuideWindow.ts`、`src/renderer/permission-guide/PermissionGuideApp.vue`
  - `src/renderer/src/components/computerUse/AgentComputerUsePiP.vue`
- **CLI 控制面**：
  - `src/main/cli/*`（24 个文件）、`src/cli/*`（10 个文件）、`docs/requirements/local-control-plane.md`

---

## 3. 五大子模块详细实施设计

### 3.1 MCP Apps 独立源双层沙箱宿主
- **后端协作（Headless Core + `M04` `SandboxServer`）**：
  - Headless Core 调用 `McpAppHostPort` 准备视图时，不再生成 `deepchat-mcp-app://` URL，而是经由 `host_req` 向 Rust `SandboxServer` 注册该沙箱实例，拿到独立源 URL（`http://127.0.0.1:<port>/s/<random-token>/index.html`）与严格 CSP 响应头。
  - 若需要满足双层 iframe 隔离模型（外层沙箱桥 + 内层 `sandbox="allow-scripts"` iframe，参考现有 `sandboxProtocol.ts`），外层壳 HTML 由 `SandboxServer` 按实例返回，与主应用来源完全隔离且无任何原生桥直接注入。
- **NSH UI 组件（`apps/desktop-nsh/src/features/mcp/`）**：
  - `McpAppView.tsx`：用 `<WebView src={sandboxUrl} allowOrigin={sandboxOrigin} onMessage={...} />` 挂载；收到 `window.nsh.postMessage` 后转发至 Headless Core 校验服务身份、配置代次、绑定摘要与工具策略，严禁前端信任页面自报身份。
  - 完整移植 `McpAppConsentDialog`（链接/消息/权限/上下文更新主机确认与拒绝后挂起轮询）、`McpElicitationDialog`、`McpSamplingDialog`。

### 3.2 Mermaid 与可执行 HTML 预览管线
- **聊天消息流内（禁止堆叠 WebView！）**：
  - 在 `ext/deepchat-native` 或后台工作池中维护**最多 1 个**复用离屏渲染器（或隐藏 `<WebView>` 队列渲染器），将 Mermaid 代码按内容 SHA-256 哈希缓存为本地 `.svg` 文件并写入临时缓存目录。
  - 替换 `M05` 中 `TextView` 的 `mermaid` 占位组件：渲染中展示骨架 → 完成后通过 NSH 原生 `<Image src={cachedSvgPath} />` 显示（轻量、零 WebView2 置顶遮挡、支持 120 FPS 滚动！）。
- **用户主动交互预览**：
  - 点击流程图卡片“放大/交互”或打开 HTML Artifact 时，在侧栏 `PreviewPane` 或独立 `<Window id="artifact-preview" kind="normal">` 中以独立源 `<WebView>` 展示。

### 3.3 `YoBrowser` 外部 Chromium 调试解耦
- **架构落地**：
  - 实现 `ExternalCdpBrowserAdapter` 实现 `M01` 抽出的 `BrowserAutomationPort`：
    1. 自动探测本机已安装的 Chrome / Edge / Chromium（或用户指定的浏览器路径），以独立临时/专属 `--user-data-dir` 与 `--remote-debugging-port=0` 启动受控实例并接入 CDP（复用原有 `CDPManager` 逻辑，彻底去掉 `electron.Debugger` 绑定！）。
    2. `YoBrowserToolHandler` 暴露给 Agent 的导航、点击、输入、截图、DOM 提取工具全部走标准 WebSocket CDP 协议。
    3. 侧栏 `BrowserPanel.tsx`：若用户仅做轻量网页查阅，使用 NSH 原生 `<WebView>`；若 Agent 正在驱动外部 Chromium，展示实时节流截图帧预览与“接管/暂停”控制条（不再需要 Electron `WebContentsView` 或 `BaseWindow`）。
  - `BrowserProfileImportService`：在设置项中显式标注依赖外部浏览器或调整为仅对独立外部配置目录生效，不阻断核心应用启动。

### 3.4 官方电脑操作插件（Freefall / CUA）与预览画中画
- **macOS Freefall**：
  - `FreefallPermissionGuideDialog.tsx`：用 NSH `<Window id="permission-guide" kind="dialog">` 重写 `PermissionGuideApp.vue`，引导屏幕录制、辅助功能与输入监控授权，并保留测试反馈卡片。
  - `DeepChat Freefall.app` 嵌套助手本身是独立原生 macOS 应用，打包组装由 `M10` 负责；运行时由 Headless Core 既有的唯一插件监督者管理，行为完全不变。
- **预览画中画（`AgentPreviewCoordinator`）**：
  - 将 `AgentComputerUsePiP` / `AgentBrowserPiP` 移植为 NSH `<Window id="agent-pip" kind="panel" level="floating" activate={false}>`（当原生 overlay 不可用或受限时，自动降级至侧栏内嵌预览卡片，对齐 `docs/requirements/plugins-and-skills.md`）。

### 3.5 `deepchat` CLI 本地控制面闭环
- 确认 `src/main/cli/server.ts` 与 `launcherService.ts` 在 Headless Core 守护进程内完整启动并监听本机控制面。
- 当终端执行 `deepchat ...` 需要用户确认审批时，Headless Core 推送 `approvals.events` 至 NSH 主窗口弹出 `CliApprovalDialog`（显示影响范围、参数摘要、有效期与一次性关联），主应用退出时同步拒绝新 CLI 请求并在宽限期内取消活动任务。

---

## 4. 实施步骤清单

- [ ] **Step 1**：改造 `src/main/mcp/apps/` 在 Headless 模式下经由 `PreviewOriginPort` 对接 Rust `SandboxServer`，实现 NSH `McpAppView` 及 Consent / Elicitation / Sampling 三个弹窗。
- [ ] **Step 2**：实现 Mermaid 内容哈希缓存 + 单例离屏 SVG 渲染管线，替换 `M05` `TextView` 中的 `mermaid` 占位卡片，并补齐 HTML Artifact 独立预览窗。
- [ ] **Step 3**：实现 `ExternalCdpBrowserAdapter` 替换 `YoBrowser` 对 `WebContentsView`/`electron.Debugger` 的强耦合，并实现 NSH `BrowserPanel` 与实时截图预览。
- [ ] **Step 4**：移植 macOS Freefall 权限引导窗与 `AgentComputerUsePiP` / 侧栏降级预览，验证与既有插件监督者的完整性校验联动。
- [ ] **Step 5**：联调 `deepchat` CLI（查询状态、触发受控操作、触发 NSH 审批弹窗、超时/退出失败闭合）。

---

## 5. 验收与自检命令

- [ ] 实机跑通恶意 MCP App 沙箱回归：确认无法读取应用本地文件、无法绕过确认发起跨服务工具调用、拒绝后轮询通道挂起且不形成持久授权。
- [ ] 在含 10+ 个 Mermaid 图表的长对话中验证 60/120 FPS 滚动流畅，Windows 端确认无 WebView2 遮挡主菜单或弹窗。
- [ ] 验证 Agent 通过外部 Chrome/Chromium CDP 完成网页导航、表单输入与截图（主应用包内零 Chromium 依赖）。
- [ ] macOS 验证 Freefall 权限引导与受控输入/画中画；Windows/Linux 验证 CUA 启用与审批门禁。
- [ ] 终端执行 `deepchat` CLI 命令完成完整审批、取消与应用退出失败闭合验收。
- [ ] 仓库检查通过：`pnpm run format:check && pnpm run lint && pnpm run typecheck && nsh check apps/desktop-nsh`。

---

## 6. 收尾清理清单（PR 合入前必做）

- [ ] 清理临时沙箱测试页与原型脚本。
- [ ] 在同一 PR 中执行 `git rm .sdd/nsh-migration/modules/M09-nsh-sandbox-browser-plugins.md`。
- [ ] 更新 [PROGRESS.md](../PROGRESS.md) 中 `M09` 状态为 `✅ Done（文档已清理）`。
- [ ] 勾选 [plan.md](../plan.md) 中 `3.2`、`3.3`。
