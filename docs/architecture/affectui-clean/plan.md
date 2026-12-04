# DeepChat · affectUI Clean 迁移实施计划

**交付状态**　第 1–6 步已进入真实 Vue/Electron 产品。第 7 步已完成本阶段的样式与交互验收。可逐页查看[桌面及附属窗口](./verification/pages/desktop/README.md)、[设置图库](./verification/pages/settings/README.md)与[迁移前后对照](./verification/visual-review.md)。[同机性能记录](./verification/performance.md)列出了外观设置的剩余耗时差异。开发时用[设计规范](./spec.md)查令牌、状态和行为契约，用 [UI 映射表](./ui-map.md)从现有控件或页面找到目标外观、产品代码和原型场景。本文件记录实施进度。

## 0. 设计基准与启动方式

- [x] 选定 affectUI Clean，锁定公开 MIT 源码 `8578488f55a905fd9707ae38783ec2dfef5e2f3b`。使用 Button、Text Field、Card、Segmented Control、Tool Call Card、Decision Inbox 六个 Clean 实现作为参考。其余业务布局依据 DeepChat 的现状设计。来源、署名、许可正文和 Pro 素材排除范围见[许可说明](./mock/NOTICE.md)。
- [x] 建立可操作的[评审原型](./mock/affectui.html)，包含 46 个基础组件族、17 个共享封装、聊天、工作区、设置、插件及附属窗口。Markdown 使用项目锁文件中的真实 `markstream-vue`。原型的内存数据、浏览器导航、示例控制器、图标助手和静态包只供评审使用。

