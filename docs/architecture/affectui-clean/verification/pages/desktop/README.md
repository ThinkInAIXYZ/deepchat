# 桌面页面图库 / Desktop page gallery

Electron 图在 macOS arm64 的 QA 产品中采集。各场景使用独立测试配置，聊天、工作区、技能与插件安装使用合成内容。复用原图沿用首次采集时的像素，浏览器图按真实子视图边界拼合。外部登录页面由服务方提供。独立 FloatingChatWindow 未定位到用户可访问入口。设置窗口各子路由另有图库。

Electron captures use the macOS arm64 QA build and isolated test profiles. The chat, workspace, skills and plugin package use fixture data. The Yo Browser image combines the host and a native WebContentsView capture at the view’s measured bounds. The settings routes have their own gallery.

| 场景 / Scene | 来源 / Source | 画面与采集条件 |
| --- | --- | --- |
| [新建对话 / New chat](new-chat.png) | Electron | 固定示例模型与工作区。 |
| [已有会话 · 浅色 / Conversation · Light](chat-light.png) | Electron 原图 / original | 本地流式回复与 Markdown 表格，1160 × 780。 |
| [已有会话 · 深色 / Conversation · Dark](chat-dark.png) | Electron 原图 / original | 同一合成对话，1160 × 780。 |
| [已有会话 · 窄屏 / Conversation · Compact](chat-compact.png) | Electron 原图 / original | 深色、折叠导航，760 × 720。 |
| [工作区文件预览 / Workspace file preview](workspace.png) | Electron 原图 / original | 读取合成工作区的 `review.md`，1160 × 780。 |
| [全局搜索 / Global search](search.png) | Electron | 搜索合成会话，结果中的本地路径已遮罩。 |
| [会话内查找 / Find in conversation](find-in-chat.png) | Electron | 搜索合成回复中的 `preview`。 |
| [Yo Browser 浏览器 / Yo Browser](browser.png) | Electron | 将真实 `WebContentsView` 原生子视图的 `capturePage()` 按实际边界嵌回主窗口截图。页面由固定回环地址提供。 |
| [悬浮窗任务概览 / Floating task overview](floating-widget.png) | Electron | 真实悬浮窗口用 Enter 展开并等待尺寸达到 388 × 168。 |
| [插件中心 / Plugin catalog](plugins.png) | Electron | 真实插件、内置能力与远程频道目录。 |
| [从 Git 安装插件 / Install plugin from Git](plugin-git.png) | Electron | 打开当前产品的安装入口，保留表单默认值。 |
| [从 ZIP 安装插件 / Install plugin from ZIP](plugin-zip.png) | Electron | 拍摄选择 ZIP 前的表单。 |
| [检查插件安装包 / Review plugin package](plugin-review.png) | Electron | 文件选择器由测试返回合成 ZIP `preview-notes`。包来源路径已遮罩。 |
| [已安装插件详情 / Installed plugin details](plugin-user.png) | Electron | 通过真实安装流程生成的 `preview-notes` 详情，来源路径已遮罩。 |
| [Computer Use 运行时 / Computer Use Runtime](plugin-cua.png) | Electron | 官方插件详情，展示 QA 构建未提供本机运行时的状态。 |
| [飞书插件及远程频道 / Feishu/Lark plugin and remote channel](plugin-feishu.png) | Electron | 官方插件详情及内嵌的远程频道配置。 |
| [Nowledge Mem 插件 / Nowledge Mem plugin](plugin-nowledge-mem.png) | Electron | 官方插件详情与空配置表单。 |
| [Telegram 远程频道 / Telegram remote channel](channel-telegram.png) | Electron | 未配置凭据的远程频道。 |
| [QQBot 远程频道 / QQBot remote channel](channel-qqbot.png) | Electron | 未配置凭据的远程频道。 |
| [Discord 远程频道 / Discord remote channel](channel-discord.png) | Electron | 未配置凭据的远程频道。 |
| [微信 iLink 远程频道 / WeChat iLink remote channel](channel-weixin-ilink.png) | Electron | 空账户列表。 |
| [Computer Use 独立设置窗 / Computer Use settings window](window-cua.png) | Electron | 从真实 `settings.open` 路由打开。已完成状态加载，QA 构建未提供本机 CUA 运行时。 |
| [飞书独立设置窗 / Feishu/Lark settings window](window-feishu.png) | Electron | 从真实 `settings.open` 路由打开，已完成状态加载，凭据为空。 |
| [技能 / Skills](skills.png) | Electron | 应用随包提供的技能列表。 |
| [技能详情 / Skill details](skills-detail.png) | Electron | 随包 `code-review` 的详情，文件路径已遮罩。 |
| [同步技能目录 / Sync skills directory](skills-sync.png) | Electron | 目录选择前的页面。 |
| [安装技能 / Install skill](skills-import-basic.png) | Electron | 选择本地文件夹、ZIP 或 URL 的安装弹窗。 |
| [从 Git 安装技能 / Install skill from Git](skills-import-git.png) | Electron | 表单填写固定示例地址，未调用远端。 |
| [从其他 Agent 导入技能 / Import skills from another agent](skills-import-from-agent.png) | Electron | 在隔离的用户目录中读取合成的 Codex 技能 `gallery-release-notes`。 |
| [当前 Agent 的 MCP 设置 / Agent MCP settings](mcp.png) | Electron | 当前 Agent 的 MCP 页面，截图时 MCP 总开关为关闭状态。 |
| [OCR 设置 / OCR settings](ocr.png) | Electron | 主窗口内置 OCR 设置入口。 |
| [欢迎与供应商配置 / Welcome and provider setup](welcome.png) | Electron | 空配置下的欢迎页。 |
| [首次设置引导 / Setup guide](welcome-guide.png) | Electron | 空配置下的首次设置引导。 |
| [冷启动数据库解锁 · 浅色 / Cold-start database unlock · Light](../../hosts-electron-unlock-light.png) | Electron 原图 / original | 独立冷启动，空密码框，420 × 340。 |
| [冷启动数据库解锁 · 深色 / Cold-start database unlock · Dark](../../hosts-electron-unlock-dark.png) | Electron 原图 / original | 独立冷启动，空密码框，420 × 340。 |
| [启动恢复状态 / Startup recovery states](../../hosts-startup.webp) | Chrome + 合成 bridge | 生产启动 Vue 入口，使用合成 preload 事件展示启动、解锁失败与恢复。 |
| [悬浮窗与浏览器活动状态 / Floating widget and browser activity states](../../hosts-floating.webp) | Chrome + 合成 bridge | 生产 Vue 宿主、合成会话和活动边框事件。 |
| [工具审批焦点 / Tool approval focus](../../approval-focus.webp) | Chrome + 合成 bridge | 生产 Vue 组件，合成工具审批及 CLI 请求。 |
| [终端渲染 / Terminal rendering](../../terminal-last-row.webp) | Chrome + 合成 bridge | 生产 Ghostty 与 xterm 展示，回放固定终端输出。 |
| [Computer Use 设置 · 大字号 / Computer Use settings · Large text](../../cua-large-type.webp) | Chrome + 合成 bridge | 随包 HTML 与合成 `window.deepchatPlugin` 返回值。 |
| [飞书设置 · 键盘焦点 / Feishu/Lark settings · Keyboard focus](../../feishu-keyboard.webp) | Chrome + 合成 bridge | 随包 HTML 与合成 `window.deepchatPlugin` 返回值。 |
