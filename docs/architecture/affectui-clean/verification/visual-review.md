# Electron 截图与操作验收 / Electron visual and interaction review

左侧是 `3ba02a41a` 上的产品，右侧是迁移后的产品。每一对图都保留 Electron 渲染区的原始像素。点击可打开原图。

Each image places the baseline (`3ba02a41a`) on the left and the updated app on the right. Open a pair to view both Electron content areas at their original resolution.

| 界面 / View | 浅色 / Light, 1160 × 780 | 深色 / Dark, 1160 × 780 | 深色窄屏 / Compact dark, 760 × 720 |
| --- | --- | --- | --- |
| 聊天 / Chat | [浅色会话 / Light chat](./chat-light.webp) | [深色会话 / Dark chat](./chat-dark.webp) | [窄屏会话 / Compact chat](./chat-compact.webp) |
| 外观 / Display | [浅色设置 / Light display settings](./appearance-light.webp) | [深色设置 / Dark display settings](./appearance-dark.webp) | [窄屏设置 / Compact display settings](./appearance-compact.webp) |
| 供应商 / Providers | [浅色供应商 / Light providers](./providers-light.webp) | [深色供应商 / Dark providers](./providers-dark.webp) | [窄屏供应商 / Compact providers](./providers-compact.webp) |
| 本地 Markdown 文件 / Local Markdown file | | [工作区预览 / Workspace preview](./workspace.webp) | |

## 操作路径 / Interaction paths

下表记录用户已处于起始页面时所需的点击或按键。输入文字、调整窗口大小和等待模型响应不计为导航步骤。两个版本使用相同脚本、合成对话、本地流式供应商和临时工作区。截图中的服务端口与消息时间会随运行变化。

Counts start on the named screen. Typing, resizing and waiting for a response are excluded from navigation counts. Both builds used the same script, synthetic conversation, loopback streaming provider and temporary workspace. The server port and message time vary by run.

| 用户操作 / Task | 前 → 后 / Before → after | 实际检查 / Observed result |
| --- | --- | --- |
| 从输入栏选择模型 / Choose a model in the composer | 2 → 2 | Enter 打开选择器，再用 Enter 确认模型；发送按钮仍在原位。 / Enter opens the picker and confirms the model. The Send control stays in the composer. |
| 在流式回复时写草稿，再切换并返回 / Draft during streaming, switch away and return | 2 → 2 | 新建聊天后点击原会话，草稿完整恢复；回复中的表格使用应用的 Markdown 渲染器。 / New Chat followed by the original sidebar row restores the draft. The app renders the streamed Markdown table. |
| 设置 → 外观 → 更换主题 / Settings → Display → change theme | 3 → 3 | 显式选择浅色、深色时，聊天和设置窗口同步。 / Selecting Light or Dark updates both windows. |
| 已选供应商 → 展开并收起高级设置 / Open and close Advanced for a selected provider | 2 → 2 | 点击展开，Enter 收起，`aria-expanded` 与可见状态同步。 / A click expands the section and Enter collapses it. `aria-expanded` tracks both states. |
| 已选供应商 → 编辑连接 → 取消 / Edit and cancel a provider connection | 2 → 2 | Escape 关闭编辑并将焦点还给编辑按钮；重新打开时没有刚才输入的内容。 / Escape restores focus to Edit connection. Reopening shows that the discarded input was cleared. |
| 窄屏侧栏 / Compact chat sidebar | 2 → 2 | 展开、收起各一次，输入栏始终可见。 / One click opens the rail and another closes it. The composer stays visible. |
| 新对话 → 预览文件 → 返回 / New chat → preview a file → return | 3 → 3 | 工作区按钮、文件行、关闭按钮各一次；Markdown 表格可读，标题可用鼠标拖选。 / Workspace, file row and Close each take one click. The Markdown table renders and the heading supports pointer selection. |

## 截图反馈 / Findings from the screenshots

- 760px 初次验收时，字号标签只能显示「Te…」。修改后标签完整显示，五个选项全部可见。浅、深主题的预览示意图各自使用可见的明暗标记。[窄屏对照 / Compact comparison](./appearance-compact.webp)
- At 760px the first capture showed only “Te…” for Text size. After the fix the full label and all five choices fit. Light and dark preview thumbnails also retain a visible action marker against their own backgrounds. [Compact comparison](./appearance-compact.webp)
- 从深色切回「跟随系统」时，基线和首次迁移版本都偶尔出现聊天与设置窗口颜色不同。修复后二者均由 Electron 的主题事件驱动。三个全新配置累计切换 24 次，其中 12 次回到系统模式。每次都连续三次读到 Electron 与两个渲染器外观一致。中文输入与设置的完整路径另外复测三次，全部通过。
- Switching from Dark to Follow the system occasionally left Settings and Chat in different colors on both the baseline and the first migrated build. After the fix, three fresh profiles completed 24 theme selections, including 12 returns to system appearance. On each selection, both windows matched Electron’s native appearance on three consecutive reads. Three additional runs also passed the Chinese input and settings flow.

## 输入、显示和范围 / Input, display and scope

- Chromium 的组合输入在 Tiptap 中显示「中文」，组合期间按 Enter 没有误发；提交候选后得到「中文输入」。斜杠菜单可用方向键和 Escape 操作；`@review` 后按 Enter 将 `review.md` 加入草稿。 / A Chromium composition inserted Chinese text in Tiptap. Enter during composition kept the draft open. The slash menu accepted arrow keys and Escape, and Enter inserted the `@review` file candidate into the draft.
- 在 760px 宽的真实设置渲染区，通过语言菜单切换简体中文、选择超大字号；开启 Chromium 的减少动态效果偏好时仍可完成这些操作。截图和中文字号场景均检查整页横向溢出。 / At 760px, the language menu switched the app to Simplified Chinese and the largest text setting remained selectable with reduced motion enabled. Each capture and the Chinese text-size check asserted that the document fit the viewport.
- 环境为 macOS arm64、Electron 43.8.3、Playwright。两个版本均使用全新的临时应用数据目录。输入法通过 Chromium 的组合输入接口驱动；系统候选窗口、屏幕阅读器播报和其他操作系统未在此组截图中验证。 / The runs used macOS arm64, Electron 43.8.3, Playwright and a fresh application profile for each test. The composition check used Chromium’s input protocol. OS candidate windows, screen-reader speech and other platforms were outside this capture run.