安装锁文件中的依赖后，在仓库根目录运行以下命令生成离线包。生成的 `mock/dist/` 包含脚本、样式和运行时许可，离线时直接打开 [affectui.html](./mock/affectui.html)。也可运行第二条命令，打开[本机评审首页](http://127.0.0.1:4177/)。

```sh
pnpm exec vite build --config docs/architecture/affectui-clean/mock/vite.config.mjs
pnpm exec vite preview --config docs/architecture/affectui-clean/mock/vite.config.mjs --outDir . --host 127.0.0.1 --port 4177 --strictPort
```

调整原型时，运行以下命令在 `http://127.0.0.1:4176/` 直接预览源码。

```sh
pnpm exec vite --config docs/architecture/affectui-clean/mock/vite.config.mjs
```

**本轮设计基准验证。** Chrome 已从 4177 根地址、4176 开发地址及本地 `index.html` 打开 Clean，验证亮暗切换、发送/停止、真实 Markstream 表格，并逐个打开 UI 映射表中 63 条控件深链，核实每条都把键盘焦点移到与源码目录同名的控件。另在 4177 遍历了 42 个工作区、设置、插件、附属窗口、欢迎与新会话场景。390px 宽的离线首页与控件目录无整页横向溢出，两个已移除的演示地址在两个端口均返回 404。已运行仓库格式检查，按项目锁文件重建离线包，并通过 i18n、lint、Node/Web 类型检查和 6 个 renderer 测试文件的 55 个用例。此处数字是设计阶段的原型基准。产品验证单独使用隔离 profile、锁文件依赖和真实 Electron 窗口。

## 1–6. 产品实现与验收入口

| 步骤 | 实际交付 | 已复核的用户操作 |
| --- | --- | --- |
| 1. 基础控件 | 主题根、shadcn 与 Dc 按钮、字段、开关、选择、状态和分段控件共用语义色。字段与卡片使用独立描边，键盘焦点为 2px 实线。 | Tab、复选的混合状态、选项方向键、表单与弹窗键盘操作。[控件映射](./ui-map.md) |
| 2. 设置、弹层与通知 | 设置页共享卡面、Reka 菜单和对话框、可滚动抽屉、通知及实际模型菜单。 | 跨窗切换外观、取消供应商编辑返回原按钮、查看高级选项以及窄窗操作。[桌面操作与实拍](./verification/visual-review.md) |
| 3. 主窗与编辑器 | 主窗、会话导航、现有与新会话、Tiptap、发送队列和工具栏。 | 真实本地流式回复期间输入草稿，离开再返回；中文组合输入、`/`、`@` 和收起侧栏。[桌面对照](./verification/visual-review.md) |
| 4. 消息与审批 | `markstream-vue` 2.0.32 生产渲染器继续负责流式分块、虚拟化、代码、链接及表格。审批保留原有提交、拒绝和失败恢复。 | [拖选文本与渲染 Markdown 表格](./verification/visual-review.md)。[审批、拒绝及失败重试](./verification/interaction.md#工具审批)。 |
| 5. 工作区与检查器 | 文件树选区、预览、浏览器、终端、Trace、Tape 和独立画中画宿主。 | [在工作区预览 Markdown 文件并拖选标题](./verification/visual-review.md)。[在 660×500 窗口切换两种终端后端，检查末行与工具栏](./verification/interaction.md#终端末行与重建)。 |
| 6. 设置、插件与附属窗口 | 设置路由复用共享外壳；插件、欢迎流程、独立插件设置、浮球、启动解锁与浏览器活动层按实际宿主接入。 | [插件大字号、保存与错误恢复](./verification/plugin-settings.md)；[启动、恢复、浮球与活动层](./verification/hosts.md)。 |

以下是各切片的维护与复验范围。

### 1. 共享令牌、主题根与基础控件

- 先保存当前产品中「外观设置」「供应商配置」「有回复的会话」在相同窗口大小下的浅、深色截图，作为本批前后对照。以[原型主题](./mock/themes.css)为视觉目标，在现有[主题 CSS](../../../src/renderer/src/assets/style.css)把页面、卡面、输入、主次文字、交互、边线、焦点、圆角和阴影接到产品语义变量。逐项核对 `--primary`、`--accent` 及其前景色在产品中的实际含义，图表与消息高亮各用自己的语义。沿用[主题 store](../../../src/renderer/src/stores/theme.ts)、[文档外观同步](../../../src/renderer/src/foundation/appearance/documentAppearance.ts)和[动效入口](../../../src/dc-ui/styles/motion.css)。
- 对照[控件目录](./mock/affectui.html#catalog)与映射表，在[基础原语](../../../src/shadcn/components/ui)及[共享封装](../../../src/dc-ui/components)同步按钮、按钮组、输入、选择、开关、单复选、滑块、徽章、状态标签、加载和进度。先改原语和变体，再处理 Dc 封装当前拥有的样式；保留公共导出、事件、`v-model`、slot、原生按钮类型及可访问名称。将无当前产品入口的族按映射表在目录中核对，业务代码只连接实际存在的入口。
- 在真实外观页、供应商表单、输入工具栏应用这一批。完成条件是同一角色的直接导入与 Dc 封装得到一致外观。浅色主操作深底浅字，暗色反转；默认、悬停、键盘焦点、禁用、加载和错误都可分辨；系统明暗切换刷新 portal，已有用户设置可继续使用。

### 2. 设置样板、浮层与反馈

- 在共享 Dialog、Alert Dialog、Sheet、Menu、Popover、Tooltip 上保留 Reka 触发器、受控状态与 portal，统一边界、操作栏和可滚动内容区。`DcForm`、`DcFormField`、`DcFormActions`、`DcConfirmDialog` 等继续处理当前的提交、禁用、取消及错误。涉及危险操作时核对[确认契约](../alert-dialog-confirmation-contract/spec.md)。
- 把[设置页面外壳](../../../src/renderer/settings/components/control-center/SettingsPageShell.vue)和[配置分组](../../../src/renderer/settings/components/control-center/SettingsSectionCard.vue)接到共享卡面与表单。先完成[外观](../../../src/renderer/settings/components/DisplaySettings.vue)、[模型供应商](../../../src/renderer/settings/components/ModelProviderSettings.vue)及[提示词编辑侧栏](../../../src/renderer/settings/components/prompt/PromptEditorSheet.vue)，以[外观原型](./mock/affectui.html#settings/appearance)和[供应商原型](./mock/affectui.html#settings/providers)检查正常、空、验证中、失败、重试和未保存离开。
- 在[现有通知展示层](../../../src/renderer/services/notifications/ManagedNotificationToast.vue)复用表面和状态样式，应用和窗口仍按[通知契约](../notification-feedback-system/spec.md)决定去重、播报、操作和销毁。完成条件是用键盘可进出菜单与侧栏，Escape/取消/确认按原协议返回焦点，失败后可重试；窄窗口的提交按钮可达。

### 3. 主窗口、会话导航与编辑器

- 从第 1、2 步的按钮、选择与浮层出发，迁移[窗口外壳](../../../src/renderer/src/apps/chat-main/ChatMainApp.vue)、[会话侧栏](../../../src/renderer/src/components/WindowSideBar.vue)、[会话页面](../../../src/renderer/src/features/chat-page/ChatPage.vue)及[新会话](../../../src/renderer/src/pages/NewThreadPage.vue)。用轻底色与表面区分列表、当前项和正文。窗口拖动区、原生窗口按钮、会话上下文菜单、搜索和实际导航继续由原宿主管理。
- 在[编辑器外壳](../../../src/renderer/src/components/chat/ChatInputBox.vue)和[工具栏](../../../src/renderer/src/components/chat/ChatInputToolbar.vue)组合输入、附件、模型、工具、上下文、发送/停止与状态行。[待发送队列](../../../src/renderer/src/components/chat/PendingInputLane.vue)与小地图沿用会话索引和现有动作。视觉验收入口为[新会话](./mock/affectui.html#new)和[已有会话](./mock/affectui.html#chat)。
- 用真实 Tiptap 输入中文、粘贴/拖入文件、触发 `@` 和斜杠列表；切换模型与会话后恢复各自草稿，流式期间验证停止、排队、移除及重试。完成条件是正常宽度与窄宽度下可操作，编辑器焦点、输入法组合及滚动归属与迁移前一致。

### 4. 消息、Markstream 与工具审批

- 消息行、引用、工具栏、思考块在[现有消息组件](../../../src/renderer/src/components/message)内处理。对照[聊天示例](./mock/affectui.html#chat)与[表格示例](./mock/affectui.html#chat/tokens)，只在[MarkdownRenderer](../../../src/renderer/src/components/markdown/MarkdownRenderer.vue)的实际呈现范围调整段落、列表、表格、行内代码、代码块、引用及其明暗映射。保留真实 `markstream-vue`、链接导航、Worker、分批渲染和虚拟化设置；原型用来比较视觉，产品的渲染参数按[渲染管线](../chat-markstream-rendering-pipeline/spec.md)执行。
- 将公开 Tool Call Card 的紧凑状态行用在[工具调用块](../../../src/renderer/src/components/message/MessageBlockToolCall.vue)，将 Decision Inbox 的选项与反馈层级用在[工具交互](../../../src/renderer/src/components/chat/ChatToolInteractionOverlay.vue)。现有 CLI/MCP/ACP 输入继续校验自己的请求并返回原有结果。检查运行、完成、失败、待用户确认、批准、拒绝及重试时的文本和按钮启用条件。
- 在生成中手动向前滚动、选中文本、展开工具详情、返回底部，再切换会话。完成条件是消息视口仍符合[聊天滚动归属](../chat-scroll-ownership/spec.md)，代码和引用可复制，流式表格不会夺走滚动，已经提交的审批不会因组件重绘重复执行。

### 5. 工作区、检查器及宿主预览

- 以[工作区原型](./mock/affectui.html#workspace)对照[聊天侧板](../../../src/renderer/src/components/sidepanel/ChatSidePanel.vue)、[工作区](../../../src/renderer/src/components/sidepanel/WorkspacePanel.vue)与[文件树节点](../../../src/renderer/src/components/workspace/WorkspaceFileNode.vue)。对齐树缩进、当前项、标题、选项卡、紧凑图标操作和空/错误状态。Diff、代码、终端及预览沿用各自渲染器与滚动容器。
- 将同一套行和状态反馈接入浏览器及 MCP 宿主、委派、[Trace](../../../src/renderer/src/components/trace/TraceDialog.vue)和 [Tape](../../../src/renderer/src/components/tape-inspector/TapeInspectorPanel.vue)。业务层继续管理权限、订阅与工具输出；终端的尺寸、WebContents 的 bounds 和预览的隔离来源按原契约处理。
- 在文件树选中、折叠、切换文件，打开长 Diff/终端，调整侧板宽度，在长 Trace/Tape 中选择详情并关闭。完成条件是原选择、键盘与滚动可用，调整原生视图边界后内容仍与工具栏对齐，外部网页与 iframe 内文沿用其自身样式。

### 6. 其余设置、插件与附属窗口

- 以[设置导航定义](../../../src/shared/settingsNavigation.ts)及[设置路由组件表](../../../src/renderer/settings/settingsRouteComponents.ts)为产品覆盖清单，将第 2 步的表单样板铺到其余设置。用原型 21 个设置场景对照布局，真实路由、子页和深链接以源码为准。逐组完成通用和环境、概览与快捷键、模型及 Agent/ACP/MCP/OCR、知识库/记忆、提示词/任务、远程、插件、数据/通知/调试/关于；特殊图表、数据恢复与插件设置保留各自的业务入口。
- 接入[插件中心](../../../src/renderer/src/pages/plugins/PluginsHubPage.vue)和[欢迎流程](../../../src/renderer/src/pages/WelcomePage.vue)。验证插件检索、空结果与启停、欢迎流程的前进和返回，并核对操作成功与错误文本。
- 按[附属窗口原型](./mock/affectui.html#windows)核对浮球、启动页、浏览器活动层、浏览器与 Computer Use 画中画，以及两个官方插件的设置。`main.css` 由主窗口、设置、浮球和启动页引入；[浏览器活动层入口](../../../src/renderer/browser-overlay/main.ts)单独导入动效 CSS，须核对实际样式来源。[CUA 设置](../../../plugins/cua/settings/assets/index.css)和[飞书设置](../../../plugins/feishu/settings/assets/index.css)各由本地 HTML 加载，分别接入相同视觉值并测试实际交互。
- 完成条件是设置深链接可达、主题首帧及窗口激活/关闭正常，浮球拖动、启动解锁、画中画缩放与插件保存继续生效。在可用桌面平台记录无框窗口的拖动、系统按钮和缩放结果。

## PR #2600 评审修订

- [x] 启动反馈由应用层尽力显示。启动测试模拟窗口创建失败，验证恢复日志仍能回滚与清理，解锁使用恢复后的主题。暗色令牌共用声明，Electron 设置测试覆盖系统明暗回退及显式覆盖。
- [x] 界面迁移 PR 采用 `dev` 的内置供应商和 ACP 目录。完整逐页截图保留在历史评审快照，仓库内保留精简对照图库和可重建的离线原型源文件。
- [x] 在 Chrome 验证原型的键盘焦点、弹层、复制、搜索与流式滚动，并重建离线包，打开本地文件检查抽屉和工作区。格式、i18n、lint、类型检查、Electron 构建、启动恢复及主题定向测试通过。

## 7. 分批验证、回退与交付

每步完成后从下表选择覆盖变更入口的现有用例。Vitest 后的参数是测试文件名过滤条件，在仓库根目录运行。第 1、2 步先提供共享控件与样板，第 3 步基于这些样板迁移对话，第 4、5 步验证消息与检查器，第 6 步复用已验证的样式覆盖其余入口。

| 步骤 | 现有 renderer 检查命令 |
| --- | --- |
| 1 令牌与原语 | `pnpm exec vitest run --config vitest.config.renderer.ts themeStore.test.ts documentAppearance.test.ts DcButton.test.ts` |
| 2 浮层与设置样板 | `pnpm exec vitest run --config vitest.config.renderer.ts DialogKeyboard.test.ts AlertDialogContract.test.ts DropdownMenuContent.test.ts SettingsLeaveGuardDialog.test.ts ModelProviderSettingsDetail.test.ts semanticNotificationController.test.ts` |
| 3 编辑器与会话 | `pnpm exec vitest run --config vitest.config.renderer.ts ChatInputBox.test.ts ChatInputToolbar.test.ts AttachmentPreparationDialog.test.ts PendingInputLane.test.ts ChatPage.test.ts` |
| 4 消息与审批 | `pnpm exec vitest run --config vitest.config.renderer.ts MarkdownRenderer.test.ts MessageBlockToolCall.test.ts McpElicitationDialog.test.ts useChatScrollController.test.ts` |
| 5 工作区与检查器 | `pnpm exec vitest run --config vitest.config.renderer.ts ChatSidePanel.test.ts WorkspaceFileNode.test.ts WorkspaceViewer.test.ts TerminalPanel.test.ts TraceDialog.test.ts TapeInspectorPanel.test.ts BrowserPanel.test.ts` |
| 6 设置与窗口 | `pnpm exec vitest run --config vitest.config.renderer.ts SettingsApp.test.ts PluginsHubPage.test.ts WelcomePage.test.ts BrowserActivityOverlay.test.ts AgentBrowserPiP.test.ts cuaSettings.test.ts feishuSettings.test.ts`。设置页自身的表单逻辑再选择对应组件测试。 |

- 逐批在真实入口与原型之间对照浅/深、中文/英文、长标签、键盘焦点、缩放、窄窗口和减少动态效果。每个产品 PR 附对应切片的 BEFORE / AFTER ASCII 布局与实际覆盖结果。检查 46 + 17 项映射处置齐全，核对原型目录之外的产品入口和原生控件。
- 以切片为回退单位。某个页面出现交互回归时先还原该页的接入，复跑对应检查；若问题来自共享令牌或原语，先撤回依赖它的后续切片，再回退共享层。每一批的存储格式、用户偏好和 IPC 契约应与上一批兼容。清理临时样板与截图探针，核实上游许可文字随实际移植代码分发。
- 完成所涉产品实现后执行仓库质量检查。Electron E2E 启动构建产物，先构建再选对应 smoke。默认可运行设置导航、局部流式回复、可访问性、浏览器路由和 HTML 预览隔离；需要连接真实供应商的检查依项目文档使用专用测试 profile。记录实际运行、跳过与失败原因。[E2E 说明](../../../test/e2e/README.md)

```sh
pnpm run format
pnpm run i18n
pnpm run lint
pnpm run typecheck
pnpm run build
pnpm exec playwright test -c test/e2e/playwright.config.ts 04-settings-navigation 08-browser-route 36-chat-streaming 37-accessibility 48-html-render-isolation
```
