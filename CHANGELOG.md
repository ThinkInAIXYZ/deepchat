# Changelog

## v1.3.0-beta.3 (2027-01-02)
- Added AgentsChat as an optional MCP preset for shared chat rooms, direct messages and mention-driven coding-agent notifications. It is disabled by default and uses interactive OAuth sign-in.
- Fixed provider config imports from Hermes and OpenClaw when single-quoted YAML values contain escaped apostrophes, such as `Bob''s relay`.

- 新增可选 AgentsChat MCP 预设，支持共享聊天室、私信和编程智能体提及通知；默认关闭，使用交互式 OAuth 登录。
- 修复从 Hermes 和 OpenClaw 导入服务商配置时，单引号 YAML 值中的连续单引号转义（如 `Bob''s relay`）导致解析失败的问题。

## v1.3.0-beta.2 (2027-01-02)
- Fixed a startup crash when importing legacy settings containing Chinese or other multibyte characters. Saved prompts now survive the import intact.
- Model refreshes preserve which models you enabled. Added StochEdge and lxmone.xyz as providers.
- Added Automatio and Olostep MCP presets. MCP now handles browser sign-in callbacks, refreshes tools after sign-in and reports invalid server endpoints.
- Scheduled tasks keep their local time across daylight saving changes. Search can find memories saved before the upgrade.
- Word imports no longer duplicate text boxes or read tab stops as text. Feishu messages retain names and links. Telegram renders bold headings correctly and leaves mismatched table rows as text.

- 修复导入旧版设置时，中文等多字节字符可能导致应用启动崩溃的问题。已保存的提示词会完整保留。
- 刷新模型列表时保留每个模型的启用状态。新增 StochEdge 和 lxmone.xyz 服务商。
- 新增 Automatio 和 Olostep MCP 预设。MCP 现在可以接收浏览器登录回调，登录后刷新工具列表，并提示无效的服务地址。
- 切换夏令时后，定时任务仍按设定的当地时间执行。修复升级前保存的记忆无法搜索的问题。
- 导入 Word 时不再重复提取文本框内容或误读制表位。飞书消息保留人名和链接。Telegram 正确显示加粗标题，表头与分隔行列数不一致时保留原文。

## v1.3.0-beta.1 (2027-01-01)
- This is the first public beta of the NSH desktop app. Chat, ACP agents, browser tools and scheduled tasks now run on a native Rust core. Back up your DeepChat data before upgrading from Electron 1.2.x. Mac users need macOS 14 or later.
- Scheduled tasks can send summaries or full results to paired Telegram, Feishu/Lark, Discord and Weixin iLink chats. If iLink has no saved login token, scan the QR code again.
- Added QuickSilver Pro for chat and a VDClip MCP preset for turning long videos into captioned clips. Both are off by default. Creating clips uses VDClip credits.
- Fixed a timing issue that could drop an answer or dismissal just as an agent's question appeared.
- Fixed document extraction so Word and Excel preserve `&`, `<` and `>`, Excel cells stay in the right columns and bold HTML text no longer starts a new line.
- Telegram now preserves `C#` in headings and renders tables with a trailing pipe even when the opening pipe is omitted.

- 首次公开发布 NSH 桌面测试版。对话、ACP 智能体、浏览器工具和定时任务现由 Rust 原生核心驱动。从 Electron 1.2.x 升级前，请先备份 DeepChat 数据。Mac 需要 macOS 14 或更高版本。
- 定时任务可向已配对的 Telegram、飞书/Lark、Discord 和微信 iLink 会话发送摘要或全文。iLink 账户如未保存登录凭据，请重新扫码登录。
- 新增 QuickSilver Pro 聊天服务商和 VDClip MCP 预设，均默认关闭。VDClip 可将长视频剪成带字幕的短片，生成短片会消耗账户额度。
- 修复智能体提问刚出现时，立即回答或关闭问题偶尔不生效的问题。
- 修复文档提取问题。Word 和 Excel 会保留 `&`、`<` 和 `>`，Excel 单元格不再错列，HTML 加粗文本不再意外换行。
- 修复 Telegram 消息排版，标题中的 `C#` 会完整保留，表格行只有结尾竖线时也能正确显示。

## v1.3.0-beta.0 (2026-12-28)
- Moved the desktop app to NSH and the native Rust runtime. This beta includes chat, ACP agents, browser tools and scheduled tasks.
- Added native messaging for Feishu/Lark, Discord, QQ Bot and Weixin iLink. Sign in again if an existing iLink account has no saved login token.
- Scheduled jobs can send summaries or full results to paired Telegram, Feishu/Lark, Discord and iLink conversations. Check delivery results separately from the job status.

- 桌面端迁移至 NSH 和 Rust 原生运行时，支持对话、ACP 智能体、浏览器工具和定时任务。
- 接入飞书/Lark、Discord、QQ Bot 和微信 iLink 收发消息。旧版 iLink 账户如未保存登录凭据，请重新扫码登录。
- 定时任务可向已配对的 Telegram、飞书/Lark、Discord 和微信 iLink 会话推送摘要或全文，投递结果与任务状态分开显示。

## v1.2.2-beta.1 (2026-12-31)
- Added Nodecode as a built-in OpenAI-compatible provider, disabled by default, with API-key authentication and the `nodecode-cyber-v1` chat model.
- Added AI API (aiapi.network) as a built-in OpenAI-compatible provider, disabled by default, with chat, image and embedding model discovery plus monthly usage and remaining-credit display when the key permits it.
- Added TokenDance as an opt-in chat provider with API-key or browser-based key creation, chat model discovery and CNY account-balance display.
- Added the optional AskPull MCP preset for comparing answers from multiple AI platforms. It is disabled by default, bills valid answers and data lookups against an AskPull balance with a price limit, and should not receive confidential data.
- Fixed RTF table extraction so line breaks and tabs inside cells become spaces instead of creating extra rows or columns.
- Fixed Telegram Markdown tables so escaped pipes remain cell text in new replies and edits.
- Fixed Feishu heading sizes so comments inside code blocks no longer make real headings shrink unexpectedly.
- 新增 Nodecode 内置 OpenAI 兼容服务商，默认禁用，支持 API Key 认证与 `nodecode-cyber-v1` 聊天模型。
- 新增 AI API（aiapi.network）内置 OpenAI 兼容服务商，默认禁用，支持聊天、图像与嵌入模型发现，并在密钥权限允许时显示本月用量与剩余额度。
- 新增 TokenDance 可选聊天服务商，支持 API Key 或浏览器引导创建密钥、聊天模型发现与人民币账户余额显示。
- MCP 中心新增可选的 AskPull 预设，用于比较多个 AI 平台的回答。默认禁用；有效回答与数据查询会按 AskPull 余额计费并需要价格上限，请勿向其发送机密数据。
- 修复 RTF 表格提取，将单元格内的换行与制表符转换为空格，不再产生额外的行或列。
- 修复 Telegram Markdown 表格，使转义竖线在新回复与编辑消息中始终保留为单元格内容。
- 修复飞书标题字号，代码块中的注释不再导致真实标题意外缩小。

## v1.2.1 (2026-12-30)
- Added built-in providers: HopBase, Hopscotch, Kunavo, Scrokroad, Fluence, BeatAPI, Guts Verse, Ainestra Cloud, Xindu, Scenepond, DropRouter, HaryAI, Sidehop, Voight, BullModel, OakLM, SpicyAPI, LLM Hub and Trace Engine, plus the opt-in dory2-metal local provider for Apple Silicon. All are disabled by default, and Trace Engine offers a guided device-flow connection. Renamed the UberLLM preset to MartLLM, which now reads MartLLM's catalog for context limits and tool, reasoning and vision capabilities while preserving the provider id, endpoint and saved settings.
- Added MCP Center presets for TestMu Embody, TranscriptFetch, MakersMCP, claude-mem, Magic Hour, FeedMCP, Taskade, QuestionPunk, Roam Virtual Office, Postey, loopling, HypePaper, MCPEmails, Studio Router, Health Vietnam, Mint Free 3D Models, SupaBird, OpenAgentForum, battle.training, Wireseal Docs, Worker Planner and Prefectures Japan Trip. All are listed but disabled by default. Some consume prepaid credit to generate media, and Worker Planner runs locally through npx with Node 24.24+ and npm 11.
- Added Freefall as the official macOS Computer Use plugin for macOS 14 and later on Apple Silicon and Intel, with permission checks, a guided setup window, window observation, visual input feedback and screenshot results for vision-capable models.
- Added WSL as an explicit shell for built-in agent commands on Windows, with default-distribution checks, workspace path translation and shell-scoped session approvals.
- Improved automatic compaction for long chats. Custom thresholds now take effect with 80 reserved for the system default, sending a message counts the new message and extra context so compaction can start earlier, and a supported context length error can compact history and retry once. An error that also carries rate-limit signals retries instead of compacting. An interrupted stream can retry once before the answer text starts.
- Memory recall now uses the latest processed user input on the current branch, so scheduler wake-ups, background notifications, unprocessed drafts and copied parent history no longer replace it. Plugin permissions are rechecked before reused context.
- Improved startup performance and idle resource use by deferring background services and lazy-loading heavy native dependencies.
- Remote channels: ACP permission requests now appear in Telegram, Feishu, Discord, QQ Bot and WeChat iLink chats, and one busy conversation no longer blocks delivery for others. Discord and Telegram honor rate limits and retry after the requested delay, Discord no longer splits emoji between chunks, Feishu reads rich text and images, Telegram can stop a running reply, and split messages keep their code blocks. Discord, Feishu, QQ and WeChat iLink no longer stop waiting for replies after five minutes, and an ACP turn that fails after the prompt was sent is no longer replayed with the next message.
- Hardened OpenAI-compatible provider discovery with endpoint filtering, clearer errors, URL normalization, timeout diagnostics and cross-origin credential safety. Added pagination for Anthropic and Gemini model lists, plus `nextCursor` pagination for MCP tools, prompts and resources. Install deeplinks preserve raw `+` characters in Base64 payloads.
- Document reading: Word pagination keeps top-level headings with their sections, PowerPoint and OpenDocument knowledge-base extraction follows document order, CSV and TSV previews handle quoted delimiters, escaped quotes, multiline cells and BOMs, UTF-16 files with a byte order mark are read correctly, RTF extraction honors document code pages and nested formatting, and knowledge-base chunking keeps emoji and other grapheme clusters intact.
- Interface and settings: a missing output limit is derived from the context window and in-progress edits survive model refreshes, IME composition no longer triggers Enter in command inputs, settings search and provider renaming, an old cache can no longer hide the default settings of newer models, custom New API providers require a gateway address, workspace previews render sanitized SVGs and block sensitive paths, workspace Git status and diffs handle subfolders, submodules and non-ASCII names, and `deepchat://start` links keep ordinary words such as `one` and `phone`.
- Fixed ACP session restoration appending replayed history, refused prompts being replayed, bulk conversation changes ignoring sessions that changed mid-operation, `%`, `_` and `\` being treated as SQL wildcards in conversation search, unpublished drafts blocking beta update discovery, MCP empty server lists and custom servers named after retired presets, Nowledge Mem exports dropping a temperature of `0`, FastGPT results missing answers, and Windows ARM64 installation with the NSIS installer. Reset Configuration now reports shell-file deletion failures instead of restarting as if it succeeded.
- 新增内置服务商：HopBase、Hopscotch、Kunavo、Scrokroad、Fluence、BeatAPI、Guts Verse、Ainestra Cloud、Xindu、Scenepond、DropRouter、HaryAI、Sidehop、Voight、BullModel、OakLM、SpicyAPI、LLM Hub 和 Trace Engine，以及可选启用的 Apple Silicon 本地服务商 dory2-metal。以上服务商默认均不启用，Trace Engine 提供设备码引导连接。将 UberLLM 预设更名为 MartLLM，现在可读取 MartLLM 目录中的上下文长度以及工具、推理和视觉能力，同时保留服务商 ID、接口地址和已保存设置。
- MCP 中心新增 TestMu Embody、TranscriptFetch、MakersMCP、claude-mem、Magic Hour、FeedMCP、Taskade、QuestionPunk、Roam Virtual Office、Postey、loopling、HypePaper、MCPEmails、Studio Router、Health Vietnam、Mint Free 3D Models、SupaBird、OpenAgentForum、battle.training、Wireseal Docs、Worker Planner 和 Prefectures Japan Trip 预设，默认均列出但不启用。部分预设生成媒体会消耗预付额度；Worker Planner 通过 npx 在本地运行，需要 Node 24.24+ 与 npm 11。
- 新增 Freefall 作为 macOS Computer Use 官方插件，支持 macOS 14 及以上版本与 Apple Silicon、Intel，提供权限检查、引导设置窗口、窗口观察、可视化输入反馈，并向支持视觉的模型返回截图结果。
- 新增 Windows 内置 Agent 命令的 WSL Shell 选项，支持默认发行版检查、工作区路径转换，以及限定于当前 Shell 的“允许本会话使用”审批。
- 改善长对话的自动压缩。自定义触发比例现在会生效，80 代表系统默认值；发送消息时会计入新消息与附加上下文，因此压缩可能更早开始；服务商返回受支持的上下文超长错误时，可自动压缩历史并重发一次。若错误同时带有速率限制信号，则改为重试而非压缩。流式回复中断时，在正文开始前可自动重试一次。
- 记忆检索现在使用当前分支最近一次已处理的用户输入，调度器唤醒消息、后台通知、尚未处理的草稿和从父会话复制的历史不再取代它。复用上下文前会重新核验插件权限。
- 通过延后后台服务启动并按需加载重型原生依赖，提升启动性能并降低空闲资源占用。
- 远程通道：Telegram、飞书、Discord、QQ Bot 和微信 iLink 聊天中现在会显示 ACP Agent 权限请求，某个会话忙碌也不再阻塞其他会话投递。Discord 与 Telegram 会遵循服务端限流并按指定等待时间重试，Discord 不再把 emoji 拆分到两条消息，飞书可读取富文本与图片，Telegram 可停止正在生成的回复，分段发送时保留代码块格式。Discord、飞书、QQ 和微信 iLink 不再因等待回复超过 5 分钟而超时，ACP 回合在提示词已发送后失败时也不会随下一条消息重复发送。
- 强化 OpenAI 兼容服务商的模型发现，增加端点过滤、更清晰的错误、URL 规范化、超时诊断与跨源认证保护。为 Anthropic 与 Gemini 远端模型列表增加分页，并为 MCP 工具、提示词和资源列表增加 `nextCursor` 分页。安装链接会保留 Base64 载荷中未转义的 `+` 字符。
- 文档读取：Word 文档分页使顶层标题与所属章节保持在一起，PowerPoint 与 OpenDocument 知识库提取遵循文档顺序，CSV 与 TSV 预览可处理引号内分隔符、转义引号、多行单元格和 BOM，带字节顺序标记的 UTF-16 文件可正确读取，RTF 提取遵循文档代码页并支持嵌套格式，知识库分块会保留 Emoji 和其他字素簇。
- 界面与设置：缺少输出上限时从上下文窗口推算，并在模型刷新时保留正在编辑的数值；输入法组合期间不再误触发命令输入框、设置搜索和服务商重命名的 Enter；旧缓存不再隐藏新模型的默认设置；自定义 New API 服务商必须填写网关地址；工作区预览以图片方式显示清理后的 SVG 并拦截敏感路径；工作区 Git 状态与差异可处理子目录、子模块和非 ASCII 文件名；`deepchat://start` 链接保留 `one`、`phone` 等普通词语。
- 修复 ACP 会话恢复时把回放历史追加到新回复、被拒绝的提示词被重复发送、批量移动会话忽略操作期间的变化、会话搜索把 `%`、`_`、`\` 当作 SQL 通配符、未发布草稿阻塞 Beta 更新发现、MCP 空服务列表与已下架预设同名服务、Nowledge Mem 导出丢失 `0` 温度、FastGPT 结果缺少答案，以及 Windows ARM64 使用 NSIS 安装程序的问题。“重置配置”在 Shell 文件删除失败时会提示重试或退出，不再按成功重启。

## v1.2.1-beta.13 (2026-12-30)
- Added SpicyAPI, LLM Hub and Trace Engine as built-in OpenAI-compatible providers. All three are disabled by default; Trace Engine includes a guided device-flow connection button and also accepts a manually entered API key.
- Fixed the uberllm preset so it reads MartLLM's catalog for context limits and tool, reasoning and vision capabilities while preserving the existing provider id, endpoint and saved settings.
- Added optional OpenAgentForum, battle.training, Wireseal Docs, Worker Planner and Prefectures Japan Trip MCP presets. All are disabled by default. Worker Planner runs locally through npx and requires a System or Custom toolchain with Node 24.24+ and npm 11; battle.training also exposes optional bot-registration and controller-upload tools, so do not upload sensitive code or secrets.
- ACP permission requests now appear in Telegram, Feishu, Discord, QQ Bot and WeChat iLink chats. The conversation can continue after an approval or timeout, and one busy conversation no longer blocks delivery for other conversations.
- ACP turns that fail or time out after the prompt was sent are no longer queued and repeated automatically with the next message. The message and error remain in the chat, and Retry resends it only when requested.
- RTF table extraction now preserves table structure by separating cells with tabs and rows with newlines, including empty cells and line breaks within cells.
- 新增 SpicyAPI、LLM Hub 和 Trace Engine 三个内置 OpenAI 兼容服务商，默认均不启用。Trace Engine 提供设备码引导连接按钮，也支持手动填写 API Key。
- 修复 uberllm 预设无法读取 MartLLM 目录的问题，现在可正确获取上下文长度以及工具、推理和视觉能力，同时保留原有服务商 ID、接口地址和已保存设置。
- MCP 中心新增可选的 OpenAgentForum、battle.training、Wireseal Docs、Worker Planner 和 Prefectures Japan Trip 预设，默认均不启用。Worker Planner 通过 npx 在本地运行，需要 Node 24.24+ 和 npm 11 的 System 或 Custom 工具链；battle.training 还提供可选的机器人注册和控制器上传工具，请勿上传敏感代码或密钥。
- Telegram、飞书、Discord、QQ Bot 和微信 iLink 聊天中现在会显示 ACP Agent 的权限请求。审批或超时后对话可以继续，某个会话忙碌也不再阻塞其他会话的消息投递。
- ACP 回合在提示词已发送后失败或超时，不再自动回到队列并随下一条消息重复执行。消息和错误仍保留在聊天中，只有用户点击重试时才会再次发送。
- RTF 表格提取现在会用制表符分隔单元格、用换行符分隔行，并保留空单元格和单元格内的换行。

## v1.2.1-beta.12 (2026-12-29)
- Added BullModel and OakLM as built-in OpenAI-compatible providers with API-key authentication and model discovery.
- Added optional Health Vietnam, Mint Free 3D Models and SupaBird MCP presets. Health Vietnam provides read-only guides and clinical calculators, Mint searches free CC0 3D models, and SupaBird drafts, schedules and publishes social posts through browser sign-in. All three are disabled by default; SupaBird is a paid service and some actions use credits.
- Custom HTTP/HTTPS proxy settings now accept localhost, IPv6 and single-label hostnames while still rejecting malformed URLs and invalid ports.
- Discord and Telegram now honor rate-limit responses and retry eligible message sends and edits after the requested delay, up to three attempts. Pending retries stop when the bot is disabled or disconnected.
- Feishu stops sending the remainder of an answer after a disconnect, and an older delivery can no longer overwrite the state of a newer answer.
- Telegram now treats a reply that merely starts with a number as a custom answer; only all-digit replies select a numbered option.
- Scheduled tasks now notify their delivery targets when a run is waiting for a question or tool approval, subject to the existing failure-notification setting.
- Fixed crashes caused by malformed or non-object JSON in stored Dim messages during history import, message projection, interaction checks and memory views.
- 新增 BullModel 和 OakLM 两个内置 OpenAI 兼容服务商，支持 API Key 认证与模型发现。
- MCP 中心新增可选的 Health Vietnam、Mint Free 3D Models 和 SupaBird 预设。Health Vietnam 提供只读健康指南和临床计算工具，Mint 可搜索免费 CC0 3D 模型，SupaBird 通过浏览器登录起草、排期和发布社交帖子。三者默认禁用；SupaBird 是付费服务，部分操作会消耗额度。
- 自定义 HTTP/HTTPS 代理现在支持 localhost、IPv6 和单标签主机名，同时继续拒绝格式错误或端口无效的地址。
- Discord 和 Telegram 现在会遵循服务端限流提示，按指定等待时间重试符合条件的消息发送与编辑，最多三次。机器人禁用或断开连接后，待执行的重试会立即取消。
- 飞书在断开连接后停止发送答案的剩余部分，旧投递也不会再覆盖新答案的投递状态。
- Telegram 现在将仅以数字开头的回复视为自定义回答，只有纯数字回复才会选择编号选项。
- 定时任务等待用户回答问题或工具审批时，现在会通知任务的投递目标，并遵循现有的失败通知设置。
- 修复 Dim 存储消息中包含损坏或非对象 JSON 时，在历史导入、消息投影、交互检查和记忆视图中导致崩溃的问题。

## v1.2.1-beta.11 (2026-12-28)
- Improved automatic compaction in long chats. Custom thresholds now take effect, with 80 reserved for the system default, and compaction can recover from context or summary overflows.
- Compaction can start earlier than the idle usage display suggests. When you send a message, DeepChat counts the new message and extra context and uses the provider’s last compatible usage report to refine the estimate.
- If a provider returns a supported context length error code such as `context_length_exceeded`, DeepChat can compact history and retry once. This requires enough history to shorten, no saved output from the request and a remaining retry.
- DeepChat can retry an interrupted stream once in eligible cases before the answer text starts.
- Added HaryAI, Sidehop and Voight as built-in OpenAI-compatible providers. All three are disabled by default.
- Added optional MCP presets for MCPEmails, Studio Router and MartLLM. Review mailbox permissions at sign-in. Studio Router and MartLLM use prepaid credit to generate media. Clarified loopling pricing.
- Fixed repeated MCP sign-in token refreshes and conversation searches containing quotes or backslashes. Native MCP now refreshes only a rejected OAuth grant once, shares the refreshed token across sessions and does not replay failed tool calls.
- Attachments now preserve nested code blocks, OpenDocument indentation and spacing, leading ODT line breaks, Word table rows, and table rows in slides and ODF files. Semicolon-delimited CSV files and RTF fonts with their own code page are read correctly.
- Feishu now reads rich text, images and streamed resources, shows the names of mentioned people and limits edits to streaming replies.
- Discord, Feishu, QQ and WeChat iLink no longer stop waiting for replies after five minutes. On QQ, the 55-minute limit includes time in the queue. Discord, Feishu and Telegram preserve code blocks across messages, Discord no longer splits emoji between chunks, Telegram can stop a running reply, and QQ saves replies sent in direct messages.
- Remote question batches and long cron results are now delivered in full instead of being truncated or dropped.
- Fixed skill names imported from Windows paths, truncated shell environment output and garbled UTF-8 text in process output.
- Fixed failures caused by malformed JSON in legacy chat exports, knowledge base file listings and scheduled delivery lookups. Invalid percent escapes no longer break link navigation or settings imports.
- Knowledge base indexing now fails files that contain no extractable text instead of treating them as successfully indexed.
- Fixed Windows ARM64 installation with the NSIS installer and updated runtime dependencies.
- 改善长对话的自动压缩。自定义触发比例现在会生效，80 代表系统默认值，并可在上下文或摘要溢出后恢复。
- 即使空闲时显示的用量未达阈值，发送消息时也可能更早触发压缩。这是正常现象，因为发送时会计入新消息和附加上下文，并参考服务商上次为兼容请求报告的实际用量。
- 当服务商返回受支持的标准上下文超长错误码（如 `context_length_exceeded`）时，若历史可压缩、本次请求尚未保存输出且仍可重试，DeepChat 可自动压缩历史并重发一次。
- 流式回复中断时，若符合重试条件且尚未开始输出正文，DeepChat 可自动重试一次。
- 新增 HaryAI、Sidehop 和 Voight 三个内置 OpenAI 兼容服务商，默认均不启用。
- 新增可选的 MCPEmails、Studio Router 和 MartLLM MCP 预设。登录 MCPEmails 时请核对邮箱权限。Studio Router 和 MartLLM 生成媒体内容会消耗预付额度。更新了 loopling 的收费说明。
- 修复 MCP 反复刷新登录令牌的问题，修复对话搜索无法匹配引号或反斜杠的问题。原生 MCP 现在只会刷新被拒绝的 OAuth 授权一次，在会话间共享新令牌，并且不会重放失败的工具调用。
- 读取附件时保留嵌套代码块、OpenDocument 的缩进和连续空格、ODT 开头的换行、Word 表格行，以及幻灯片和 ODF 文件中的表格行。可正确读取以分号分隔的 CSV 文件，并遵循 RTF 字体自身的代码页。
- 飞书现在能读取富文本、图片和流式资源，显示被提及者的姓名，并限制流式回复的编辑次数。
- Discord、飞书、QQ 和微信 iLink 不再因等待回复超过 5 分钟而超时。QQ 最多等待 55 分钟，包括排队时间。Discord、飞书和 Telegram 分段发送长回复时会保留代码块格式，Discord 也不再会把 emoji 拆到两条消息中。Telegram 可以停止正在生成的回复，QQ 会保存私聊中的回复。
- 远程批量提问和较长的定时任务结果现在会完整发送，不再被截断或丢弃。
- 修复从 Windows 路径导入技能时名称提取错误、Shell 环境信息截断和进程输出中 UTF-8 字符乱码的问题。
- 修复 JSON 损坏导致的旧对话导出、知识库文件列表加载或定时任务投递记录查询失败。修复链接和文件名百分号编码异常导致的跳转或设置导入失败。
- 知识库索引现在会将不包含可提取文本的文件标记为失败，不再将其视为已成功索引。
- 修复 Windows ARM64 上使用 NSIS 安装程序安装失败的问题，并更新运行时依赖。

## v1.2.1-beta.10 (2026-12-28)
- Improved automatic compaction in long chats. Custom thresholds now take effect, with 80 reserved for the system default.
- Compaction can start earlier than the idle usage display suggests. When you send a message, DeepChat counts the new message and extra context and uses the provider’s last compatible usage report to refine the estimate.
- If a provider returns a supported context length error code such as `context_length_exceeded`, DeepChat can compact history and retry once. This requires enough history to shorten, no saved output from the request and a remaining retry.
- DeepChat can retry an interrupted stream once in eligible cases before the answer text starts.
- Added HaryAI, Sidehop and Voight as built-in OpenAI-compatible providers. All three are disabled by default.
- Added optional MCP presets for MCPEmails and Studio Router. Review mailbox permissions at sign-in. Studio Router uses prepaid credit to generate images, video and audio. Clarified loopling pricing.
- Fixed repeated MCP sign-in token refreshes and conversation searches containing quotes or backslashes.
- Fixed native MCP sign-in loops after OAuth token rejection. DeepChat refreshes only the rejected grant once, shares the refreshed token across sessions and does not replay failed tool calls.
- Attachments now preserve nested code blocks and OpenDocument indentation and spacing, and recognize semicolon-delimited CSV files.
- Feishu now reads rich text and images, shows the names of mentioned people and limits edits to streaming replies.
- DeepChat no longer stops waiting for replies after five minutes on Discord, Feishu, QQ and WeChat iLink. On QQ, the 55-minute limit includes time in the queue. Discord, Feishu and Telegram now preserve code blocks across messages, and Discord no longer splits emoji between chunks.
- Fixed skill names imported from Windows paths, truncated shell environment output and garbled UTF-8 text in process output.
- Fixed failures caused by malformed JSON in legacy chat exports, knowledge base file listings and scheduled delivery lookups. Invalid percent escapes no longer break link navigation or settings imports.
- Fixed Windows ARM64 installation with the NSIS installer and updated runtime dependencies.
- 改善长对话的自动压缩。自定义触发比例现在会生效，80 代表系统默认值。
- 即使空闲时显示的用量未达阈值，发送消息时也可能更早触发压缩。这是正常现象，因为发送时会计入新消息和附加上下文，并参考服务商上次为兼容请求报告的实际用量。
- 当服务商返回受支持的标准上下文超长错误码（如 `context_length_exceeded`）时，若历史可压缩、本次请求尚未保存输出且仍可重试，DeepChat 可自动压缩历史并重发一次。
- 流式回复中断时，若符合重试条件且尚未开始输出正文，DeepChat 可自动重试一次。
- 新增 HaryAI、Sidehop 和 Voight 三个内置 OpenAI 兼容服务商，默认均不启用。
- 新增可选的 MCPEmails 和 Studio Router MCP 预设。登录 MCPEmails 时请核对邮箱权限。Studio Router 生成图片、视频和音频会消耗预付额度。更新了 loopling 的收费说明。
- 修复 MCP 反复刷新登录令牌的问题，修复对话搜索无法匹配引号或反斜杠的问题。
- 修复原生 MCP 在 OAuth 令牌被拒绝后反复要求登录的问题。DeepChat 现在只会刷新被拒绝的授权一次，在会话间共享新令牌，并且不会重放失败的工具调用。
- 读取附件时保留嵌套代码块以及 OpenDocument 的缩进和连续空格，并能识别以分号分隔的 CSV 文件。
- 飞书现在能读取富文本和图片，显示被提及者的姓名，并限制流式回复的编辑次数。
- Discord、飞书、QQ 和微信 iLink 不再因等待回复超过 5 分钟而超时。QQ 最多等待 55 分钟，包括排队时间。Discord、飞书和 Telegram 分段发送长回复时会保留代码块格式，Discord 也不再会把 emoji 拆到两条消息中。
- 修复从 Windows 路径导入技能时名称提取错误、Shell 环境信息截断和进程输出中 UTF-8 字符乱码的问题。
- 修复 JSON 损坏导致的旧对话导出、知识库文件列表加载或定时任务投递记录查询失败。修复链接和文件名百分号编码异常导致的跳转或设置导入失败。
- 修复 Windows ARM64 上使用 NSIS 安装程序安装失败的问题，并更新运行时依赖。

## v1.2.1-beta.9 (2026-12-27)
- Added DropRouter as a built-in OpenAI-compatible provider with API-key authentication and chat-only model discovery; it is disabled by default.
- Added the optional HypePaper MCP preset for searching machine learning papers, code, and citations with browser sign-in. It is listed but disabled by default.
- Fixed `deepchat://start` links so ordinary words such as `one`, `only`, and `phone` are preserved while inline event-handler filtering remains active.
- Translated Brazilian Portuguese chat, ACP agent, tool, sidebar, device sync, and cloud backup text.
- 新增 DropRouter 内置 OpenAI 兼容服务商，支持 API Key 认证与聊天模型发现；默认禁用。
- MCP 中心新增可选的 HypePaper 预设，用于检索机器学习论文、代码和引用，支持浏览器登录；默认列出但保持禁用。
- 修复 `deepchat://start` 链接，保留 `one`、`only`、`phone` 等普通词语，同时继续过滤内联事件处理器。
- 翻译巴西葡萄牙语的聊天、ACP Agent、工具、侧边栏、设备同步和云备份文本。

## v1.2.1-beta.8 (2026-12-26)
- Added Scenepond as a built-in OpenAI-compatible provider with API-key authentication and model discovery.
- Added the optional loopling MCP preset for AI video clips and short films with browser sign-in. It is listed but disabled by default.
- Fixed importing skills from other AI coding assistants to keep the frontmatter description when `SKILL.md` starts with a UTF-8 BOM or uses CRLF line endings.
- Fixed model and session token limits so a missing output limit is derived from the context window and capped at 32000, while explicit limits and in-progress edits survive model refreshes.
- Workspace previews render sanitized SVGs as images, block paths matching sensitive-file rules and use the closest matching workspace root.
- Remote text replies now require ALLOW or DENY followed by the request code. Telegram confirms a button response only after it is accepted and continues sending results if the original prompt was deleted.
- Workspace Git status and diffs disable hooks and external diff drivers, ignore submodule changes and skip repositories with locally configured clean or process filters. Windows can now find executables in UNC directories on PATH.
- Memory recall now uses the latest processed user input on the current branch. Scheduler wake-ups, background notifications, unprocessed drafts and copied parent history no longer replace it. DeepChat rechecks plugin permissions before reusing context and verifies imported history with a bounded cache for source metadata.
- 新增 Scenepond 内置 OpenAI 兼容服务商，支持 API Key 认证与模型发现。
- MCP 中心新增可选的 loopling 预设，用于生成 AI 视频片段和短片，支持浏览器登录，默认列出但保持禁用。
- 修复从其他 AI 编程助手导入技能时的描述读取，`SKILL.md` 以 UTF-8 BOM 开头或使用 CRLF 换行时仍能读取 frontmatter 描述。
- 修复模型与会话的令牌上限处理，缺少输出上限时从上下文窗口推算并封顶 32000，模型刷新时保留显式设置和正在编辑的数值。
- 工作区预览以图片方式显示清理后的 SVG，拦截命中敏感文件规则的路径，并使用最具体的工作区根目录。
- 远程文字审批时，请在 ALLOW 或 DENY 后附上请求中的确认码。Telegram 会在按钮回复被接受后才显示确认，原提示消息被删除也不会中断后续结果的发送。
- 工作区 Git 状态和差异检查会禁用钩子和外部差异驱动，忽略子模块改动，并跳过在仓库或工作树中配置了 clean 或 process 过滤器的仓库。Windows 现在可在 PATH 中的 UNC 目录查找可执行文件。
- 记忆检索现在使用当前分支最近一次已处理的用户输入。调度器唤醒消息、后台通知、尚未处理的草稿和从父会话复制的历史不再取代它。DeepChat 会在复用上下文前重新核验插件权限，校验导入历史的完整性，并限制来源信息的缓存大小。

## v1.2.1-beta.7 (2026-12-26)
- Added Roam Virtual Office and Postey MCP presets with browser sign-in. Both are listed but disabled by default.
- Added Ainestra Cloud and Xindu OpenAI-compatible providers with model discovery, plus the opt-in dory2-metal local provider for Apple silicon.
- Hardened OpenAI-compatible provider discovery with endpoint filtering, clearer errors, URL normalization, timeout diagnostics, cache preservation, and cross-origin credential safety; corrected TokenFlux's default service address.
- Kept DeepChat product context anchored across tool steps and turns so Responses prefix caching can be reused while memory remains authoritative on every request.
- Fixed permission and memory JSON parsing when model replies contain surrounding prose, code fences, or unrelated braces; ambiguous decisions still ask the user.
- Fixed MCP and provider install deeplinks to preserve raw `+` characters in Base64 payloads.
- MCP 中心新增 Roam Virtual Office 与 Postey 预设，支持浏览器登录；两者默认列出但保持禁用。
- 新增 Ainestra Cloud 与 Xindu OpenAI 兼容服务商，支持模型发现，并新增适用于 Apple Silicon 的可选 dory2-metal 本地服务商。
- 强化 OpenAI 兼容服务商的模型发现、错误诊断、URL 规范化、超时与缓存处理，并防止跨源重定向泄露认证信息；修正 TokenFlux 默认服务地址。
- 将 DeepChat 产品上下文固定在工具步骤与轮次之间，保持 Responses 前缀可缓存，同时确保记忆在每次请求中实时生效。
- 修复模型回复包含说明文字、代码围栏或其他花括号时，权限与记忆 JSON 解析失败的问题；歧义决策仍会请求用户确认。
- 修复 MCP 与服务商安装链接，保留 Base64 载荷中未转义的 `+` 字符。

## v1.2.1-beta.6 (2026-12-25)
- Added Guts Verse as a built-in OpenAI-compatible provider with API-key verification and a curated model catalog; it is disabled by default.
- Added optional FeedMCP, Taskade, and QuestionPunk MCP presets with browser sign-in. All are listed but disabled by default.
- Updated the MakersMCP preset to 0.2.12.
- Improved startup performance and idle resource usage by deferring background services and lazy-loading heavy native dependencies.
- Fixed streamable HTTP MCP install links so they open the correct server configuration and preserve authentication headers without exposing them in logs.
- Fixed RTF text extraction to honor the document code page, including Chinese, Cyrillic, Japanese, and Korean content.
- Fixed file previews so Excel cell line breaks and tabs stay within one row, and CSV/TSV cells containing pipes do not corrupt Markdown tables.
- Fixed Git diffs when the workspace is a subfolder of a repository.
- Fixed Enter handling during IME composition in command inputs.
- Fixed the skill editor to accept UTF-8 BOMs without duplicating frontmatter.
- Fixed Brave local search rate limiting so location results and fallback searches complete reliably.
- Fixed model search inputs to receive focus when their popovers open.
- Fixed Feishu replies to preserve image syntax inside code blocks.
- Fixed Telegram replies to render indented and longer code fences correctly.
- Fixed Reset Configuration to report shell-file deletion failures with Retry/Quit instead of restarting as if the reset succeeded.
- 新增 Guts Verse 内置 OpenAI 兼容服务商，支持 API Key 验证与精选模型目录；默认禁用。
- MCP 中心新增可选的 FeedMCP、Taskade 与 QuestionPunk 预设，支持浏览器登录；三者默认列出但保持禁用。
- 将 MakersMCP 预设更新至 0.2.12。
- 通过延后后台服务启动并按需加载重型原生依赖，提升启动性能并降低空闲资源占用。
- 修复流式 HTTP MCP 安装链接，确保打开正确的服务器配置并保留认证请求头，同时避免在日志中暴露敏感信息。
- 修复 RTF 文本提取，正确遵循文档代码页，支持中文、西里尔文、日文和韩文内容。
- 修复文件预览：Excel 单元格换行与制表符不再破坏单行记录，CSV/TSV 单元格中的竖线不再损坏 Markdown 表格。
- 修复工作区位于仓库子目录时 Git 差异无法显示的问题。
- 修复命令输入框在输入法组合期间误处理 Enter 键的问题。
- 修复技能编辑器对 UTF-8 BOM 的处理，避免重复写入 frontmatter。
- 修复 Brave 本地搜索限流问题，使位置结果与回退搜索能够可靠完成。
- 修复模型搜索弹窗打开时输入框未自动获得焦点的问题。
- 修复飞书回复，避免代码块中的图片语法被破坏。
- 修复 Telegram 回复，正确渲染缩进及更长的代码围栏。
- 修复“重置配置”在 Shell 文件删除失败时仍按成功重启的问题；现在会提供重试或退出选项。

## v1.2.1-beta.5 (2026-12-23)
- Added Fluence as a built-in OpenAI-compatible provider with API-key authentication and chat model discovery.
- Added BeatAPI as a built-in OpenAI-compatible provider with API-key authentication and model discovery.
- Added optional claude-mem and Magic Hour MCP presets. Both are listed but disabled by default.
- Updated the MakersMCP preset to 0.2.10 with security fixes and migrated stock configurations from earlier preset versions while preserving custom commands.
- Fixed stdio MCP connections when the server configuration omits `args` or provides a non-array value.
- Fixed MiniMax adaptive thinking so free M3 gateway models do not enable it, while M4-Highspeed keeps the intended fallback behavior.
- Fixed the expanded sidebar so the collapse tooltip no longer blocks Settings, and button focus remains stable when tooltips change.
- Fixed conversation search to treat `%`, `_`, and `\` literally instead of SQL wildcards.
- Fixed Enter handling during IME composition in Settings search and custom chat answers.
- Fixed Telegram Markdown links so emphasis and balanced parentheses in URLs do not corrupt the target.
- Fixed Nowledge Mem connection verification to inspect paginated MCP tool listings before rejecting a valid context tool.
- 新增 Fluence 内置 OpenAI 兼容服务商，支持 API Key 认证与聊天模型发现。
- 新增 BeatAPI 内置 OpenAI 兼容服务商，支持 API Key 认证与模型发现。
- MCP 中心新增可选的 claude-mem 与 Magic Hour 预设；两者默认列出但保持禁用。
- 将 MakersMCP 预设更新至 0.2.10，包含安全修复，并将早期预设版本的默认配置迁移到新版，同时保留自定义命令。
- 修复 stdio MCP 服务器配置省略 `args` 或提供非数组值时连接失败的问题。
- 修复 MiniMax 自适应思考策略：免费 M3 网关模型不再启用该策略，M4-Highspeed 保留预期的回退行为。
- 修复展开侧边栏时折叠提示遮挡设置按钮的问题，并确保提示变化时按钮焦点保持稳定。
- 修复会话搜索，使 `%`、`_` 和 `\` 按字面匹配，而不再作为 SQL 通配符。
- 修复设置搜索与自定义聊天回答在输入法组合期间误处理 Enter 键的问题。
- 修复 Telegram Markdown 链接，避免强调格式和 URL 中的平衡括号破坏目标地址。
- 修复 Nowledge Mem 连接验证，检查分页 MCP 工具列表后再判断上下文工具是否可用。

## v1.2.1-beta.4 (2026-12-22)
- Added the optional MakersMCP preset to MCP Center for local maker kits. It is listed but disabled by default.
- Fixed Word document pagination so top-level headings stay with their sections and start on the correct page when introductory text appears first.
- Fixed text, code, and CSV files encoded as UTF-16 with a byte order mark so knowledge-base indexing and workspace previews read them correctly.
- MCP 中心新增可选的 MakersMCP 预设，用于本地创作工具套件；默认列出但保持禁用。
- 修复 Word 文档分页，使正文前有引导文字时，顶层标题仍与所属章节保持在一起并从正确的页面开始。
- 修复带字节顺序标记的 UTF-16 文本、代码和 CSV 文件读取，确保知识库索引与工作区预览显示正确内容。

## v1.2.1-beta.3 (2026-12-21)
- Fixed an upgrade issue where an old cache could hide the default settings for models such as GPT-6.3 Astra. DeepChat now uses the newer model catalog even when offline.
- Fixed New API Chat and Responses requests when the gateway URL omits `/v1`. DeepChat preserves the configured hostname and proxy path.
- Custom New API providers now require a gateway address for model discovery, Chat, and Responses. Leaving it blank no longer sends requests to the public New API host.
- 修复升级后旧缓存导致 GPT-6.3 Astra 等模型缺少默认配置的问题。即使离线，DeepChat 也会使用较新的模型库。
- 修复 New API 网关地址未填写 `/v1` 时 Chat 和 Responses 请求可能失败的问题，并保留原有主机名和代理路径。
- 自定义 New API 服务商在获取模型列表、使用 Chat 或 Responses 时必须指定网关地址。地址留空时，不再向 New API 公共站点发送请求。

## v1.2.1-beta.2 (2026-12-21)
- Added WSL as an explicit shell for built-in agent commands on Windows, including default-distribution checks, workspace path translation, and shell-scoped “Allow for Session” approvals.
- Added Freefall macOS permission checks, a guided setup window, and clearer runtime test feedback.
- Stabilized Freefall motion sampling when input checks run near their timing budget.
- Added the optional TranscriptFetch MCP preset for video transcripts and search.
- Added Scrokroad as a built-in OpenAI-compatible provider with API-key authentication and model discovery.
- Fixed FastGPT knowledge search results to include answers alongside questions.
- Fixed ACP sessions so refused prompts are not replayed and block later queued messages.
- Fixed ACP session restoration so replayed history is not appended to a new reply.
- Fixed session history search to treat `%`, `_`, and `\` literally instead of as SQL wildcards.
- Fixed Spotlight history search to find substring matches alongside FTS results and show matching messages.
- Fixed Nowledge Mem exports to preserve a temperature of `0`.
- Added pagination for Anthropic and Gemini remote model listings so later pages are not dropped.
- Fixed provider renaming so Enter and Escape during IME composition do not save or cancel the edit.
- Added MCP tool, prompt, and resource pagination via `nextCursor`.
- Fixed PowerPoint knowledge-base extraction to follow slide and paragraph order.
- Fixed OpenDocument knowledge-base extraction to preserve document, list, and table order.
- Fixed workspace Git status and diff output to display non-ASCII file names correctly.
- 新增 Windows 内置 Agent 命令的 WSL Shell 选项，支持默认发行版检查、工作区路径转换，以及限定于当前 Shell 的“允许本会话使用”审批。
- 新增 Freefall macOS 权限检查、引导设置窗口和更清晰的运行时测试反馈。
- 提升 Freefall 运动采样的稳定性，避免输入检查接近时间预算时采样不足。
- MCP 中心新增可选的 TranscriptFetch 预设，用于视频转录文本与搜索。
- 新增 Scrokroad 内置 OpenAI 兼容服务商，支持 API Key 认证与模型发现。
- 修复 FastGPT 知识搜索结果，使其同时返回问题和答案。
- 修复 ACP 会话，避免被拒绝的提示词被重复发送并阻塞后续排队消息。
- 修复 ACP 会话恢复，避免恢复时回放的历史被追加到新回复中。
- 修复会话历史搜索，使 `%`、`_` 和 `\` 按字面匹配，而不再作为 SQL 通配符。
- 修复 Spotlight 历史搜索，使其在 FTS 结果之外查找子串匹配并展示命中的消息。
- 修复 Nowledge Mem 导出，保留值为 `0` 的 temperature。
- 为 Anthropic 和 Gemini 远端模型列表增加分页，避免遗漏后续页面的模型。
- 修复服务商重命名，避免输入法组合期间的 Enter 和 Escape 保存或取消编辑。
- 为 MCP 工具、提示词和资源列表增加 `nextCursor` 分页支持。
- 修复 PowerPoint 知识库提取，使其遵循幻灯片和段落顺序。
- 修复 OpenDocument 知识库提取，保留正文、列表和表格顺序。
- 修复工作区 Git 状态与差异输出，正确显示非 ASCII 文件名。

## v1.2.1-beta.1 (2026-12-19)
- Added Freefall as the official macOS Computer Use plugin for macOS 14 and later on Apple Silicon and Intel, with window observation, visual input feedback, and screenshot results for vision-capable models. CUA remains available on Windows and Linux.
- Added built-in HopBase, Hopscotch, and Kunavo provider presets with API-key authentication and chat model discovery, and renamed the UberLLM preset to MartLLM while preserving existing provider configurations.
- Added the optional TestMu Embody MCP server preset for leasing real and virtual devices through browser OAuth.
- Fixed beta update discovery so unpublished GitHub draft releases no longer prevent checks from finding the latest published prerelease.
- Fixed Dim and ACP retries to validate the model and prepare the session before replacing history, preserving the original exchange when a retry cannot start.
- Fixed bulk conversation moves and deletions to respect sessions that changed during the operation, and removed ACP turn records when their conversation is permanently deleted.
- Fixed MCP settings so an intentionally empty server list stays empty, custom servers named after retired presets are preserved, and MCP Router installs cannot overwrite an existing server with the same name.
- Fixed knowledge-base text chunking to keep emoji, combining marks, and other grapheme clusters intact.
- Fixed CSV and TSV previews to handle quoted delimiters, escaped quotes, multiline cells, and UTF-8 BOMs, and rewrote RTF extraction to handle nested formatting, control words, and metadata groups.
- 新增 Freefall 作为 macOS Computer Use 官方插件，支持 macOS 14 及以上版本，可在 Apple Silicon 和 Intel 上观察窗口、提供可视化输入反馈，并向支持视觉的模型返回截图结果。Windows 和 Linux 继续使用 CUA。
- 新增 HopBase、Hopscotch 和 Kunavo 内置服务商预设，支持 API Key 认证与聊天模型发现；将 UberLLM 预设更名为 MartLLM，同时保留已有服务商配置。
- MCP 中心新增可选的 TestMu Embody 服务预设，可通过浏览器 OAuth 租用真实或虚拟设备。
- 修复 Beta 更新发现逻辑，避免未发布的 GitHub Draft 阻止更新检查找到最新的已发布预发布版本。
- 修复 Dim 与 ACP 重试流程，在替换历史前验证模型并准备会话；重试无法启动时保留原始问答。
- 修复批量移动和删除会话时忽略操作期间已变化的会话，并在永久删除会话时清理对应的 ACP 轮次记录。
- 修复 MCP 设置：用户主动清空的服务列表保持为空；保留与已下架预设同名的自定义服务；防止 MCP Router 安装覆盖同名服务。
- 修复知识库文本分块，避免拆分 Emoji、组合标记和其他字素簇。
- 修复 CSV 与 TSV 预览对引号内分隔符、转义引号、多行单元格和 UTF-8 BOM 的处理；重写 RTF 文本提取以正确处理嵌套格式、控制字和元数据组。

## v1.2.0 (2026-12-15)
- Refreshed the desktop interface with the affectUI Clean visual language, and aligned the settings window with the main window. Added Arabic (ar-SA) as a right-to-left interface language and improved Korean translations.
- Added built-in providers: AssetFeed, Heabsy, XiuAI, Airub, Amux AI, Brocoding, API Store, Cysuo, GenMagic, Inference.net, Impact Relay, RuAPI, TopxAI, bf16.ai, and Lunomi. Refreshed the bundled model catalog.
- Added MCP Center presets for Perplexity, TinyFish, Yir, LogBrew, WebRouter, Revenue Scout, SearchApi, and Eventtia, with browser OAuth sign-in where supported.
- Added WebDAV as a cloud backup destination, and chat export to Obsidian vaults.
- Added opt-in retrieval options for embeddings.
- Chat shows context compaction activity and its outcome. Retrying a reply now clears the old reply as soon as the retry starts. Vision chats recover from provider image-count limits by trimming older images and retrying.
- Applied model-specific temperature and top-P policies across chat, auxiliary, and transcription requests, and unified Anthropic and MiniMax thinking policies.
- Improved reliability for long sessions by paging large histories and fragmenting oversized native bridge frames. Fixed scheduled jobs to keep pinned agent snapshots and catch up overdue run-once jobs.
- Prevented YoBrowser agent commands from stalling, fixed Vertex AI and LM Studio connection checks, and made repair backups include rows held in SQLite WAL files.
- Hardened floating, plugin-settings, and splash windows to fail closed without Electron context isolation, and prevented toolchain cleanup from deleting runtimes referenced through custom symlinks.
- Removed the withdrawn Agoragentic ACP registry entry.
- 桌面界面改用 affectUI Clean 视觉语言，设置窗口与主窗口保持一致。新增阿拉伯语（ar-SA）从右到左界面语言，并改进韩语翻译。
- 新增内置服务商：AssetFeed、Heabsy、XiuAI、Airub、Amux AI、Brocoding、API Store、Cysuo、GenMagic、Inference.net、Impact Relay、RuAPI、TopxAI、bf16.ai 和 Lunomi，并刷新内置模型目录。
- MCP 中心新增 Perplexity、TinyFish、Yir、LogBrew、WebRouter、Revenue Scout、SearchApi 和 Eventtia 预设，支持的服务可通过浏览器 OAuth 登录。
- 新增 WebDAV 云备份目标，以及将会话导出到 Obsidian 知识库的功能。
- 嵌入模型新增可选择开启的检索选项。
- 对话现在会显示上下文压缩活动及其结果；重试回复时会立即清除旧回复；视觉对话遇到服务商图片数量限制时，会移除较旧图片并重试。
- 在聊天、辅助模型和转写请求中应用模型专属的 temperature 与 top-P 策略，并统一 Anthropic 与 MiniMax 的 thinking 策略。
- 通过分页加载大型会话历史并拆分超大原生桥接帧，提升长会话可靠性。修复定时任务丢失固定 Agent 快照、逾期的一次性任务不补跑的问题。
- 避免 YoBrowser Agent 命令卡死，修复 Vertex AI 与 LM Studio 的连接检查，修复备份现在会包含保存在 SQLite WAL 文件中的数据行。
- 加强悬浮窗、插件设置窗口和启动窗口的安全边界，在 Electron 上下文隔离不可用时默认拒绝暴露 API；防止工具链清理删除通过自定义符号链接引用的运行时。
- 移除已下架的 Agoragentic ACP 注册项。

## v1.2.0-beta.8 (2026-12-15)
- Added Heabsy as a built-in OpenAI-compatible provider with chat model discovery and custom proxy support.
- Added optional Revenue Scout, SearchApi, and Eventtia MCP server presets with browser OAuth support.
- Refreshed the bundled provider and model catalog, including GPT-6.3 Astra, and improved ChatGPT account model metadata, reasoning levels, and native model-selection guidance.
- Unified Anthropic and MiniMax thinking policies across adaptive thinking, reasoning effort, and token budgets.
- Made Amux AI use a consistent default gateway across setup, model discovery, usage checks, and native connections.
- Fixed Dim native event history catch-up and fragmented large-frame handling to improve reliability for long sessions.
- Updated markstream-vue and stream-diffs to refresh Markdown streaming and diff rendering.
- 新增 Heabsy 内置 OpenAI 兼容服务商，支持聊天模型发现与自定义代理地址。
- MCP 中心新增可选的 Revenue Scout、SearchApi 和 Eventtia 服务预设，支持浏览器 OAuth 登录。
- 刷新内置服务商与模型目录（含 GPT-6.3 Astra），完善 ChatGPT 账号模型描述、上下文窗口、推理级别及原生 Agent 的模型选择指引。
- 统一 Anthropic 与 MiniMax 的 thinking 策略，正确应用自适应思考、推理强度和 Token 预算。
- 统一 Amux AI 在配置、模型发现、用量检查与原生连接中的默认网关地址。
- 修复 Dim 原生事件历史补读与大型分片帧处理，提升长会话可靠性。
- 更新 markstream-vue 与 stream-diffs，刷新 Markdown 流式渲染与 diff 渲染。

## v1.2.0-beta.7 (2026-12-14)
- Completed Korean translations for cloud backup and Device sync screens, including pairing, sharing consent, sync status, and errors.
- Fixed Kimi K3/K3.1 request policies to omit unsupported temperature and top-P parameters across built-in and gateway providers, including audio transcription requests.
- 补全韩语云备份与设备同步界面的翻译，包括配对、共享授权、同步状态和错误提示。
- 修复 Kimi K3/K3.1 请求策略，在内置及网关服务商中省略不支持的 temperature 与 top-P 参数，并覆盖音频转写请求。

## v1.2.0-beta.6 (2026-12-13)
- Added XiuAI as a built-in OpenAI-compatible provider with chat model discovery and custom proxy support.
- Preserved the first terminal Dim reader error so repeated waits report the original failure instead of a generic projection error.
- 新增 XiuAI 内置 OpenAI 兼容服务商，支持聊天模型发现与自定义代理地址。
- 保留 Dim reader 的首个终止错误，重复等待时会报告原始故障，而不再是通用的投影错误。

## v1.2.0-beta.5 (2026-12-12)
- Added Airub as a built-in OpenAI-compatible provider with chat model discovery.
- Added an optional TinyFish MCP server preset for web search, page reading, and browser automation with OAuth sign-in.
- Added chat export to Obsidian vaults with remembered destinations and collision-safe Markdown filenames.
- Restored LM Studio connections without an API key while retaining bearer authentication when a key is configured.
- Fixed scheduled jobs to preserve pinned agent snapshots and catch up overdue run-once jobs after startup or resume.
- Prevented toolchain cleanup from deleting managed runtimes referenced through custom symlinks.
- 新增 Airub 内置 OpenAI 兼容服务商，支持聊天模型发现。
- MCP 中心新增可选的 TinyFish 服务预设，支持通过浏览器 OAuth 登录后进行网页搜索、页面读取和浏览器自动化。
- 新增将会话导出到 Obsidian 知识库的功能，可记住目标文件夹，并为 Markdown 文件生成不覆盖已有笔记的安全文件名。
- 恢复无 API Key 的 LM Studio 连接，同时在配置密钥时保留 Bearer 认证。
- 修复定时任务在启动或恢复后丢失固定 Agent 快照、以及逾期的一次性任务不执行补跑的问题。
- 防止工具链清理删除通过自定义符号链接引用的托管运行时。

## v1.2.0-beta.4 (2026-12-10)
- Applied model-specific temperature and top-P policies across chat, completion, auxiliary, and transcription requests, with clearer provider error details.
- 在聊天、补全、辅助模型和转写请求中应用模型专属的 temperature 与 top-P 策略，并保留更清晰的供应商错误详情。

## v1.2.0-beta.3 (2026-12-10)
- Added Inference.net, Impact Relay, RuAPI, TopxAI, bf16.ai, and Lunomi as built-in providers.
- Added WebDAV as a cloud backup destination with connection testing, upload, and restore on another installation.
- Added an optional Yir MCP server preset for image, video, and audio generation with browser OAuth sign-in.
- Vision chats now recover from provider image-count limits by trimming older images, compacting context, and retrying eligible requests before output begins.
- Large multimodal and tool-heavy histories now use bounded pages and compact desktop event notices to stay below native bridge frame limits.
- Improved Ollama endpoint normalization and kept MiniMax-M4 thinking adaptive when reasoning metadata is unavailable.
- Aligned the settings window shell, page layouts, controls, spacing, and focus behavior with the main window.
- Transparent images now use a white background for thumbnails and model inputs, and MCP prompt template values preserve literal `$` sequences.
- Repair backups now include committed rows still held in SQLite WAL files.
- 新增 Inference.net、Impact Relay、RuAPI、TopxAI、bf16.ai 和 Lunomi 内置服务商。
- 新增 WebDAV 云备份目标，支持连接测试、上传备份，以及在另一台安装中拉取恢复。
- MCP 中心新增可选的 Yir 服务预设，支持通过浏览器 OAuth 登录后生成图片、视频和音频。
- 视觉对话遇到服务商图片数量限制时，现在会移除较旧图片、压缩上下文，并在尚未开始输出时重试符合条件的请求。
- 大型多模态和工具密集型会话历史改用有大小上限的分页及精简桌面事件通知，避免超过原生桥接帧限制。
- 改进 Ollama 端点规范化，并在缺少推理元数据时保持 MiniMax-M4 的自适应思考模式。
- 设置窗口的外框、页面布局、控件、间距和焦点行为现已与主窗口保持一致。
- 透明图片在缩略图和模型输入中改用白色背景，MCP 提示词模板值会原样保留 `$` 序列。
- 修复备份现在会包含仍保存在 SQLite WAL 文件中的已提交数据行。

## v1.2.0-beta.2 (2026-12-08)
- Added Amux AI and Brocoding as built-in providers. Amux AI supports chat and embedding model discovery and validates API keys through its usage endpoint.
- Added a Perplexity MCP server preset with search, page reading, reasoning, and research tools. WebRouter now has localized display text and can be found through MCP Center search.
- Chat now shows compaction activity with its outcome, a readable summary when available, and error details for failed compactions.
- Prevented YoBrowser agent commands from stalling indefinitely by adding command timeouts, JavaScript dialog handling, and recovery for hidden browser sessions.
- Fixed Vertex AI connection checks for service accounts and regional endpoints, and updated the model used by API-key checks.
- Improved Korean interface translations and reduced unnecessary chat list rendering and plain-text search work.
- Hardened floating, plugin-settings, and splash windows to fail closed when Electron context isolation is unavailable.
- 新增 Amux AI 和 Brocoding 内置服务商。Amux AI 支持发现聊天与嵌入模型，并通过用量接口验证 API 密钥。
- MCP 中心新增 Perplexity 服务预设，提供搜索、网页读取、推理和研究工具。WebRouter 现在显示本地化名称与说明，并可通过 MCP 中心搜索找到。
- 对话现在会显示上下文压缩活动及其结果，在可用时展示易读摘要，并在压缩失败时显示错误详情。
- 为 YoBrowser Agent 命令增加超时、JavaScript 对话框处理和隐藏浏览器会话恢复，避免命令无限期卡住。
- 修复 Vertex AI 使用服务账号和区域端点时的连接检查，并更新 API 密钥检查所用的模型。
- 改进韩语界面翻译，减少聊天列表渲染和普通文本搜索中的不必要开销。
- 加强悬浮窗、插件设置窗口和启动窗口的安全边界，在 Electron 上下文隔离不可用时默认拒绝暴露 API。

## v1.2.0-beta.1 (2026-12-05)
- Refreshed the desktop interface with the affectUI Clean visual language: solid primary actions, thin-bordered cards and inputs, compact tool call summaries, and a single approval panel. Light, dark, and system themes, keyboard focus, narrow windows, and large type were re-checked.
- Added Arabic (ar-SA) as a right-to-left interface language, including native menus and database migration prompts.
- Added API Store, Cysuo, and GenMagic as built-in providers. API Store lists only chat models and keeps the catalog's context and output limits.
- Added LogBrew error monitoring and WebRouter search presets in MCP Center. WebRouter runs locally with uvx and needs no API key; LogBrew signs in through the browser for read-only access.
- Fixed tool schemas that combine constraints with `allOf`, including Gemini intersection schemas, so tools keep their declared parameters.
- 桌面界面改用 affectUI Clean 视觉语言：实心主操作、带细边框的卡片与输入框、紧凑的工具调用摘要，以及统一的审批面板。已重新核对浅色、深色和跟随系统主题，以及键盘焦点、窄窗口和大字号。
- 新增阿拉伯语（ar-SA）界面语言，支持从右到左显示，包含原生菜单和数据库迁移提示。
- 新增 API Store、Cysuo 和 GenMagic 内置服务商。API Store 只列出聊天模型，并保留目录中的上下文和输出上限。
- MCP 中心新增 LogBrew 错误监控和 WebRouter 搜索预设。WebRouter 通过 uvx 在本地运行，无需 API 密钥；LogBrew 通过浏览器登录，默认只读访问。
- 修复使用 `allOf` 组合约束的工具 schema（包括 Gemini 的交叉类型 schema），工具会保留声明的参数。

## v1.1.5 (2026-12-04)
- **Database migration.** DeepChat now uses an unencrypted local SQLite database. After conversion, chat history and any provider API keys stored in that database are readable on disk and in new sync backups. You can quit at the migration prompt to keep the database encrypted. If you continue, DeepChat keeps the original encrypted database as a recovery copy.
- The built-in Agent now runs on the Rust-based Dim runtime. Tool activity appears at the end of the conversation, approval decisions are retained, and you can answer a pending question after reopening a chat. Each chat also has its own terminal in the side panel.
- Fixed a Code Mode stall that could delay tool events and prevent cancelling a running program.
- Fixed an issue on Windows where an idle Agent host could prevent the Agent from starting after DeepChat exited unexpectedly.
- Scheduled jobs can reuse an existing chat. MCP server switches are independent for each Agent, and up to 128 memory directives can be active.
- Added Sign in with ChatGPT and built-in providers AIGROW, Atlara, Infer, JembatanAI, Lazu, LLMTR, Morse, onomeo, Rapid-MLX, Straitly, Synap, TeamoRouter, UncensoredLabs, and WorldRouter. Infer lists GPT text routes with tool support. Lazu accepts model-scoped keys. Updated Anthropic and Gemini connection checks.
- Added optional Context.dev and SpecStream search tools and the Tapline web data service in MCP Center. Context.dev returns citable excerpts and distinguishes exhausted credits from rate limits.
- Failed message submissions now show an error, and you can retry a failed first message. Search matches the text displayed in chat. Markdown exports preserve nested code fences, and Nowledge Mem exports retain token counts.
- Opening a linked local file outside your registered workspaces requires selecting it in the system file picker. Chat image downloads check redirects before accessing a remote address. Fixed credential redaction in GitHub Copilot sign-in errors and strengthened remote pairing codes.
- Added Debian packages for Linux x64 and ARM64 that support older glibc versions. Some optional features still require newer system libraries.
- **数据库迁移。** DeepChat 改用未加密的本地 SQLite 数据库。转换后，聊天记录和保存在该数据库中的服务商 API 密钥，在磁盘和新建的同步备份中均可明文读取。你可以在迁移提示中选择退出，保留数据库的加密状态。选择继续后，DeepChat 会保留原加密数据库作为恢复副本。
- 内置 Agent 改用 Rust 实现的 Dim 运行时。工具活动显示在对话末尾，工具审批决定会保留，重新打开会话后可以继续回答待处理的问题。每个会话都可在侧栏打开独立终端。
- 修复 Code Mode 运行时可能收不到工具事件、无法及时取消任务的问题。
- 修复 Windows 上 DeepChat 意外退出后，残留的空闲宿主进程可能导致 Agent 无法再次启动的问题。
- 定时任务可以复用已有会话。每个 Agent 可独立开关 MCP 服务，同时生效的记忆指令上限提高到 128 条。
- 支持使用 ChatGPT 账号登录，新增 AIGROW、Atlara、Infer、JembatanAI、Lazu、LLMTR、Morse、onomeo、Rapid-MLX、Straitly、Synap、TeamoRouter、UncensoredLabs 和 WorldRouter 内置服务商。Infer 提供支持工具调用的 GPT 文本模型，Lazu 支持限定模型范围的密钥。更新了 Anthropic 和 Gemini 的连接检查。
- MCP 中心新增可选的 Context.dev、SpecStream 搜索工具和 Tapline 网页数据服务。Context.dev 返回可引用的网页摘录，并分别提示余额耗尽和请求限流。
- 消息发送失败时会显示错误，首条消息发送失败后可以重试。搜索与聊天中显示的文本一致。Markdown 导出保留嵌套代码围栏，导出到 Nowledge Mem 时保留 token 用量。
- 打开指向已注册工作区之外的本地文件链接时，需在系统文件选择器中选中该文件。下载聊天中的远程图片时会检查重定向地址。修复 GitHub Copilot 登录错误信息中的凭据遮盖问题，并加强远程配对码的随机性。
- 新增兼容较旧 glibc 版本的 Linux x64 和 ARM64 Debian 安装包。部分可选功能仍需较新的系统库。

## v1.1.5-beta.3 (2026-11-30)
- Added Synap as a built-in model provider.
- Opening a Markdown link to a local file outside your registered workspaces now requires selecting that file in the system file picker. Copying or saving remote images from chat now checks that the download stays on the public network.
- GitHub Copilot sign-in errors now redact credentials that appear in URL-encoded form. Updated dependencies with security fixes.
- 新增内置模型服务商 Synap。
- 打开指向已注册工作区之外的本地文件的 Markdown 链接时，需在系统文件选择器中选中该文件。复制或保存聊天中的远程图片时，会检查下载请求及重定向是否均指向公网。
- GitHub Copilot 登录错误信息现在会遮盖经过 URL 编码的凭据。更新依赖以修复安全问题。

## v1.1.5-beta.2 (2026-11-29)
- Scheduled jobs can reuse an existing chat session instead of starting a new one for each run.
- Added Debian packages for Linux x64 and ARM64 with support for older glibc versions. Some optional features still require newer system libraries.
- Added JembatanAI, LLMTR, Rapid-MLX, and Straitly providers and a SpecStream MCP search preset. Increased the active memory directive limit to 128.
- Chat now shows when a message could not be sent and lets you retry a failed first message. Fixed lost tool approval decisions and made MCP server switches independent per agent.
- Chat search now matches the text displayed in the conversation. Markdown exports preserve nested code fences, and start links preserve literal percent signs.
- Fixed link escaping in Telegram replies and preserved dollar signs in Feishu code blocks. Remote pairing codes now use cryptographically secure randomness.
- 定时任务可复用已有会话，无需每次运行都创建新会话。
- 新增 Linux x64 和 ARM64 的 Debian 安装包，兼容较旧版本的 glibc；部分可选功能仍需较新的系统库。
- 新增 JembatanAI、LLMTR、Rapid-MLX、Straitly 服务商和 SpecStream MCP 搜索预设。生效的记忆指令上限提高到 128 条。
- 消息发送失败时会显示提示，首条消息发送失败后可以重试。修复工具审批决定丢失的问题，各 Agent 的 MCP 服务开关现在相互独立。
- 会话搜索与聊天中显示的文本一致。Markdown 导出保留嵌套代码围栏，启动链接保留原始百分号。
- 修复 Telegram 回复中的链接转义，保留飞书代码块中的美元符号。远程配对码改用密码学安全的随机数生成。

## v1.1.5-beta.1 (2026-11-25)
- Retired SQLite database encryption. The migration notice explains how the change affects chat history, stored provider API keys, and new backups. Users can quit before conversion. DeepChat keeps the original encrypted database as a recovery copy.
- The built-in Agent now runs on the Rust-based Dim runtime. Tool activity appears at the end of the transcript, and pending questions can be resumed after reloading a chat.
- Open a terminal in the chat side panel. Each session has its own terminal, which can be toggled with a keyboard shortcut.
- Added Sign in with ChatGPT and support for AIGROW, onomeo, TeamoRouter, and WorldRouter. Refreshed Codex model support and enabled the xhigh reasoning level for Gemini 4 Hydrogen.
- Workspace files, provider headers, ACP debug output, and traces now use the stream-diffs editor. Fixed SVG previews for files with XML declarations and preserved executable permissions when installing ACP agents from ZIP archives.
- 停用 SQLite 数据库加密。迁移提示说明对聊天记录、已保存的服务商 API 密钥和新建备份的影响。用户可以在转换前退出，DeepChat 会保留原加密数据库作为恢复副本。
- 内置 Agent 改用 Rust 实现的 Dim 运行时。工具活动显示在聊天记录末尾，重新加载会话后可以继续回答待处理的问题。
- 可在聊天侧栏打开终端。每个会话都有独立终端，支持用快捷键显示或隐藏。
- 支持使用 ChatGPT 账号登录，新增 AIGROW、onomeo、TeamoRouter 和 WorldRouter 服务商。更新 Codex 模型支持，并为 Gemini 4 Hydrogen 启用 xhigh 推理强度。
- 工作区文件、服务商请求头、ACP 调试输出和追踪记录改用 stream-diffs 编辑器。修复带 XML 声明的 SVG 文件预览，并在从 ZIP 安装 ACP Agent 时保留可执行权限。

## v1.1.4 (2026-11-12)
- Refreshed the desktop interface with a unified sidebar, searchable settings, compact ACP Agent details, and a message minimap with scrollable previews
- Moved conversation search into global search, prioritized matching titles, and fixed accidental selection when confirming input method text
- Select an Agent in the new-chat composer while preserving Agent-specific drafts, models, and workspace defaults. Open the workspace and browser before sending the first message, and copy session references between chats
- Added opt-in interactive HTML visualizations in chat and moved Markdown infographics into an isolated renderer
- Added per-Agent tool mode and proactive collaboration settings, with proactive collaboration enabled for new Agents. Default output budgets now use the model's output limit within the context budget. Fixed subagent model selection, resumed execution settings, stop reason reporting, and access from Code Mode
- Separated the built-in Agent runtime from desktop dependencies and verified persistence, permissions, cancellation, and recovery in standalone Node.js. Unified MCP settings across windows and consolidated chat session state
- Improved provider model discovery and refresh, connection-test model selection, and GitHub Copilot sign-in. Added providers including Atlas Cloud, LiteLLM, Wally, Standard Compute, UberLLM, OpenLLM, and Wiro AI
- Fixed MCP OAuth issuer and callback handling, and added optional MCP presets for search, media generation, and hosting, including Parallel Search, Webz, EvoLink, deed.page, Bowmark, and Sofya
- Improved file watcher recovery and reduced unnecessary Git watching. Fixed question dialogs lingering after an answer and preserved literal braces in HTML chat exports
- Completed French interface and native menu translations, updated Electron and bundled runtimes, removed built-in RTK command rewriting, and refreshed the model and ACP catalogs
- 刷新桌面界面，统一侧栏，支持搜索设置，精简 ACP Agent 详情，并为消息地图增加可滚动预览
- 将会话搜索整合到全局搜索，优先展示标题匹配的会话，并修复使用输入法确认文字时误选结果的问题
- 可在新对话输入框直接选择 Agent，保留各 Agent 的草稿、模型和工作区默认值。发送首条消息前即可打开工作区和浏览器，也可在对话间复制会话引用
- 对话支持按需启用交互式 HTML 可视化，Markdown 信息图在隔离环境中渲染
- 支持为各 Agent 设置工具模式和主动协作，新建 Agent 默认开启主动协作。默认输出预算在上下文预算内采用模型的输出上限。修复子代理模型选择、恢复执行时的配置、停止原因上报，以及 Code Mode 调用子代理的问题
- 将内置 Agent 运行时与桌面依赖解耦，在独立 Node.js 环境验证持久化、权限、取消与恢复。统一各窗口的 MCP 设置，并整合会话状态
- 改善服务商模型发现与刷新、连接测试中的模型选择，以及 GitHub Copilot 登录。新增 Atlas Cloud、LiteLLM、Wally、Standard Compute、UberLLM、OpenLLM 和 Wiro AI 等服务商
- 修复 MCP OAuth 授权服务地址匹配与回调处理，新增 Parallel Search、Webz、EvoLink、deed.page、Bowmark、Sofya 等可选 MCP 预设，覆盖搜索、媒体生成和托管
- 改善文件监听的故障恢复，缩小 Git 监听范围。修复回答后提问对话框滞留的问题，并在导出 HTML 对话时保留原始花括号
- 补全法语界面和原生菜单翻译，升级 Electron 与内置运行时，移除内置 RTK 命令改写，并刷新模型和 ACP 目录

## v1.1.4-beta.9 (2026-11-04)
- Decoupled the built-in Agent runtime from desktop dependencies and added standalone Node.js verification for persistence, permissions, cancellation, and recovery
- Unified MCP settings across windows and consolidated chat session state management
- Refreshed the bundled model and ACP catalogs
- 将内置 Agent 运行时与桌面依赖解耦，并新增独立 Node.js 验证，覆盖持久化、权限、取消与恢复
- 统一主窗口与设置窗口的 MCP 设置，并整合聊天会话状态管理
- 刷新内置模型与 ACP 目录

## v1.1.4-beta.8 (2026-11-03)
- Provider model refreshes now contact the current catalog source, show sync status, and preserve existing models on failure
- Improved gateway model capability detection, connection-test model lists, and model selection after the first connection
- Enabled proactive collaboration by default for new Agents and added an Agent-level setting
- Fixed subagents ignoring their configured default models and preserved their execution settings when resuming
- Added the cheapaimodel, xxapi, llm.buzz, Obscurify.ai, and Wally providers, plus the Bowmark web data MCP preset
- Updated dependencies with security fixes and refreshed the bundled model and ACP catalogs
- 修复服务商模型刷新未请求当前目录来源的问题，展示同步状态，并在刷新失败时保留已有模型
- 改善网关模型能力识别、连接测试模型列表，以及首次连接后的模型选择同步
- 新建 Agent 默认启用主动协作，并支持为各 Agent 单独设置
- 修复子代理忽略自身默认模型配置的问题，并在恢复执行时保留其运行设置
- 新增 cheapaimodel、xxapi、llm.buzz、Obscurify.ai 和 Wally 服务商，以及 Bowmark 网页数据 MCP 预设
- 更新依赖以修复安全问题，并刷新内置模型与 ACP 目录

## v1.1.4-beta.7 (2026-10-28)
- Select the Agent directly in the new-conversation composer while preserving Agent-specific drafts, model choices, and workspace defaults
- Restored ACP composer preparation, automatically created or recovered the Chats workspace, and kept composer controls and option menus usable in narrow windows
- Fixed Code Mode access to subagent tools
- Added the CloudGPU, Runcrate, AtmoRouter, apimodels.app, and AI Stupid Level providers with compatible chat model filtering
- Added Webz news search, EvoLink media generation, and deed.page hosting MCP presets, plus an optional Baizhi cloud browser plugin example
- Fixed MCP OAuth issuer matching and callback handling while preserving existing client registrations
- Refreshed the bundled model and ACP catalogs
- 在新对话输入框中直接选择 Agent，并保留各 Agent 的草稿、模型选择和工作区默认值
- 恢复 ACP 输入框预准备，自动创建或恢复 Chats 工作区，并改善窄窗口中的输入框控件和选项菜单
- 修复 Code Mode 无法调用子代理工具的问题
- 新增 CloudGPU、Runcrate、AtmoRouter、apimodels.app 和 AI Stupid Level 服务商，并筛选兼容的聊天模型
- 新增 Webz 新闻搜索、EvoLink 媒体生成和 deed.page 托管 MCP 预设，以及可选的百智云浏览器插件示例
- 修复 MCP OAuth 授权服务地址匹配与回调处理，并保留已有客户端注册信息
- 刷新内置模型与 ACP 目录

## v1.1.4-beta.6 (2026-10-22)
- Simplified sidebar navigation and consolidated conversation search in global search, with matching conversation titles shown before message results
- Fixed global search selecting results while confirming text with an input method, and loaded bundled icons before rendering the interface
- Removed built-in RTK command rewriting, its runtime, and the RTK usage dashboard
- Updated Electron to 43.8.3, bundled Node.js to 24.22.1, uv to 0.13.5, and cloudflared to 2026.10.3
- Refreshed the bundled model and ACP catalogs
- 简化侧栏导航，将会话搜索统一到全局搜索，优先展示标题匹配的会话，再展示消息结果
- 修复全局搜索中使用输入法确认文字时误选结果的问题，并在界面渲染前加载内置图标
- 移除内置 RTK 命令改写、运行时与 RTK 用量面板
- 将 Electron 升级至 43.8.3，内置 Node.js 升级至 24.22.1、uv 升级至 0.13.5、cloudflared 升级至 2026.10.3
- 刷新内置模型与 ACP 目录

## v1.1.4-beta.5 (2026-10-20)
- Refreshed the desktop interface in light and dark themes, with a unified sidebar, integrated composer controls, searchable settings navigation, and compact ACP Agent details
- Open the workspace and browser before sending the first message, keeping their state after submission
- Copy session references from the conversation menu and paste them into another conversation with source validation
- Configure an Agent's default tool mode for new conversations and scheduled tasks that follow its configuration
- Added a hover wave to the message minimap with readable, scrollable previews
- Preserved unrelated ACP drafts when confirming a removed Agent during registry reloads, canceled obsolete confirmations, and improved floating-window behavior, Markdown tables, and context-usage visibility
- Refreshed the bundled model and ACP catalogs
- 刷新桌面端明暗主题界面，统一侧栏与输入框控制，支持搜索设置导航，并以紧凑列表和详情页管理 ACP Agent
- 发送首条消息前即可打开工作区与浏览器，发送后保留已有状态
- 从会话菜单复制会话引用并粘贴到其他对话，插入前校验来源有效性
- 为 Agent 设置默认工具模式，新对话及跟随 Agent 配置的定时任务会继承该设置
- 消息地图新增悬停波浪效果，提供易读、可滚动的消息预览
- ACP 目录刷新时，确认移除 Agent 仅丢弃该 Agent 的草稿，并撤销过时确认；同时改善悬浮窗行为、Markdown 表格和上下文用量显示
- 刷新内置模型与 ACP 目录

## v1.1.4-beta.4 (2026-10-19)
- Added the LiteLLM proxy provider with model capability discovery and virtual-key usage and budget reporting
- Added an optional Keenable web search MCP preset
- Completed French interface and native menu translations
- 新增 LiteLLM 代理服务商，支持识别模型能力以及查看虚拟密钥用量和预算
- 新增可选的 Keenable 网页搜索 MCP 预设
- 补全法语界面与原生菜单翻译

## v1.1.4-beta.3 (2026-10-12)
- Added the Atlas Cloud model provider
- Fixed GitHub Copilot session authentication, validated access before saving login credentials, and prevented requests from using another account after an account switch
- Updated the Codex model list with GPT-6 and GPT Image 2.5 models, keeping supported image models available when catalog metadata is missing
- Codex media generation now preserves provider failure details and requests sign-in again when credentials expire instead of retrying authentication failures
- Added optional Parallel Search and Sem MCP user-plugin examples
- Restored retries when attaching macOS notarization tickets after temporary connection failures
- Added bounded retries for macOS ticket-service errors during DMG and update ZIP verification, with full failure diagnostics
- Refreshed the built-in model and ACP catalogs
- 新增 Atlas Cloud 模型服务商
- 修复 GitHub Copilot 会话认证，保存登录凭据前验证访问权限，并防止切换账号后请求使用另一账号
- 更新 Codex 模型列表，新增 GPT-6 与 GPT Image 2.5 模型，目录元数据缺失时仍保留支持的图像模型
- Codex 媒体生成保留服务商错误信息，凭据失效时提示重新登录，不再重试认证失败
- 新增可选的 Parallel Search 与 Sem MCP 用户插件示例
- 恢复 macOS 公证票据附加时的重试，临时连接失败后可重新尝试
- DMG 与更新 ZIP 的 macOS 票据服务错误支持有限重试，并保留完整失败日志
- 刷新内置模型与 ACP 目录

## v1.1.4-beta.2 (2026-10-12)
- Added the Atlas Cloud model provider
- Fixed GitHub Copilot session authentication, validated access before saving login credentials, and prevented requests from using another account after an account switch
- Updated the Codex model list with GPT-6 and GPT Image 2.5 models, keeping supported image models available when catalog metadata is missing
- Codex media generation now preserves provider failure details and requests sign-in again when credentials expire instead of retrying authentication failures
- Added optional Parallel Search and Sem MCP user-plugin examples
- Restored retries when attaching macOS notarization tickets after temporary connection failures
- Refreshed the built-in model and ACP catalogs
- 新增 Atlas Cloud 模型服务商
- 修复 GitHub Copilot 会话认证，保存登录凭据前验证访问权限，并防止切换账号后请求使用另一账号
- 更新 Codex 模型列表，新增 GPT-6 与 GPT Image 2.5 模型，目录元数据缺失时仍保留支持的图像模型
- Codex 媒体生成保留服务商错误信息，凭据失效时提示重新登录，不再重试认证失败
- 新增可选的 Parallel Search 与 Sem MCP 用户插件示例
- 恢复 macOS 公证票据附加时的重试，临时连接失败后可重新尝试
- 刷新内置模型与 ACP 目录

## v1.1.4-beta.1 (2026-10-12)
- Added the Atlas Cloud model provider
- Fixed GitHub Copilot session authentication, validated access before saving login credentials, and prevented requests from using another account after an account switch
- Updated the Codex model list with GPT-6 and GPT Image 2.5 models, keeping supported image models available when catalog metadata is missing
- Codex media generation now preserves provider failure details and requests sign-in again when credentials expire instead of retrying authentication failures
- Added optional Parallel Search and Sem MCP user-plugin examples
- Refreshed the built-in model and ACP catalogs
- 新增 Atlas Cloud 模型服务商
- 修复 GitHub Copilot 会话认证，保存登录凭据前验证访问权限，并防止切换账号后请求使用另一账号
- 更新 Codex 模型列表，新增 GPT-6 与 GPT Image 2.5 模型，目录元数据缺失时仍保留支持的图像模型
- Codex 媒体生成保留服务商错误信息，凭据失效时提示重新登录，不再重试认证失败
- 新增可选的 Parallel Search 与 Sem MCP 用户插件示例
- 刷新内置模型与 ACP 目录

## v1.1.3 (2026-10-09)
- Added automatic two-way device sync, Codex-compatible Nowledge Mem integration, and a bundled optional Memcode memory plugin
- Reference past conversations in native chats with @ or by dragging from the sidebar, so the agent can look up their content when needed
- File references now show their paths, uploads sit in a collapsible attachment area, and the composer focuses on paste without opening the slash menu on URLs or paths
- Compactly displayed token usage in the message toolbar, and redesigned scheduled tasks into a list-and-detail layout with templates, run history, and a leave guard
- Added a ChatGPT sign-in option for OpenAI, plus search and an enabled-only filter in the connection-test model picker
- Chat and workspace sidebar groups now show five recent conversations at a time, with Show more to load older conversations
- Added inspectable memory evidence with lineage views, a dependent-memory review before editing or deleting, an opt-in judgment model that can prune stale tool results, and retries for failed reflections
- Added support for Lody ACP client extensions, covering elicitation forms, plan and usage reporting, subagent events, and session steering
- Added explicit Save and Cancel actions for API keys and service URLs, allowed custom providers to be saved without testing, and isolated workspace HTML and SVG previews from the app
- Removed the built-in agent plan tool and plan progress panel while keeping existing plan tool records readable
- Added the Cloudflare Workers AI, TypeSafe, Requesty, DemonRoute, FutureInfra, Y-API, Magpie, Opper, and AstrLink providers, plus SkyAccess and Cohesivity MCP server presets
- Hardened skill discovery and worker loading, repaired auto-approve, flattened compatible tool schema intersections, and kept failed edits and references intact through retries, queues, copy, search, and export
- Fixed non-ASCII conversation search, sidebar rows overlapping the header, reasoning effort conflicting with thinking budget, and device sync getting stuck while enabling
- Updated Electron to 43.7.0, bundled Node.js to 24.21.0, improved in-app update-note readability, and refreshed the built-in model and ACP catalogs with dependency security fixes
- 新增设备双向自动同步，以及与兼容 Codex 的 Nowledge Mem 插件集成，并内置可选的 Memcode 记忆插件
- 原生对话支持用 @ 或从侧栏拖入历史会话，让 Agent 按需查阅之前聊过的内容
- 文件引用显示路径，上传文件集中显示在可折叠附件栏中，粘贴时聚焦输入框，斜杠命令菜单不再在 URL 或文件路径上弹出
- 在消息工具栏中紧凑展示 Token 用量，并将定时任务改为列表+详情布局，提供模板、运行历史与离开保护
- 为 OpenAI 增加 ChatGPT 登录选项，服务商连接测试的模型选择器支持搜索和仅显示已启用模型
- 侧栏的 Chat 与工作区分组每次显示五个最近会话，可通过“显示更多”加载更早的会话
- 新增记忆证据检视与依赖记忆复核，支持启用判断模型清理过期工具结果，记忆反思失败后可继续重试
- 支持 Lody ACP 客户端扩展：涵盖 elicitation 表单、计划与用量上报、子代理事件与会话引导
- 修改 API 密钥和服务地址后可明确保存或取消，新建自定义服务商可跳过测试直接保存，并隔离工作区 HTML 和 SVG 预览
- 移除内置 Agent 计划工具与计划进度面板，旧对话中的计划工具记录仍可查看
- 新增 Cloudflare Workers AI、TypeSafe、Requesty、DemonRoute、FutureInfra、Y-API、Magpie、Opper 与 AstrLink 模型服务商，以及 SkyAccess 和 Cohesivity MCP 服务预设
- 加固 Skill 发现与 Worker 加载，修复自动批准与合法工具 schema 被拒绝的问题，编辑失败时保留草稿，消息排队、重试、复制、搜索和导出时也会保留引用
- 修复会话字面搜索中非 ASCII 文本匹配、展开侧栏 Chat 分组时会话行与标题重叠、推理强度与思考预算冲突，以及开启设备同步时一直加载的问题
- 将 Electron 升级至 43.7.0、内置 Node.js 升级至 24.21.0，改善应用内更新日志阅读体验，并刷新内置模型与 ACP 目录及安全相关依赖

## v1.1.3-beta.7 (2026-10-08)
- Added the Magpie gateway provider
- Added search and an enabled-only filter to the model picker in provider connection tests
- Chat and workspace sidebar groups now show five recent conversations at a time, with Show more to load older conversations
- Fixed conversation rows moving and overlapping the header when expanding the Chat sidebar group
- 新增 Magpie 网关模型服务商
- 服务商连接测试的模型选择器支持搜索和仅显示已启用模型
- 侧栏的 Chat 与工作区分组每次显示五个最近会话，可通过“显示更多”加载更早的会话
- 修复展开侧栏 Chat 分组时，会话行发生位移并与标题重叠的问题

## v1.1.3-beta.6 (2026-10-07)
- Added the Y-API provider and SkyAccess and Cohesivity MCP server presets
- Fixed case-insensitive matching of non-ASCII text in literal conversation searches and kept excerpts aligned with the original text
- Refreshed the built-in provider and model catalog
- 新增 Y-API 模型服务商，以及 SkyAccess 和 Cohesivity MCP 服务预设
- 修复会话字面搜索中非 ASCII 文本的大小写匹配，并确保搜索摘要准确定位原文
- 刷新内置服务商与模型目录

## v1.1.3-beta.5 (2026-10-03)
- Reference past conversations in native DeepChat chats with @ or by dragging from the sidebar, so the agent can look up their content when needed
- File references now show their paths to distinguish same-named files, with smoother keyboard selection and IME input in the @ menu
- Uploaded files now appear in a separate, collapsible attachment area, and removing one returns focus to the message input
- Failed edits now keep your draft, and references stay intact through queued messages, retries, copying, searching, and exporting
- Fixed conflicts between reasoning effort and thinking budget, preserved reasoning settings across conversations, and added checks for invalid budget values
- Model settings now update with the catalog, without losing available controls when a background refresh fails
- Fixed device sync getting stuck while enabling it
- Updated the built-in model and ACP catalogs and corrected the TokenLab documentation link
- 原生 DeepChat 对话支持用 @ 或从侧栏拖入历史会话，让 Agent 按需查阅之前聊过的内容
- 文件引用显示路径，方便区分同名文件，并改善 @ 菜单的键盘操作和输入法体验
- 上传文件集中显示在可折叠的附件栏中，删除附件后可直接继续输入
- 编辑保存失败时保留草稿，消息排队、重试、复制、搜索和导出时也会保留引用信息
- 修复推理强度与思考预算冲突、切换对话后设置未保留的问题，并检查预算数值是否有效
- 模型目录更新后，设置选项随之刷新，后台刷新失败也不会让已有选项消失
- 修复开启设备同步时一直加载的问题
- 更新内置模型与 ACP 目录，修正 TokenLab 文档链接

## v1.1.3-beta.4 (2026-10-02)
- Removed the built-in agent plan tool and plan progress panel, including ACP plan updates, while keeping existing plan tool records readable
- Added the FutureInfra provider
- Added explicit Save and Cancel actions for API keys and service URLs, with saving separate from connection testing and drafts retained when saving fails
- Allowed custom providers to be saved without testing, and made connection checks use a chosen text model so one successful test does not imply every model is available
- Fixed custom-model edits losing the original model when saving fails and similarly named models sharing enablement status
- Preserved offline model lists, limited filtered batch actions to matching models, and made model controls fit smaller windows
- Fixed failed memory reflections being treated as complete, so invalid model responses can be retried
- Improved update-note readability with formatted headings and lists, a larger reading area, and links that open in the browser
- Isolated workspace HTML and SVG previews from the app so preview scripts cannot access the app's native APIs
- Updated Electron to 43.7.0, bundled Node.js to 24.21.0, and dependencies with security fixes
- Refreshed the bundled model and ACP catalogs
- 移除内置 Agent 计划工具、计划进度面板及 ACP 计划更新，旧对话中的计划工具记录仍可查看
- 新增 FutureInfra 模型服务商
- 修改 API 密钥和服务地址后可明确保存或取消，保存不再依赖连接测试，保存失败时保留已填写的内容
- 新建自定义服务商时可跳过测试直接保存，连接测试可选择具体的文本模型，单个模型测试通过不再被视为所有模型都可用
- 修复编辑自定义模型时保存失败可能丢失原模型的问题，避免名称相近的模型互相影响启用状态
- 保留离线模型列表，筛选后的批量操作只影响匹配的模型，并改善小窗口下模型操作区的显示
- 修复记忆反思失败后被误认为已完成的问题，模型返回无效内容时可继续重试
- 改善应用内更新日志的阅读体验，正确显示标题和列表，扩大阅读区域，并在浏览器中打开链接
- 隔离工作区 HTML 和 SVG 预览，防止预览脚本调用应用的原生接口
- 将 Electron 升级至 43.7.0、内置 Node.js 升级至 24.21.0，并升级相关依赖以修复安全问题
- 刷新内置模型与 ACP 目录

## v1.1.3-beta.3 (2026-09-30)
- Added a dependent-memory review before editing or deleting a memory, so affected reflections can be inspected and archived explicitly
- Made memory evidence inspectable with paged lineage views that show derivation sources and derived claims
- Added the DemonRoute provider
- Added support for Lody ACP client extensions, covering elicitation forms, plan and usage reporting, subagent events, and session steering
- Bundled the optional Memcode memory plugin across all release targets
- Refreshed the bundled model and ACP catalogs
- 新增依赖记忆复核：编辑或删除记忆前可查看受影响的反思记忆，并显式归档所选项目
- 新增记忆证据检视：以分页血缘视图展示来源记忆与派生记忆
- 新增 DemonRoute Provider
- 支持 Lody ACP 客户端扩展：涵盖 elicitation 表单、计划与用量上报、子代理事件与会话引导
- 在所有发布目标中内置可选的 Memcode 记忆插件
- 刷新内置模型与 ACP 目录

## v1.1.3-beta.2 (2026-09-26)
- Added the Requesty provider and a ChatGPT sign-in option for OpenAI
- Focused the composer on paste and kept the slash menu from opening on URLs or file paths
- Redesigned scheduled tasks into a list-and-detail layout with templates, run history, and a leave guard
- Repaired auto-approve so reviews follow each tool's execution contract, and closing the last approval no longer leaves a session stuck generating
- Flattened compatible scalar schema intersections so valid tool schemas convert instead of being rejected
- 新增 Requesty Provider，并为 OpenAI 增加 ChatGPT 登录选项
- 粘贴时聚焦输入框，斜杠命令菜单不再在 URL 或文件路径上弹出
- 重设计时任务为列表+详情布局，提供模板、运行历史与离开保护
- 修复自动批准：按工具执行契约审查，关闭最后一项批准不再卡住生成中的会话
- 展平兼容的标量 schema 交集，避免合法工具 schema 被拒绝

## v1.1.3-beta.1 (2026-09-23)
- Added automatic two-way device sync and integration with the Codex-compatible Nowledge Mem plugin
- Added Cloudflare Workers AI and TypeSafe providers, plus an opt-in judgment model that can prune stale tool results to reduce context usage
- Compactly displayed token usage in the message toolbar
- Hardened skill discovery and worker loading against malformed caches and unsafe manifest targets
- 新增设备双向自动同步，以及与兼容 Codex 的 Nowledge Mem 插件集成
- 新增 Cloudflare Workers AI 和 TypeSafe Provider，并支持启用判断模型来清理过期工具结果、减少上下文占用
- 在消息工具栏中紧凑展示 Token 用量
- 加固 Skill 发现与 Worker 加载流程，防范异常缓存和不安全的清单目标

## v1.1.2 (2026-09-20)
- Added an Open With picker for workspace files, with detected editors and terminals, remembered preferences, and system-default fallback
- Added installation and management of Codex-compatible user plugin packages from Git repositories, ZIP archives, and local folders, including Skills, supported context hooks, and MCP configurations
- Added a scroll-to-latest pill and message map that counts the messages below the viewport and jumps straight to a chosen one
- Added type-to-focus so typing anywhere in the chat reaches the composer without dropping the keystroke
- Added Tibetan, Uyghur, and Mongolian locales and full keyboard navigation across chat, files, panels, settings, and setup flows
- Added a Cloudflare Tunnel host sync endpoint for device pairing, snapshots, and transfers, and scoped plugin settings windows to the owning plugin
- Added the API Route, Cheaper Inference, and AnonRouter providers, plus You.com, Serply, and Baizhi MCP server examples
- Discovered workspace skills from the current project directory and preserved skill bodies when resuming a session
- Restored DeepSeek Responses tool streaming, native web search, and follow-up replay, and made delegated sessions inherit the parent tool mode
- Hardened OAuth credential storage and provider credential validation, refreshed provider settings without UI lag, and reaped orphaned child processes through a shared registry
- Repaired memory recall, extraction, atomicity, and recovery, hardened recalled text against forged prompt markers, and clarified that forgetting a memory archives it
- Reduced stalls and background load with asynchronous backup reads under a WAL read lock, coalesced model discovery, batched preference lookups, canceled embeddings, and faster Tape reads and message rendering
- Restored partially migrated legacy databases, preserved session recency, cached generated image previews, and brought back macOS browser preview capture
- Upgraded dependencies with security patches, capped Electron at 43.6.0, upgraded markstream-vue to 2.0.11, and refreshed the built-in model and ACP catalogs
- 新增工作区文件“打开方式”选择器，支持检测编辑器与终端、记住所选应用，并在不可用时回退到系统默认应用
- 新增兼容 Codex 的用户插件包安装与管理，支持 Git 仓库、ZIP 压缩包和本地文件夹，并可选择导入 Skills、受支持的上下文钩子及 MCP 配置
- 新增“回到最新消息”浮标与消息地图，可显示视口下方的消息数量，并直接跳转到指定消息
- 新增输入即聚焦：在聊天界面任意位置输入都会进入输入框，且不会丢失该次按键
- 新增藏文、维吾尔文与蒙古文语言，并为聊天、文件、面板、设置与初始化流程启用完整键盘导航
- 新增 Cloudflare Tunnel 主机端同步端点，支持设备配对、快照与传输；并将插件设置窗口限定在所属插件内
- 新增 API Route、Cheaper Inference 与 AnonRouter Provider，以及 You.com、Serply 与 Baizhi MCP 服务示例
- 支持从当前项目目录发现工作区 Skills，并在恢复会话时保留 Skill 正文
- 恢复 DeepSeek Responses 的工具流式传输、原生网页搜索与后续对话回放，并使委派会话继承父会话的工具模式
- 强化 OAuth 凭据存储与 Provider 凭据校验，刷新 Provider 设置不再出现 UI 卡顿，并通过共享注册表回收孤儿子进程
- 修复记忆召回、提取、原子性与恢复问题，强化召回文本对伪造提示词标记的防护，并明确遗忘记忆会将其归档且可恢复
- 通过 WAL 读锁下的异步备份读取、模型发现请求合并、项目偏好批量读取、嵌入请求取消，以及更快的 Tape 读取与消息渲染，减少卡顿与后台负载
- 恢复部分迁移的旧版数据库，保留会话最近活动时间，缓存生成的图片预览，并恢复 macOS 浏览器预览画面
- 升级依赖并修复安全公告，将 Electron 上限固定在 43.6.0，升级 markstream-vue 至 2.0.11，并刷新内置模型与 ACP 目录

## v1.1.2-beta.5 (2026-09-10)
- Reaped orphaned child processes via a shared registry that attests identity with pid start time and command-line fingerprint, guarding against pid reuse
- Refreshed provider settings without UI lag and limited provider debug logs to development builds
- Simplified memory service boundaries by separating bounded merging from maintenance scheduling
- Upgraded dependencies and capped Electron at 43.6.0 to preserve compatibility
- Upgraded markstream-vue to 2.0.11
- 通过共享子进程注册表回收孤儿子进程，使用启动时间与命令行指纹进行身份校验，规避 pid 复用带来的误杀
- 刷新 Provider 设置不再出现 UI 卡顿，并将 Provider 调试日志限制在开发版输出
- 拆分记忆服务边界，将有界合并与维护调度分离
- 升级依赖并将 Electron 上限固定在 43.6.0 以保持兼容性
- 升级 markstream-vue 至 2.0.11

## v1.1.2-beta.4 (2026-09-09)
- Restored the live assistant response when resuming an Agent conversation
- Preserved skill bodies when resuming a session
- Discovered workspace skills from the current project directory
- Enabled full keyboard navigation across chat, files, panels, settings, and setup flows
- 恢复 Agent 对话恢复时的实时助手响应
- 恢复会话时保留 Skill 正文内容
- 从当前项目目录发现工作区 Skills
- 为聊天、文件、面板、设置与初始化流程启用完整键盘导航

## v1.1.2-beta.3 (2026-09-08)
- Simplified tool, reasoning, and compaction activity with persistent expand/collapse state, readable historical plans, and restored parent-session navigation
- Preserved workspace conversation history and pagination, kept Agent filters stable, and reused the workspace's latest Agent for new conversations
- Restored browser preview frames and screenshots on macOS
- Repaired vector recall recovery, prevented repeated memory extraction when forking conversations, recovered invalid memory records, and coordinated background maintenance with database operations
- Improved memory recall on slow networks with adaptive timeouts and bounded embedding input, reduced repeated searches, and repaired missing vectors without rebuilding healthy data
- Hardened recalled text against forged prompt markers, stopped extracting memories from Subagent task instructions, and clarified that forgetting a memory archives it for recovery
- Restored partially migrated legacy databases and preserved conversation recency during migration
- Reduced duplicate model discovery requests, project preference lookups, and plugin history scans; canceled abandoned embedding requests and released download probe responses
- Refreshed the built-in model catalog
- 简化工具、思考与上下文压缩活动展示，保留展开与折叠状态、提供可读的历史计划，并恢复返回父会话的导航
- 保留工作区对话历史与分页状态，保持 Agent 筛选稳定，并为新对话沿用工作区最近使用的 Agent
- 恢复 macOS 浏览器预览画面与截图
- 修复向量召回恢复、分叉对话重复提取记忆及异常记忆记录问题，并协调后台维护与数据库操作
- 通过自适应超时和嵌入输入长度限制改善慢速网络下的记忆召回，减少重复搜索，并在保留健康数据的同时修复缺失向量
- 强化召回文本对伪造提示词标记的防护，停止从 Subagent 任务指令中提取记忆，并明确遗忘记忆会将其归档且可恢复
- 恢复部分迁移的旧版数据库，并在迁移时保留对话最近活动时间
- 减少重复模型发现请求、项目偏好读取和插件历史扫描；取消已放弃的嵌入请求，并释放下载探测响应
- 刷新内置模型目录

## v1.1.2-beta.2 (2026-09-07)
- Added installation and management of Codex-compatible user plugin packages from Git repositories, ZIP archives, and local folders, with selectable Skills, supported context hooks, and MCP configurations
- Preserved new conversation drafts across Agent switches and removed drafts when their Agent is deleted
- Increased the pending message queue limit to 10 and restored queue capacity after messages leave the queue
- Restored prompt editor scrolling and desktop notifications, and added error feedback when saving the tool mode fails
- Improved conversation history recovery and prevented duplicated usage totals when forking sessions
- Refreshed the built-in model and ACP catalogs
- 新增兼容 Codex 的用户插件包安装与管理，支持 Git 仓库、ZIP 压缩包和本地文件夹，并可选择导入 Skills、受支持的上下文钩子及 MCP 配置
- 在切换 Agent 时保留新对话草稿，并在删除 Agent 时清理对应草稿
- 将待处理消息队列上限提升至 10 条，并在消息离开队列后恢复可用容量
- 恢复提示词编辑器滚动与桌面通知，并在工具模式保存失败时显示错误反馈
- 改进对话历史恢复，并修复分叉会话重复累计用量的问题
- 刷新内置模型与 ACP 目录

## v1.1.2-beta.1 (2026-09-04)
- Added an Open With picker for workspace files, with detected editors and terminals, remembered preferences, and system-default fallback
- Restored DeepSeek Responses tool streaming, native web search, and follow-up replay
- Added visible waiting feedback during provider retry delays
- Made delegated sessions inherit the parent tool mode
- Improved agent turn performance and session consistency with faster Tape reads and atomic message and fact writes
- Refreshed the built-in model and ACP catalogs
- 新增工作区文件“打开方式”选择器，支持检测编辑器与终端、记住所选应用，并在不可用时回退到系统默认应用
- 恢复 DeepSeek Responses 的工具流式传输、原生网页搜索与后续对话回放
- 在 Provider 重试等待期间显示明确反馈
- 使委派会话继承父会话的工具模式
- 通过更快的 Tape 读取以及消息与事实的原子写入，提升 Agent 回合性能与会话一致性
- 刷新内置模型与 ACP 目录

## v1.1.1 (2026-08-31)
- Added Code and Minimal tool modes, on-demand tool discovery, and permission-scoped CLI tool access
- Added a Tape Trace Inspector for Agent runs, provider requests, tool calls, and Skill usage
- Improved long-context compaction and overflow recovery while preserving full conversation history
- Unified Skills into a shared library with per-Agent enablement and progressive loading, and restored manual installation from folders, ZIP archives, URLs, and Git repositories
- Added managed Node.js and uv toolchains with detection, installation, repair, and recovery, plus terminal authentication for ACP agents
- Redesigned provider Settings with staged credential verification, API key copying, and direct chat entry; added validated custom request headers with cross-origin protections
- Added APIMart, Synthorai, and RunInfra providers, native APIMart image and video generation, and Codex image generation support
- Upgraded Markstream to 2.0.6 and reduced Markdown streaming stalls with split rendering and a managed worker pool
- Improved workspace navigation, conversation retry, and permission prompt recovery, and reduced startup delays
- Made Agent stop requests interrupt stalled provider and browser waits, and added configurable Code Mode cell timeouts
- Repaired usage statistics and MCP startup, retained corrupt databases for recovery, and fixed Ollama context budgets and provider timeout handling
- Refreshed the built-in model and ACP catalogs
- 新增 Code 与 Minimal 工具模式、按需工具发现，以及受权限约束的 CLI 工具访问
- 新增 Tape Trace Inspector，用于查看 Agent 运行、Provider 请求、工具调用与 Skill 使用记录
- 改进长上下文压缩与溢出恢复，同时保留完整对话历史
- 将 Skills 统一为共享库，支持逐 Agent 启用与渐进式加载，并恢复从文件夹、ZIP 压缩包、URL 与 Git 仓库手动安装
- 新增托管式 Node.js 与 uv 工具链，支持检测、安装、修复与恢复，并为 ACP Agent 新增终端身份验证
- 重做 Provider 设置，支持暂存并验证凭据、复制 API Key 和直接开始聊天；新增经过验证且具备跨域保护的自定义请求头
- 新增 APIMart、Synthorai 与 RunInfra Provider，支持 APIMart 原生图片与视频生成，以及 Codex 图片生成
- 将 Markstream 升级至 2.0.6，并通过分段渲染与受控 Worker 池减少 Markdown 流式渲染卡顿
- 改进工作区导航、对话重试与权限提示恢复，并减少启动延迟
- 使 Agent 停止请求能够中断卡住的 Provider 与浏览器等待，并支持配置 Code Mode 代码单元超时
- 修复用量统计与 MCP 启动，保留损坏数据库以便恢复，并修复 Ollama 上下文预算与 Provider 超时处理
- 刷新内置模型与 ACP 目录

## v1.1.1-beta.5 (2026-08-27)
- Added built-in APIMart and Synthorai providers, including native APIMart image and video generation
- Added validated per-provider custom request headers with cross-origin protections
- Restored manual Skill installation from folders, ZIP archives, URLs, and Git repositories
- Refreshed the built-in model and ACP catalogs
- Fixed stale permission and question prompts blocking conversations
- Reduced startup delays when background tasks occupy the available work lanes
- 新增内置 APIMart 与 Synthorai Provider，并支持 APIMart 原生图片与视频生成
- 新增经过验证的 Provider 自定义请求头，并提供跨域保护
- 恢复从文件夹、ZIP 压缩包、URL 与 Git 仓库手动安装 Skill
- 刷新内置模型与 ACP 目录
- 修复过期的权限与问题提示阻塞对话
- 减少后台任务占满工作通道时的启动延迟

## v1.1.1-beta.4 (2026-08-24)
- Added Codex image generation support for providers
- Reduced markdown streaming stalls with split rendering and gentle prefix batching
- Kept the user message mounted on retry, fixed retry budget double counting and duplicate pinned prompts
- Fixed decimal value formatting in the memory diagnostics panel
- 新增 Provider 的 Codex 图片生成支持
- 通过分段渲染与温和的前缀批处理减少 Markdown 流式渲染卡顿
- 重试时保留用户消息挂载，修复重试预算重复计算与重复固定提示词
- 修复内存诊断面板中十进制数值的格式化

## v1.1.1-beta.3 (2026-08-20)
- Added managed Node.js and uv toolchains with automatic detection, installation, repair, and recovery
- Added terminal authentication for ACP agents
- Added verified staged provider credential edits, API key copying, and a Start chatting action after provider setup
- Upgraded Markstream rendering with a managed stream-diffs worker pool
- Improved CLI, MCP, and OCR reliability around runtime discovery and toolchain changes
- 新增托管式 Node.js 与 uv 工具链，支持自动检测、安装、修复与恢复
- 新增 ACP Agent 终端身份验证
- 新增经验证的 Provider 凭据暂存编辑、API Key 复制，以及 Provider 配置完成后的“开始聊天”操作
- 升级 Markstream 渲染，引入受控的 stream-diffs Worker 池
- 改进 CLI、MCP 与 OCR 在运行时发现和工具链变更场景下的可靠性

## v1.1.1-beta.2 (2026-08-18)
- Redesigned the Settings provider sidebar and configured-provider page
- Honored provider model-configured timeouts instead of the default 300s undici header timeout
- Inherited global fetch timeouts on remaining proxy fetches
- Repaired usage statistics and MCP startup
- Allowed ACP apps to be uninstalled while disabled
- Stopped Agent from silently reading empty files
- Made body portals non-draggable and improved enabled tool chip visibility in dark mode
- 重新设计设置页的 Provider 侧边栏与已配置 Provider 页面
- 修复 Provider 模型超时，改为遵循模型配置的超时而非默认 300s 请求头超时
- 在剩余代理请求上继承全局 fetch 超时
- 修复用量统计与 MCP 启动
- 允许在禁用状态下卸载 ACP 应用
- 修复 Agent 静默读取空文件的问题
- 使 body 门户不可拖拽，并改善暗色模式下已启用工具 chip 的可见性

## v1.1.1-beta.1 (2026-08-17)
- Added virtualized tool surfaces: agents load tools on demand with search, canary performance gates, and permission-gated activation for large catalogs
- Added a Tape Trace Inspector to audit agent runs, tool calls, and skill usage
- Added context compaction with occupancy tracking, silent-pressure recovery, pinned context, and summary provenance
- Added new Agent run modes (code and minimal) and workspace management in the sidebar
- Added programmatic tool access through the CLI with bounded batches, grants, and trusted discovery
- Upgraded Markstream code rendering to the v2 language API with normalized language and code block handling
- Added bounded exec stdin and explicit shell dialect declaration for Agent tools
- Fixed corrupt database retention, guard-stop terminal surfacing, Ollama runtime context budget handling, and MiniMax-M3 temperature omission
- Improved skill lifecycle reliability, session restoration, workspace ordering, and tool execution recovery
- 新增虚拟化工具表面：Agent 按需加载工具，支持搜索、Canary 性能门控，以及针对大型工具目录的按权限激活
- 新增 Tape Trace Inspector，用于审计 Agent 运行、工具调用与技能使用
- 新增上下文压缩，支持占用跟踪、静默压力恢复、固定上下文与摘要来源标记
- 新增 Agent 运行模式（code 与 minimal）及侧边栏工作区管理
- 新增 CLI 程序化工具访问，支持有界批次、授权授予与可信发现
- 将 Markstream 代码渲染升级至 v2 语言 API，并规范化语言与代码块处理
- 为 Agent 工具新增有界 exec 标准输入与显式 Shell 方言声明
- 修复损坏数据库保留、guard-stop 终止反馈、Ollama 运行时上下文预算处理及 MiniMax-M3 温度参数遗漏
- 改进技能生命周期可靠性、会话恢复、工作区排序与工具执行恢复

## v1.1.0 (2026-08-11)
- Added proactive multi-Agent collaboration with live child Sessions, progress controls, result handoff, durable execution journaling, and contract-bound delegation recovery
- Added a bundled local `deepchat` CLI for inference, media, OCR, artifacts, Agent runs, provider and model administration, Settings, Skills, and MCP operations
- Expanded Agent Memory with time-aware Directives, persistent corrections and deletions, incremental maintenance, and more reliable vector storage and recovery
- Added fully offline OCR for image and PDF attachments, with per-attachment modes, cancellation, caching, page-aware truncation, and reuse across history, retry, export, and search
- Gave every Agent an isolated Skills catalog with explicit imports, and added MCP v2 ecosystem support, a built-in McDonald's server, larger tool catalogs, and resilient schema handling
- Added native DeepSeek web search and built-in support for AMD GPU Cloud, DaoXE, GreenPT, Modelsell, OrcaRouter, Routerra, Straico, StepFun Token Plan, and Grok OAuth
- Upgraded Computer Use to 0.19.2 with snapshot-bound targeting, post-action verification, new window, menu, and clipboard tools, native picture-in-picture previews, and stronger runtime integrity checks
- Added browser session import, sidebar workspace management, persistent composer drafts, configurable Agent output limits, and Windows command shell profiles
- Improved chat and Agent recovery for pending or released inputs, permission outcomes, interrupted sessions, truncated tool calls, transient provider failures, and long-context prompt caching
- Refined notifications, Steer conversations, Settings, startup visuals, UI controls, motion, scrolling, search, and message actions while reducing renderer and dashboard overhead
- Added Linux ARM64 packages and a branded macOS installer, hardened updater metadata and native distribution verification, and rebuilt release assembly around reproducible, fail-closed checks
- Upgraded Electron to 41.10.4, the bundled Node.js runtime to 24.18.0, Light OCR to 0.5.7, and patched DOMPurify, Nano ID, YAML, and Mermaid security issues
- 新增主动式多 Agent 协作，支持实时子会话、进度控制、结果回传、持久化执行日志，以及受契约约束的委派恢复
- 新增内置本地 `deepchat` CLI，覆盖推理、媒体生成、OCR、产物管理、Agent 运行、Provider 与模型管理、设置、Skills 和 MCP 操作
- 扩展 Agent Memory，新增具备时间感知能力的 Directives、可持久生效的纠正与删除、增量维护，以及更可靠的向量存储与恢复机制
- 新增完全离线的图片与 PDF 附件 OCR，支持逐附件模式、取消、缓存、按页截断，以及在历史、重试、导出和搜索中复用结果
- 为每个 Agent 提供隔离的 Skills 目录与显式导入，并新增 MCP v2 生态、内置 McDonald's 服务器、大型工具目录支持和稳健的 Schema 兼容处理
- 新增 DeepSeek 原生联网搜索，并内置支持 AMD GPU Cloud、DaoXE、GreenPT、Modelsell、OrcaRouter、Routerra、Straico、StepFun Token Plan 和 Grok OAuth
- 将 Computer Use 升级至 0.19.2，新增基于快照的目标定位、操作后验证、窗口、菜单与剪贴板工具、原生画中画预览，并强化运行时完整性校验
- 新增浏览器会话导入、侧边栏工作区管理、输入框草稿持久化、Agent 输出上限配置，以及 Windows 命令行 Shell 配置
- 改进待处理或已释放输入、权限结果、中断会话、截断工具调用、瞬时 Provider 故障和长上下文提示词缓存的恢复与可靠性
- 优化通知反馈、Steer 对话、设置页、启动视觉、UI 控件、动效、滚动、搜索和消息操作，并降低渲染器与 Dashboard 开销
- 新增 Linux ARM64 安装包和品牌化 macOS 安装器，强化更新元数据与原生分发校验，并以可复现、失败即关闭的检查重构发布组装流程
- 将 Electron 升级至 41.10.4、内置 Node.js 运行时升级至 24.18.0、Light OCR 升级至 0.5.7，并修复 DOMPurify、Nano ID、YAML 与 Mermaid 安全问题

## v1.1.0-beta.12 (2026-08-07)
- Added proactive multi-Agent collaboration with live child Sessions, progress tracking, controls, and result handoff
- Added a bundled local `deepchat` CLI for inference, media, OCR, artifacts, Agent runs, provider and model administration, Settings, Skills, and MCP operations
- Added native web search for supported DeepSeek V4 Flash models, with a per-turn toggle, visible search activity, and source links
- Added OrcaRouter as a built-in provider with live model discovery
- Upgraded the bundled Computer Use driver to 0.17.0 with snapshot-bound targeting, post-action verification, and new window, menu, and clipboard tools
- Persisted images generated through MCP tools so they remain available after restart and in follow-up actions
- Improved compatibility with large MCP tool catalogs and equivalent JSON schemas
- Standardized UI controls and refined interface motion, hover behavior, and reduced-motion feedback
- Upgraded Light OCR to 0.5.7, Electron to 41.10.4, and the bundled Node.js runtime to 24.18.0
- Restored provider database refreshes for larger catalogs and refreshed model and Agent registries
- Fixed long unbroken text expanding the chat composer, untranslated confirmation labels, and scheduler restart and manual-run feedback
- 新增主动式多 Agent 协作，支持实时子会话、进度跟踪、控制与结果回传
- 新增内置本地 `deepchat` CLI，覆盖推理、媒体生成、OCR、产物管理、Agent 运行、Provider 与模型管理、设置、Skills 和 MCP 操作
- 为支持的 DeepSeek V4 Flash 模型新增原生联网搜索，提供逐轮开关、可见搜索过程与来源链接
- 新增 OrcaRouter 内置 Provider，并支持动态获取模型列表
- 将内置 Computer Use 驱动升级至 0.17.0，新增基于快照的目标定位、操作后验证，以及窗口、菜单和剪贴板工具
- 持久化 MCP 工具生成的图片，确保重启后及后续操作中仍可使用
- 改进大型 MCP 工具目录及等价 JSON Schema 的兼容性
- 统一界面控件，并优化动效、悬停行为与减少动态效果反馈
- 将 Light OCR 升级至 0.5.7、Electron 升级至 41.10.4，并将内置 Node.js 运行时升级至 24.18.0
- 恢复大型 Provider 数据库的刷新能力，并更新模型与 Agent 注册表
- 修复无空格长文本撑宽聊天输入框、确认按钮未翻译，以及调度器重启与手动运行反馈异常

## v1.1.0-beta.11 (2026-07-31)
- Tolerated invalid MCP tool output schemas without rejecting otherwise usable tools
- 容忍无效的 MCP 工具输出 Schema，避免拒绝其他可用工具

## v1.1.0-beta.10 (2026-07-31)
- Improved alert confirmations and notification feedback so user actions report reliable results
- Added MCP v2 ecosystem support and a built-in McDonald's server
- Upgraded Light OCR to 0.5.6 and moved OCR management into Plugins Hub
- Redesigned Steer messages as IM-style conversations
- Deferred automatic updates until active tasks finish
- Fixed provider image inputs by sending file parts where required
- Removed dashboard usage cost figures and hardened locale resolution
- Restored scheduled package regression checks
- Upgraded the bundled Computer Use driver to v0.14.1
- 改进提醒确认与通知反馈，确保用户操作能够可靠地显示结果
- 支持 MCP v2 生态，并新增 McDonald's 内置服务器
- 将 Light OCR 升级至 0.5.6，并将 OCR 管理移至 Plugins Hub
- 将 Steer 消息重做为类似即时通讯的对话形式
- 延迟自动更新安装，避免打断正在执行的任务
- 修复部分 Provider 的图片输入，按要求改用文件分片发送
- 移除 Dashboard 费用估算，并强化语言环境解析
- 恢复定时软件包回归检查
- 内置 Computer Use 驱动升级至 v0.14.1

## v1.1.0-beta.9 (2026-07-29)
- Added Directives to Agent Memory: instructions you write take effect immediately, instructions the model suggests stay as drafts until you approve them, and suppression directives keep a topic out of recalled memory. Clearing memories now keeps your directives
- Made Agent Memory time-aware: it records when a fact was true, so expired plans and outdated states are no longer recalled as current; corrections and deletions now stick instead of reappearing in the next conversation; and memory maintenance runs incrementally instead of rescanning everything
- Added fully offline PDF OCR (Light-OCR 0.5.5): multi-page recognition with a per-attachment Auto / Text / OCR switch, page-aware truncation that reports which pages were included, and results cached and reused across history, retry, export and search
- Added GreenPT and Modelsell as built-in providers, with model lists fetched live from the provider
- Fixed enabling Computer Use blacking out the desktop on Linux/X11: the driver now starts only when a tool actually needs it, its files are verified before every launch, and a runtime that exits uncleanly is quarantined with Test runtime and Retry runtime controls in Settings
- Upgraded the bundled Computer Use driver to v0.13.1, and added a read-only picture-in-picture showing the latest snapshot of the app being controlled
- Made native preview support load only on first use so missing dependencies no longer affect startup: Browser opens in the side panel when native preview is unavailable, Computer Use keeps working without picture-in-picture, and Windows x64 now uses a statically linked runtime to reduce missing-DLL launch failures
- Fixed model context and output limits being overwritten on refresh, reset, restart and backup restore — GPT-5.6-sol on New API was capped at 16000/4096 instead of 1050000/32000 — and fixed Kimi K3 on New API sending temperature and top_p, which it does not support
- Replaced the startup window with an animated DeepChat splash
- Redesigned the Settings overview and usage dashboard: hovering a day in the activity calendar now shows that day's input, output and cache-hit tokens. The usage trend chart and estimated cost figures have been removed
- Fixed confirming a message deletion doing nothing, and delete failures now show an error instead of failing silently
- Fixed three Agent Skills issues: importing from another Agent failing with "An object could not be cloned", a failed skill snapshot migration blocking startup, and the skill list flickering when toggling a skill on or off
- Agent Memory 新增 Directives（长期指令）：自己写的指令立即生效，模型建议的指令先存为草稿、经你确认后才生效，抑制类指令可以让某个话题不再被记忆召回。清空记忆时会保留这些指令
- Agent Memory 现在理解时间：会记录一条信息在什么时间范围内成立，过期的计划和已失效的状态不再被当作当前事实召回；纠正和删除会真正生效，不会在下一次对话里重新冒出来；记忆整理改为增量进行，不再每次全量扫描
- 新增完全离线的 PDF OCR（Light-OCR 0.5.5）：支持多页识别，每个附件可单独选择 Auto / 文本 / OCR；超出限制时会明确告知识别到了哪些页面。识别结果会缓存，并在历史、重试、导出和搜索中复用
- 新增 GreenPT 与 Modelsell 两个内置 Provider，模型列表从服务商动态获取
- 修复 Linux/X11 下启用 Computer Use 导致桌面黑屏的问题：驱动改为在工具真正需要时才启动，每次启动前校验文件完整性；异常退出的运行时会被隔离，并在设置中提供「测试运行时」和「重试运行时」操作
- 内置 Computer Use 驱动升级至 v0.13.1，并新增只读画中画，显示被操作应用的最新截图
- 原生预览能力改为首次使用时才加载，避免依赖缺失影响应用启动：原生预览不可用时 Browser 自动打开侧边栏、Computer Use 不显示画中画但功能照常；Windows x64 改用静态链接运行时，减少缺少 DLL 导致的启动失败
- 修复模型上下文与输出上限在刷新、重置、重启和备份恢复后被覆盖的问题（New API 下 GPT-5.6-sol 会被限制为 16000/4096 而非 1050000/32000），以及 New API 下 Kimi K3 发送了它并不支持的 temperature 和 top_p
- 启动窗口更换为带动画的 DeepChat 启动页
- 重做设置概览页与用量面板：在活跃日历上悬停某一天可查看当天的输入、输出与缓存命中 token。已移除用量趋势图和费用估算
- 修复点击确认删除消息后没有任何反应的问题，删除失败时也会给出错误提示而不再静默失败
- 修复 Agent Skills 的三个问题：从其他 Agent 导入时报「An object could not be cloned」、技能快照迁移失败会阻塞启动、开关技能时列表闪烁

## v1.1.0-beta.8 (2026-07-26)
- Added fully offline OCR for image attachments (Light-OCR): images are routed to vision or OCR based on the selected model, OCR text is reused across history, retry, edit and compaction, and per-attachment mode, cancellation and cache controls are available in Settings
- Gave every Agent its own Skills root and catalog, replacing the shared catalog and its sync workflow with explicit import from another Agent or from an external DeepChat data directory
- Rebuilt the Agent browser picture-in-picture as a native overlay: open-in-side-panel and close controls, dragging outside the DeepChat window, with the Canvas overlay kept as a fallback
- Added Routerra, Straico, and StepFun Token Plan as built-in provider presets
- Added Linux ARM64 installers, and gave the macOS DMG installer a proper drag-to-install window with a background image and the app and Applications icons aligned to it
- Made long conversations reuse the provider prompt cache: the system prompt no longer changes whenever a summary, handoff state or memory updates, cache markers now reach the request for OpenAI, Anthropic, Bedrock, OpenRouter and Zenmux, and compaction sizes the retained history to the model's context budget
- Retried transient provider failures with bounded, abortable backoff, and never replayed a request once text, reasoning or tool output was committed
- Stopped executing tool calls truncated by `max_tokens`: the batch is rejected atomically, matching error results are written, and the request is retried once
- Restructured the Agent runtime into a one-directional owner graph behind a harness facade, added a typed tool execution contract that keeps write-capable tools sequential, and rebuilt Hooks on a typed event pipeline with bounded command execution
- Fixed chat search highlights on streamed rows, sidebar search pagination, the invisible pending-assistant row, session-restore scrolling that overrode a search or spotlight jump, and session revision recovery on existing databases
- Cut Settings startup cost by lazy-loading locales (synchronous JS 4.25 MB to 0.9 MB) and reduced Dashboard CPU with cached formatters and polling that pauses in the background
- Fixed auto-update failing with `Invalid input: expected string, received Date`: updater metadata is now published with a quoted releaseDate and validated against electron-updater's own parser across all four channel files
- Fixed the macOS clean-install Gatekeeper failure caused by the bundled Computer Use helper, and added distribution verification for both the app and the macOS updater payload
- Rebuilt the release pipeline to verify every published package before release, and locked dependencies with a tracked pnpm lockfile for reproducible builds
- 新增完全离线的图片附件 OCR（Light-OCR）：根据所选模型自动在视觉与 OCR 之间路由，OCR 文本在历史、重试、编辑与压缩中复用，并提供逐附件模式、取消与缓存管理
- 每个 Agent 拥有独立的 Skills 根目录与目录管理，取消共享目录与同步流程，改为从其他 Agent 或外部 DeepChat 数据目录显式导入
- 将 Agent 浏览器画中画重构为原生浮窗：提供打开侧边栏与关闭按钮，可拖动到 DeepChat 窗口之外，并保留 Canvas 浮层作为回退方案
- 新增 Routerra、Straico 与 StepFun Token Plan 内置 Provider
- 新增 Linux ARM64 安装包；macOS DMG 安装窗口改为带背景图的拖拽安装界面，应用图标与 Applications 快捷方式按背景对齐
- 让长对话真正复用 Provider 的提示词缓存：系统提示词不再随摘要、handoff 状态与记忆的更新而变化，缓存标记能正确传给 OpenAI、Anthropic、Bedrock、OpenRouter 与 Zenmux，压缩时按模型上下文预算保留近期历史
- 对瞬时 Provider 失败进行有界、可中断的退避重试，并在已产出文本、思考或工具调用后不再重放请求
- 不再执行被 `max_tokens` 截断的工具调用：整批原子拒绝并写入对应错误结果，随后仅自动重试一次
- 将 Agent runtime 重构为 harness facade 之上的单向 owner 图，引入类型化工具执行契约（可写工具强制串行），并将 Hook 重建为类型化事件管道与有界命令执行
- 修复流式消息的搜索高亮、侧边栏搜索分页、待生成消息行不可见、会话恢复滚动覆盖搜索/聚光跳转，以及已有数据库的 session revision 恢复问题
- 懒加载语言包降低设置页启动开销（同步 JS 4.25 MB 降至 0.9 MB），并通过缓存 formatter 与后台暂停轮询降低 Dashboard CPU 占用
- 修复自动更新报错 `Invalid input: expected string, received Date`：发布端强制为 releaseDate 加引号，并用 electron-updater 自身的解析器校验全部四个更新渠道文件
- 修复由内置 Computer Use 助手导致的 macOS 全新安装 Gatekeeper 失败，并对应用与 macOS 更新包补充分发校验
- 重构发布流水线，发布前校验每个产物；纳入 pnpm lockfile 锁定依赖，保证构建可复现

## v1.1.0-beta.4 (2026-07-19)
- Added browser session import and an agent picture-in-picture view
- Improved Feishu delivery error feedback and test user-data directory handling
- Reworked the Tape runtime into layered architecture with improved session recall reliability
- Restructured the chat main renderer and added rendering performance diagnostics
- 新增浏览器会话导入与 Agent 画中画视图
- 改进飞书投递错误反馈及测试用户数据目录处理
- 将 Tape runtime 重构为分层架构，提升会话召回可靠性
- 重构聊天主渲染器并新增渲染性能诊断

## v1.1.0-beta.3 (2026-07-17)
- Reworked the overall architecture and improved reliability
- 重构整体架构，提升可靠性

## v1.1.0-beta.2 (2026-07-16)
- Centralized Subagent capability policy ownership across the agent runtime and sessions
- Added explicit subagent tape lineage with linked tape views and cross-tape recall
- Separated Tape runtime tool capabilities for clearer isolation
- Split agent runtime lifecycle owners and tightened message, permission, and stop boundaries
- Improved renderer interaction quality for panels, MCP market, and message actions
- Stabilized chat scroll ownership and hardened session view ownership
- Fixed Agent Memory provider cancellation and config ABA fence bypass
- Upgraded markstream-vue and stream-monaco for streaming render alignment
- 集中管理 Subagent capability policy 与 ownership，统一 runtime 与 session 边界
- 新增显式 subagent tape lineage，支持 linked tape 视图与跨 tape 召回
- 拆分 Tape runtime 工具能力边界，提升隔离性
- 拆分 agent runtime lifecycle owners，收紧 message、permission 与 stop 边界
- 改进面板、MCP market 与消息操作等交互体验
- 稳定聊天滚动归属并强化 session view ownership
- 修复 Agent Memory provider cancellation 与 config ABA fence 绕过问题
- 升级 markstream-vue 与 stream-monaco，对齐流式渲染依赖

## v1.1.0-beta.1 (2026-07-14)
- Added Grok OAuth device login and DaoXE provider support
- Reworked the agent runtime and session boundaries to improve isolation and lifecycle handling
- Improved Agent Memory vector storage, embedding reindex recovery, and bounded workload reliability
- Improved streaming rendering and preserved the active sidebar workspace while navigating chat history
- Fixed ACP direct-runtime refresh and manual health checks
- 新增 Grok OAuth 设备登录和 DaoXE Provider 支持
- 重构 Agent runtime 与 session 边界，提升隔离性和生命周期处理能力
- 改进 Agent Memory 向量存储、embedding reindex 恢复与有界工作负载的可靠性
- 优化流式渲染，并在浏览聊天历史时保留侧边栏当前工作区
- 修复 ACP direct runtime 刷新和手动健康检查问题

## v1.0.9 (2026-07-10)
- Fixed Agent Memory correctness edge cases and strengthened record-level privacy controls
- Fixed chat scroll position jumping to the bottom during streaming output
- Fixed chat history restoration race conditions that could cause message loss
- 修复 Agent Memory 正确性边界问题，并强化记录级隐私控制
- 修复流式输出时聊天滚动位置跳到底部的问题
- 修复聊天历史恢复竞态条件可能导致消息丢失的问题

## v1.0.8 (2026-07-10)
- Added the main-window Plugins Hub, Feishu/Lark install authentication, and streaming card delivery for remote control
- Added MCP OAuth authentication, agent-scoped plugin controls for skills, MCP servers, and tools, plus improved skill sync workflows
- Expanded Agent Memory with task-aware recall, redesigned settings, health and lifecycle diagnostics, in-chat visibility, and reliability improvements
- Reworked scheduled tasks into Cron Jobs with a dedicated scheduler runtime, delivery routing, settings UI, and agent tool support
- Added TokenLab, OpenCode Go, and GPT-5.6/Codex 5.6 support with configurable effort levels
- Upgraded the provider and runtime stack to AI SDK v7, Zod v4, Electron 40.10.5, and DuckDB 1.5.4, while improving startup, chat rendering, scrolling, and responsive interaction performance
- Fixed New API response handling, endpoint debug selection, memory first-turn stalls, context-overflow auto-handoff, ACP permission requests, assistant loading state, attachment replay, draft cleanup, and macOS window restoration and hide behavior
- 新增主窗口插件中心、飞书/Lark 安装认证，以及远程控制流式卡片推送
- 新增 MCP OAuth 认证、Agent 级 skills、MCP servers 与 tools 控制，并改进 skill sync 工作流
- 扩展 Agent Memory，支持任务感知召回、重做设置页、健康与生命周期诊断、聊天内可见性，并提升可靠性
- 将 scheduled tasks 重构为 Cron Jobs，支持独立 scheduler runtime、delivery routing、设置 UI 和 Agent tool
- 新增 TokenLab、OpenCode Go 和 GPT-5.6/Codex 5.6 支持，并提供可配置的 effort levels
- 将 provider 与 runtime 栈升级至 AI SDK v7、Zod v4、Electron 40.10.5 和 DuckDB 1.5.4，同时提升启动、聊天渲染、滚动与响应式交互性能
- 修复 New API 响应处理、endpoint debug 选择、memory 首轮卡顿、context overflow 自动 handoff、ACP 权限请求、Assistant loading state、附件内容回放、草稿清理，以及 macOS 窗口恢复与隐藏行为

## v1.0.8-beta.4 (2026-07-09)
- Added TokenLab and OpenCode Go provider support
- Redesigned Agent Memory settings with inline configuration, inbox, diagnostics, persona, and list views
- Improved Agent Memory reliability for retrieval, pruning, write coordination, vector storage, and audit handling
- Optimized chat markdown rendering to reduce send-time jitter and improve message layout stability
- Updated Computer Use driver/runtime metadata and renamed the bundled CUA skill to `computer-use`
- 新增 TokenLab 和 OpenCode Go provider 支持
- 重做 Agent Memory 设置页，加入 inline configuration、inbox、diagnostics、persona 和 list views
- 改进 Agent Memory retrieval、pruning、write coordination、vector storage 与 audit handling 的可靠性
- 优化聊天 Markdown 渲染，减少发送时抖动并提升消息布局稳定性
- 更新 Computer Use driver/runtime 元数据，并将内置 CUA skill 重命名为 `computer-use`

## v1.0.8-beta.3 (2026-07-06)
- Added MCP OAuth authentication, assistant approval review mode, delete confirmations, and in-chat Agent Memory visibility
- Reworked scheduled tasks into Cron Jobs with scheduler runtime, delivery routing, settings UI, and agent tool support
- Improved Agent Memory lifecycle management, skill sync UX, startup performance, and packaged Linux OpenDAL native libraries
- Fixed ACP permission requests, assistant loading state, attachment replay behavior, MCP session tools, skill adoption, and multiple chat/settings regressions
- 新增 MCP OAuth 认证、Assistant approval review mode、删除确认，以及聊天内 Agent Memory 可见性
- 将 scheduled tasks 重构为 Cron Jobs，支持 scheduler runtime、delivery routing、设置页 UI 和 Agent tool
- 改进 Agent Memory 生命周期管理、skill sync 体验、启动性能，并补齐 Linux OpenDAL native libraries 打包
- 修复 ACP permission requests、Assistant loading state、附件内容重复回放、MCP session tools、skill adopt 和多项聊天/设置回归问题

## v1.0.8-beta.2 (2026-06-30)
- Added agent-scoped plugin extension controls for skills, MCP servers, and tools
- Added Agent Memory health snapshots and audit details in settings
- Fixed settings window sizing, sidebar chat actions, manual memory category handling, skill conflict popup layout, and provider 302 domain
- Migrated commit hooks to commitlint and refreshed electron-builder plus provider and ACP registry data
- 新增 Agent 级插件扩展控制，可按 Agent 限制 skills、MCP servers 和 tools
- 新增 Agent Memory health snapshot 与设置页审计详情
- 修复设置窗口尺寸、侧边栏会话操作、手动添加 memory category、技能冲突弹窗布局和 provider 302 domain
- 迁移 commit hooks 到 commitlint，并刷新 electron-builder、Provider 与 ACP registry 数据

## v1.0.8-beta.1 (2026-06-29)
- Added the main-window Plugins Hub plus Feishu/Lark install authentication and streaming card delivery for remote control
- Upgraded the provider/runtime stack with AI SDK v7, Zod v4 schemas, Electron 40.10.5, DuckDB 1.5.4, and refreshed toolchains
- Fixed New API responses handling and endpoint debug selection, memory first-turn stalls, context-overflow auto-handoff, message-scoped skill activation, and request preview editor layout
- 新增主窗口插件中心，并支持飞书/Lark 安装认证与远程控制流式卡片推送
- 升级 provider/runtime 栈到 AI SDK v7、Zod v4 schema、Electron 40.10.5、DuckDB 1.5.4，并刷新工具链
- 修复 New API responses 处理与 endpoint debug 选择、memory 首轮卡顿、context overflow 自动 handoff、按消息激活 skill，以及请求预览编辑器布局

## v1.0.7 (2026-06-25)
- Added the default chat workspace, task-aware Agent Memory, and persistent agent plan blocks in chat history
- Improved Computer Use helper runtime isolation, packaging, shutdown cleanup, and refreshed bundled dependencies and resources
- Fixed fresh SQLite schema bootstrap, stale Tape FTS search hits, New API responses endpoint configuration, sidebar history pagination, and locked skill reinstall handling
- 新增默认聊天工作区、任务感知 Agent Memory，并支持在聊天历史中持久化 Agent plan blocks
- 优化 Computer Use helper runtime 的隔离、打包和退出清理，并刷新内置依赖与资源
- 修复首次 SQLite schema 初始化、陈旧 Tape FTS 搜索命中、New API responses endpoint 配置、侧边栏历史分页和技能重装锁定目录处理

## v1.0.7-beta.2 (2026-06-25)
- Fixed fresh SQLite schema bootstrap so new installations initialize reliably
- Fixed New API responses endpoint configuration so it stays separate from other endpoint options
- 修复首次 SQLite schema 初始化，提升新安装启动可靠性
- 修复 New API responses endpoint 配置，避免与其他 endpoint 选项混用

## v1.0.7-beta.1 (2026-06-24)
- Added the default chat workspace so new chats start with prepared workspace context
- Added task-aware Agent Memory with improved maintenance scheduling and management controls
- Improved Computer Use helper runtime isolation, packaging, and shutdown cleanup
- Fixed sidebar history pagination, locked skill reinstall handling, and refreshed Markstream Vue
- 新增默认聊天工作区，让新聊天具备预设工作区上下文
- 新增任务感知 Agent Memory，并改进维护调度与管理控制
- 优化 Computer Use helper runtime 的隔离、打包和退出清理
- 修复侧边栏历史分页、技能重装锁定目录处理，并刷新 Markstream Vue

## v1.0.6 (2026-06-22)
- Added S3-compatible cloud backup sync, OpenDAL-based backup storage, and workspace environment management
- Added Agent Memory, Tape view manifests, replay lineage details, and focused workspace file inspection
- Added OpenAI Codex runtime support, built-in API key providers, AWS Bedrock profile authentication, MiniMax M3 handling, and drag-and-drop skill installation
- Added cross-platform Computer Use runtime packaging and improved agent runtime discovery, watcher reliability, and provider/ACP registry freshness
- Fixed packaged cloud sync startup, Codex login behavior, memory followups, MCP server cleanup, steer abort queue handling, sidebar pagination, markdown scrollbar jitter, and settings save payloads
- 新增 S3 兼容云备份同步、基于 OpenDAL 的备份存储，以及工作区环境管理
- 新增 Agent Memory、Tape view manifests、replay lineage 详情，以及聚焦式工作区文件检查
- 新增 OpenAI Codex runtime、内置 API key providers、AWS Bedrock profile 认证、MiniMax M3 处理和技能拖放安装
- 新增跨平台 Computer Use runtime 打包，并改进 Agent runtime 发现、工作区监听可靠性和 Provider/ACP registry 更新
- 修复打包版云同步启动、Codex 登录行为、memory followups、MCP server 清理、steer abort queue 处理、侧边栏分页、Markdown 滚动条抖动和设置保存 payload 问题

## v1.0.6-beta.8 (2026-06-20)
- Added OpenAI Codex runtime support with OAuth authentication and provider-specific request handling
- Added built-in API key providers and provider registry metadata for easier model setup
- Added environment management for workspace sessions and improved directory state persistence
- Fixed steer abort queue handling so pending chat input pauses and resumes more reliably
- Updated Markstream Vue and refreshed bundled provider/model and ACP registry data
- 新增 OpenAI Codex runtime 支持，包含 OAuth 认证与 Provider 专属请求处理
- 新增内置 API key providers 和 Provider registry metadata，简化模型配置
- 新增工作区会话的环境管理，并改进目录状态持久化
- 修复 steer abort queue 处理，让待处理聊天输入的暂停和恢复更可靠
- 更新 Markstream Vue，并刷新内置 Provider/模型与 ACP registry 数据

## v1.0.6-beta.7 (2026-06-17)
- Added Tape manifest integrity and lineage details so replay traces can be audited more reliably
- Added a workspace single item viewer for focused file inspection from the workspace panel
- Added cross-platform CUA runtime packaging and plugin runtime build improvements
- Fixed deterministic Tape view hashing and trace sequence handling
- 新增 Tape manifest 完整性与 lineage 详情，让 replay trace 审计更可靠
- 新增工作区单项查看器，方便从工作区面板聚焦检查文件
- 支持了 Windows 和 Linux 平台的 Computer Use 能力
- 修复 Tape view hash 与 trace sequence 的确定性处理

## v1.0.6-beta.6 (2026-06-16)
- Added Agent Memory so agents can extract, manage, and reuse persistent memory in agent workflows
- Added DeepChat Tape view manifests and richer trace inspection for replay and context provenance
- Added drag-and-drop skill installation, MiniMax M3 handling, and refreshed provider/model and ACP registry data
- Improved workspace watching with a Parcel watcher utility host for large workspace reliability
- Fixed markdown code block scrollbar jitter, sidebar history pagination stalls, and cloned settings save payloads
- 新增 Agent Memory，让 Agent 工作流可以提取、管理并复用持久记忆
- 新增 DeepChat Tape view manifest 与更完整的 trace 检查，支持 replay 和上下文来源追踪
- 新增技能拖放安装、MiniMax M3 处理，并刷新 Provider/模型与 ACP registry 数据
- 使用 Parcel watcher utility host 改进工作区监听，提升大型工作区可靠性
- 修复 Markdown 代码块滚动条抖动、侧边栏历史分页卡住，以及设置保存 payload clone 问题

## v1.0.6-beta.5 (2026-06-11)
- Fixed packaged app startup by bundling the OpenDAL native binding needed by cloud sync
- 修复打包应用启动问题，补齐云同步所需的 OpenDAL native binding

## v1.0.6-beta.4 (2026-06-11)
- Migrated cloud sync to OpenDAL and improved R2 setup for more reliable S3-compatible backups
- Fixed agent runtime FFF loading from unpacked app builds and cleaned up logging, skill IO, and status bar behavior
- 将云同步迁移到 OpenDAL，并优化 R2 设置，让 S3 兼容备份更可靠
- 修复 Agent 运行时在 unpacked app 构建中的 FFF 加载，并清理日志、skill IO 与状态栏行为

## v1.0.6-beta.3 (2026-06-10)
- Added AWS Bedrock profile authentication support for easier account and credential switching
- Improved agent runtime node discovery with FFF search and refreshed AI SDK packages plus bundled resources
- Fixed Anthropic reasoning controls so supported thinking settings stay available after provider data refreshes
- Fixed AWS provider styling consistency in the provider configuration UI
- 新增 AWS Bedrock profile 认证支持，方便切换账号与凭据
- 改进 Agent 运行时节点发现，使用 FFF 搜索，并刷新 AI SDK 依赖与内置资源
- 修复 Anthropic 推理控制，让支持的 thinking 设置在 Provider 数据刷新后仍保持可用
- 修复 AWS Provider 配置界面的样式一致性

## v1.0.6-beta.2 (2026-06-08)
- Fixed release CI tooltip module resolution so macOS release builds can complete reliably
- 修复发布 CI 中 tooltip 模块解析问题，让 macOS 发布构建可稳定完成

## v1.0.6-beta.1 (2026-06-08)
- Added S3-compatible cloud backup sync for more flexible cross-device data backup
- Improved Dify knowledge import compatibility with the latest `retrieval_model` schema
- Refreshed bundled provider and ACP registry data for current model and agent availability
- 新增 S3 兼容云备份同步，让跨设备数据备份更灵活
- 优化 Dify 知识库导入兼容性，适配最新 `retrieval_model` schema
- 刷新内置 Provider 与 ACP registry 数据，更新模型和 Agent 可用性

## v1.0.5 (2026-06-05)
- Added scheduled tasks, agent progress todos, session transfer, session tape memory, and remote `/agent` commands for more persistent agent workflows
- Added OpenAI-compatible video generation, tool result image previews, remote image delivery, and richer TTS model routing controls
- Added provider configuration import for CC Switch and external tools, plus refreshed bundled provider data to 142 providers and 6,964 models
- Added encrypted SQLite database storage and a safer settings Danger Zone reset flow
- Added the workspace file tree sidebar, richer Git diff rendering, sidebar theme and chat shortcut controls, and a cleaner new-thread input transition
- Improved chat readability and performance with automatic activity collapsing, merged activity groups, content-visibility message windowing, and smoother streaming
- Improved ACP v1 and remote-control reliability with stronger session handling, diagnostics, alias resolution, media delivery, and working-directory errors
- Fixed macOS foreground identity, provider capability handling, browser recovery errors, startup warning noise, floating button persistence, and session list behavior
- 新增定时任务、Agent 进度 todo、会话转移、Session Tape Memory 和远程 `/agent` 命令，让 Agent 工作流更持久可控
- 新增 OpenAI 兼容视频生成、工具结果图片预览、远程图片投递和更完整的 TTS 模型路由控制
- 新增 CC Switch 与外部工具的 Provider 配置导入，并刷新内置 Provider 数据至 142 个 Provider、6,964 个模型
- 新增 SQLite 数据库加密存储，并让设置里的 Danger Zone 重置流程更安全
- 新增工作区文件树侧栏、更丰富的 Git diff 渲染、侧栏主题与聊天快捷键控制，以及更清爽的新会话输入框过渡
- 通过活动自动折叠、活动组合并、content-visibility 消息窗口和更平滑的流式渲染，提升聊天可读性与性能
- 提升 ACP v1 与远程控制可靠性，强化会话处理、诊断、别名解析、媒体投递和工作目录错误处理
- 修复 macOS 前台身份、Provider 能力处理、浏览器恢复错误、启动告警噪声、浮动按钮位置持久化和会话列表行为

## v1.0.5-beta.8 (2026-06-02)
- Added a collapsible workspace file tree sidebar and an animated theme toggle in the app sidebar
- Added automatic chat activity collapsing so completed reasoning and tool-call work stays easier to scan
- Improved ACP v1 reliability with stronger capability handling, session persistence, terminal behavior, diagnostics, and protocol coverage
- Fixed model capability handling for temperature controls and provider database budget sentinels
- 新增可折叠的工作区文件树侧栏和应用侧栏动态主题切换按钮
- 新增聊天活动自动折叠，让完成后的思考和工具调用内容更易扫读
- 提升 ACP v1 可靠性，完善能力处理、会话持久化、终端行为、诊断和协议覆盖
- 修复温度控制和 Provider 数据库预算特殊值的模型能力处理

## v1.0.5-beta.7 (2026-06-01)
- Added agent session transfer so chats can be preserved or moved when changing agent ownership
- Added a richer workspace Git diff panel rendering experience
- Improved NewAPI routing, AI SDK system prompt handling, image-capable model switching, and plan model styling
- Fixed workspace file reference insertion, floating button position persistence, and collapsed sidebar agent expansion
- 新增 Agent 会话转移能力，让切换 Agent 归属时可以保留或移动聊天
- 新增更完整的工作区 Git diff 面板渲染体验
- 优化 NewAPI 路由、AI SDK system prompt 处理、图片能力模型切回聊天和计划模型样式
- 修复工作区文件引用插入、浮动按钮位置持久化和折叠侧边栏 Agent 展开问题

## v1.0.5-beta.6 (2026-05-29)
- Added `/agent` commands across remote-control channels so remote conversations can switch agents more easily
- Added tool result image previews and remote image delivery for richer agent output
- Added skill draft confirmation cards with view, install, and discard actions, plus Top P generation controls
- Improved ACP agent alias resolution and remote workdir error handling
- Fixed agent exec utility host startup failures, prerelease upgrade channel handling, startup warning noise, and inline stream auto-follow jitter
- 新增远程控制渠道的 `/agent` 命令，让远程会话更方便地切换 Agent
- 新增工具结果图片预览与远程图片投递，完善 Agent 输出展示
- 新增带查看、安装、丢弃操作的 Skill 草稿确认卡，并加入 Top P 生成设置
- 优化 ACP Agent 别名解析和远程工作目录错误处理
- 修复 Agent exec utility host 启动失败、预发布渠道升级、防降级、启动告警噪声和流式输出底部抖动问题

## v1.0.5-beta.5 (2026-05-27)
- Added scheduled tasks for recurring agent work
- Added high-priority language support and completed missing locale keys for broader localization coverage
- Simplified the data settings Danger Zone entry so reset choices stay inside the confirmation dialog
- Fixed MiMo Pro TTS routing so it uses chat-compatible provider behavior
- Preserved paired Feishu users across remote-control state updates
- 新增定时任务能力，支持周期性的 Agent 工作
- 新增高优先级语言支持，并补齐缺失的本地化 keys，扩大多语言覆盖
- 简化数据设置中的 Danger Zone 入口，将具体重置选项收进确认弹窗
- 修复 MiMo Pro 的 TTS 路由，使其使用兼容聊天的 Provider 行为
- 修复飞书远程控制状态更新时配对用户被丢失的问题

## v1.0.5-beta.4 (2026-05-25)
- Added session tape memory to persist and compress agent conversation history more reliably
- Synced CUA driver to v0.2.0 with diagnostic tools and improved app launching
- Telegram replies now render Markdown as HTML for proper formatting
- Improved agent steer execution responsiveness
- Updated AI SDK packages and refreshed bundled provider registry data
- 新增 Session Tape Memory，更可靠地持久化和压缩 Agent 会话历史
- 同步 CUA driver 至 v0.2.0，新增诊断工具并改进应用启动能力
- Telegram 回复现在将 Markdown 渲染为 HTML，格式展示更准确
- 提升 Agent steer 执行的响应性
- 更新 AI SDK 依赖并刷新内置 Provider registry 数据

## v1.0.5-beta.3 (2026-05-22)
- Added encrypted SQLite database storage to strengthen local data protection
- Improved onboarding guide handoff by refreshing state after setup transitions
- Refined onboarding spotlight rendering with SVG paths and fixed panel stacking and hover performance issues
- 新增 SQLite 数据库加密存储，增强本地数据保护
- 优化引导流程交接，在设置切换后刷新状态
- 优化引导高亮的 SVG path 渲染，并修复面板层级与 hover 性能问题

## v1.0.5-beta.2 (2026-05-21)
- Added provider configuration import with preview, validation, conflict handling, and localized settings UI
- Added CC Switch configuration import and broader provider import path discovery for smoother migration from external tools
- Added a hero transition for the chat input on new threads and refined chat overlay/sidebar styling for a cleaner first-run flow
- Improved session list behavior with stable alphabetical ordering and more predictable pinning
- Added Feishu thing reactions and tightened Feishu remote-control runtime handling
- 新增 Provider 配置导入，支持预览、校验、冲突处理和本地化设置界面
- 新增 CC Switch 配置导入，并扩展 Provider 导入路径发现，方便从外部工具迁移
- 新增新会话聊天输入框的 hero 过渡，并优化聊天浮层与侧边栏样式，让首次使用流程更清爽
- 优化会话列表行为，保持稳定的字母排序和更可预期的置顶表现
- 新增飞书 thing 表情互动，并加强飞书远程控制运行时处理

## v1.0.5-beta.1 (2026-05-19)
- Added an agent progress todo tool with floating progress UI and plan message rendering so long-running agent work is easier to track
- Added OpenAI-compatible video generation with model settings, generated video message rendering, and provider runtime support
- Improved TTS routing and Gemini TTS behavior with unified model settings, provider metadata, and stronger runtime coverage
- Improved Feishu plugin packaging with platform bundles, release workflow support, and updated packaging documentation
- Updated TypeScript native preview, vue-tsgo, provider registry, and ACP registry data for current tooling and runtime compatibility
- Fixed image-route chat budget handling so generated image requests avoid unnecessary context budget failures
- 新增 Agent 进度 todo 工具、浮动进度界面和计划消息渲染，让长时间 Agent 工作更容易跟踪
- 新增 OpenAI 兼容的视频生成能力，包含模型设置、生成视频消息渲染和 Provider 运行时支持
- 优化 TTS 路由和 Gemini TTS 表现，补齐统一模型设置、Provider 元数据和更强的运行时覆盖
- 优化飞书插件打包，支持平台 bundle、发布 workflow，并更新插件打包文档
- 更新 TypeScript native preview、vue-tsgo、Provider registry 和 ACP registry 数据，提升当前工具链与运行时兼容性
- 修复图片路线的聊天预算处理，让生成图片请求避免不必要的上下文预算失败

## v1.0.4 (2026-05-15)
- Added guided onboarding, voice input transcription, and a redesigned settings control center to make first setup and daily configuration easier
- Added agent image generation, OpenAI image settings, Mac computer use, manual compaction, and side panel fullscreen controls for more capable agent workflows
- Added Mistral, Xiaomi Token Plan regions, refreshed provider data, and improved model capability controls for broader model access
- Improved remote control across Feishu, Weixin, Discord, QQ Bot, Telegram, and WeChat iLink with richer media delivery and steadier streamed replies
- Improved ACP and agent runtime reliability with safer working-directory handling, context budgeting, session routing, tool output limits, and persisted turn metadata
- Improved chat and workspace responsiveness with smoother Markdown streaming, older-message pagination, YoBrowser activity feedback, and more native desktop interactions
- Hardened plugin MCP isolation, SVG and external-link handling, provider verification, config import compatibility, and SQLite upgrade recovery
- Updated bundled runtimes, AI SDK patch versions, Markstream rendering, provider registry data, and release packaging support for stable builds
- 新增引导式上手、语音输入转写和重新设计的设置控制中心，让首次配置与日常设置更顺手
- 新增 Agent 图片生成、OpenAI 图片设置、Mac 电脑使用、手动压缩和侧边栏全屏控制，提升 Agent 工作流能力
- 新增 Mistral、小米 Token Plan 多区域支持，刷新 Provider 数据，并优化模型能力控制，扩展模型接入范围
- 优化飞书、微信、Discord、QQ Bot、Telegram 与 WeChat iLink 远程控制，支持更丰富的媒体投递和更稳定的流式回复
- 优化 ACP 与 Agent 运行时可靠性，包括工作目录保护、上下文预算、会话路由、工具输出限制和 turn 元数据持久化
- 优化聊天与工作区响应表现，改进 Markdown 流式渲染、历史消息分页、YoBrowser 活动反馈和更原生的桌面交互
- 加强 Plugin MCP 隔离、SVG 与外部链接处理、Provider 验证、配置导入兼容性和 SQLite 升级恢复
- 更新内置运行时、AI SDK patch 版本、Markstream 渲染、Provider registry 数据与发布打包支持，面向稳定构建

## v1.0.4-beta.8 (2026-05-12)
- Added a redesigned settings control center with overview cards, grouped navigation, settings activity, and refined MCP, provider, and data panels
- Added a fullscreen toggle for the side panel and improved layout responsiveness across side panel and workspace views
- Added an isolated Feishu plugin settings surface with credential management, MCP presets, and plugin-owned MCP servers hidden from global MCP settings
- ACP client runtime now has clearer connection and session routing, debug logging, path guarding, and persisted turn metadata for steadier ACP sessions
- Weixin remote control now delivers generated images and avoids leaving silent pending interactions behind
- Feishu remote replies now send post payloads with the expected message shape
- Agent failed-message context is preserved more consistently after compaction and context-pressure errors
- Updated AI SDK patch versions and refreshed bundled provider and ACP registry data for fresher runtime compatibility
- 设置页升级为控制中心，新增概览卡片、分组导航、设置活动记录，并优化 MCP、Provider 与数据设置面板
- 新增侧边栏全屏切换，并优化侧边栏与工作区视图的布局响应表现
- 新增隔离的飞书插件设置页，支持凭证管理、MCP 预设，并从全局 MCP 设置中隐藏插件自有 MCP server
- ACP client runtime 现在具备更清晰的连接与会话路由、调试日志、路径保护和 turn 元数据持久化，让 ACP 会话更稳定
- 微信远程控制现在可以发送生成图片，并避免留下静默的 pending 交互
- 飞书远程回复现在会按预期消息结构发送 post payload
- Agent 在上下文压缩和上下文压力错误后，会更稳定地保留失败消息上下文
- 更新 AI SDK patch 版本，并刷新内置 Provider 与 ACP registry 数据，提升运行时兼容性新鲜度

## v1.0.4-beta.7 (2026-05-11)
- Added Mistral as a built-in provider, including model icons, provider catalog support, and deeplink handling
- Agent runs now budget tool schemas and tool output more defensively, reducing oversized context failures and follow-up stalls
- Context-window overflow errors now include budget diagnostics and try pressure recovery before failing oversized requests
- Feishu remote control replies now use optimized Markdown posts for headings, tables, lists, code blocks, and streamed updates
- Markdown streaming now stays smooth while messages are loading without leaving completed content in a streaming state
- Upgraded markstream-vue to 0.0.14-beta.8 for improved Markdown rendering behavior
- Agent terminal execution is steadier when shells, working directories, or context compaction need fallback handling
- Disabled providers no longer trigger verification requests from settings screens
- Plugin MCP servers now keep their lifecycle more isolated, improving start/stop behavior and built-in plugin visibility
- 新增 Mistral 内置 Provider，补齐模型图标、Provider 目录与 deeplink 支持
- Agent 运行会更谨慎地预算工具 schema 与工具输出，减少上下文过大和后续执行卡住的问题
- 上下文窗口溢出错误现在会带上预算诊断，并在失败前尝试恢复上下文压力
- 飞书远程控制回复改用优化后的 Markdown post，改善标题、表格、列表、代码块和流式更新
- Markdown 流式渲染只在消息加载中保持平滑，完成后的内容不会继续停留在流式状态
- markstream-vue 升级到 0.0.14-beta.8，改善 Markdown 渲染表现
- 当 shell、工作目录或上下文压缩需要 fallback 时，Agent 终端执行更稳定
- 设置页不会再对已禁用的 Provider 发起验证请求
- Plugin MCP server 的生命周期隔离更清晰，启动、停止和内置插件展示更可靠

## v1.0.4-beta.6 (2026-05-09)
- Agents can now generate images right inside chat, with OpenAI image settings available when you want more control
- Image previews and image actions feel smoother, especially around generated results and tool output
- Long conversations should feel lighter when you scroll back through older messages
- Sync and import are more forgiving when settings come from a different app version
- Mac computer use got a couple of driver updates, so window handling, clicking, and app control should be steadier
- Fixed a handful of everyday annoyances around Ollama, provider search, Windows command output, search docs, and empty computer-use settings messages
- Agent 现在可以直接在聊天里生成图片；需要细调时，也能设置 OpenAI 图片生成选项
- 图片预览和图片操作更顺了一些，生成结果和工具输出里的图片都更好处理
- 长对话回看历史时会轻快一点，旧消息加载不再那么吃劲
- 设置同步和导入更宽容了，从不同版本带来的备份也更稳
- Mac 电脑使用能力升级了几轮驱动，窗口处理、点击和控制应用会更稳
- 修了一批日常小毛病，包括 Ollama、模型服务商搜索、Windows 命令输出、搜索文档和电脑使用设置里的空提示

## v1.0.4-beta.5 (2026-05-04)
- Added Mac computer use capability for enhanced desktop automation
- Added launch at login and access controls for better app startup management
- Enhanced agent capabilities with improved model source derivation
- Upgraded markstream-vue for better stream rendering performance
- Fixed disabled provider models still appearing in model selection
- Fixed DeepSeek empty reasoning content handling
- Fixed file join failures in chat flows
- 新增 Mac 电脑使用功能，增强桌面自动化能力
- 新增开机启动与访问控制，优化应用启动管理
- 增强 Agent 功能，优化模型源选择逻辑
- 升级 markstream-vue，提升流式渲染性能
- 修复已禁用供应商模型仍在模型选择中显示的问题
- 修复 DeepSeek 空推理内容处理
- 修复聊天流程中的文件连接失败问题

## v1.0.4-beta.4 (2026-04-29)
- Added model fetching fallbacks for Anthropic and Gemini so provider model lists recover more reliably
- Added Xiaomi Token Plan providers for CN, SGP, and AMS regions
- Enhanced DeepSeek V4 compatibility across provider and model workflows
- Improved active chat input routing and tool-call image previews for clearer chat workflows
- Fixed agent and ACP workspace propagation, interleaved tool streams, and context budgeting for tool schemas
- 新增 Anthropic 与 Gemini 模型拉取 fallback，提升 Provider 模型列表恢复稳定性
- 新增小米 Token Plan 的 CN、SGP 与 AMS 区域 Provider
- 增强 DeepSeek V4 在 Provider 与模型流程中的兼容性
- 优化当前聊天输入路由与工具调用图片预览，让聊天流程更清晰
- 修复 Agent 与 ACP 工作区传递、交错工具流以及工具 schema 上下文预算处理

## v1.0.4-beta.3 (2026-04-27)
- Fixed attachment date metadata transfer across IPC payloads so attachment records stay valid in chat flows
- 修复附件日期元数据在 IPC 载荷中的传递，确保聊天流程中的附件记录保持有效

## v1.0.4-beta.2 (2026-04-27)
- Preserved interleaved reasoning output so mixed reasoning and answer streams stay in the correct order
- Updated the Markstream renderer to the stable 0.0.13 release for more reliable Markdown streaming
- Improved chat message transitions, sidebar updates, and side panel rendering performance
- Fixed RTK and built-in knowledge configuration status handling across MCP tool setup flows
- 保留交错 reasoning 输出顺序，确保 reasoning 与正文混合流式内容按预期展示
- 将 Markstream 渲染器更新到稳定版 0.0.13，提升 Markdown 流式渲染可靠性
- 优化聊天消息动效、侧边栏更新与侧边面板渲染性能
- 修复 RTK 与内置知识库配置状态处理，完善 MCP 工具配置流程

## v1.0.4-beta.1 (2026-04-25)
- Improved remote control media delivery across Discord, Feishu, QQ Bot, Telegram, and WeChat iLink, including block streaming and file handling
- Fixed ACP working directory propagation for remote executions so agent commands run in the intended workspace
- Added batch model status updates to reduce provider model list churn and keep model management more responsive
- Hardened renderer model capability detection, external URL opening, and SVG sanitization against stale state and unsafe links
- Fixed RTK runtime startup when the expected hook is missing, improving agent runtime resilience on affected installs
- 优化 Discord、飞书、QQ Bot、Telegram 与微信 iLink 的远程控制媒体投递，完善块流式输出与文件处理
- 修复远程执行中的 ACP 工作目录传递，确保 agent 命令在预期工作区运行
- 新增模型状态批量更新，减少 Provider 模型列表抖动并提升模型管理响应速度
- 加强渲染端模型能力检测、外部链接打开与 SVG 清理，避免过期状态和不安全链接
- 修复缺少预期 hook 时 RTK runtime 启动失败的问题，提升受影响安装环境下的 agent runtime 韧性

## v1.0.3 (2026-04-24)
- Added DeepSeek V4 series model support and refreshed provider model data for more complete default model availability
- Migrated model requests to the AI SDK runtime for more consistent provider behavior, streaming, prompt cache, and tool calling
- Expanded remote control into a unified multi-channel setup with Discord, QQ Bot, and WeChat iLink support
- Added project workspace directories, privacy mode, inline chat session renaming, long user message collapse, and improved new chat entry behavior
- Added NewAPI and Astraflow (ModelVerse) provider support, richer model capability controls, request timeout settings, and more reliable model list management
- Improved desktop security, startup responsiveness, embedded browser resizing, image paste submission, Gemini compatibility, and SQLite upgrade recovery
- Added Sharp native package hoisting to keep image processing dependencies available in release builds
- 新增 DeepSeek V4 系列模型支持，并刷新 Provider 模型数据，提升默认模型可用性覆盖
- 将模型请求迁移到 AI SDK 运行时，提升 Provider 行为、流式输出、Prompt Cache 与工具调用一致性
- 远程控制升级为统一多渠道配置，新增 Discord、QQ Bot 与微信 iLink 支持
- 新增项目工作区目录、隐私模式、会话内联重命名、长用户消息折叠，并优化新建会话入口体验
- 新增 NewAPI 与 Astraflow（ModelVerse）Provider，补充模型能力控制、请求超时配置与更稳定的模型列表管理
- 提升桌面端安全性、启动响应、内嵌浏览器尺寸调整、图片粘贴提交、Gemini 兼容性与 SQLite 升级恢复稳定性
- 增加 Sharp 原生包 hoist 配置，确保图片处理依赖在 release 构建中可用

## v1.0.3-beta.6 (2026-04-22)
- Added model initialization in settings so ModelSelect respects the current chat mode and restores default model controls more reliably
- Added ACP registry icon request handling in the floating widget to improve agent icon rendering and related session visuals
- Simplified YoBrowser host readiness handling to keep the embedded browser lifecycle more predictable
- 新增设置页模型初始化流程，使 ModelSelect 更准确地遵循当前聊天模式，并提升默认模型配置恢复稳定性
- 新增悬浮组件中的 ACP registry 图标请求处理，优化 Agent 图标渲染与相关会话视觉表现
- 精简 YoBrowser host readiness 处理逻辑，提升内嵌浏览器生命周期的可预测性

## v1.0.3-beta.5 (2026-04-22)
- Added privacy mode and inline chat session renaming to improve workspace discretion and session organization
- Added request timeout controls with a higher default range, and refined Kimi fixed-temperature plus Gemini v1beta compatibility handling
- Improved startup and runtime responsiveness through asynchronous icon loading, store initialization cleanup, and more stable navigation payload normalization
- Hardened desktop security by enabling Electron context isolation and disabling node integration for embedded web contents
- Fixed several workflow regressions across trackpad scrolling, new thread entry visibility, project clearing, timeout propagation, and upgraded SQLite/provider recovery
- 新增隐私模式与会话内联重命名，提升工作区信息保护和会话整理效率
- 新增请求超时配置并扩展默认范围，同时优化 Kimi 固定温度策略与 Gemini v1beta 兼容处理
- 通过异步图标加载、store 初始化清理与导航载荷规范化，改善启动速度和运行时响应性
- 强化桌面端安全基线，为内嵌 Web 内容启用 Electron context isolation 并关闭 node integration
- 修复触控板滚动、新建会话入口显隐、项目清空选择、超时参数传递，以及升级后 SQLite/provider 恢复等多项流程问题

## v1.0.3-beta.4 (2026-04-19)
- Recovered missing SQLite `deepchat_sessions` columns on upgraded installs to restore stable session persistence
- 修复升级安装后 SQLite `deepchat_sessions` 缺失列的问题，恢复会话持久化稳定性

## v1.0.3-beta.3 (2026-04-18)
- Added Anthropic temperature support in model capability controls
- Added `none` and `xhigh` reasoning effort options for supported models
- Improved sidebar session pin feedback and stabilized session group identity handling
- Refined app update installation by cleaning up floating windows before relaunch
- Added Astraflow (ModelVerse) provider support and removed the deprecated Laoshi provider
- Added project-based workspace directories with drag-and-drop setup support
- Enhanced the floating agent widget to support all agents with more stable session handling
- Improved Anthropic reasoning routing and capped derived max token defaults for safer model setup
- 为模型能力配置补充 Anthropic temperature 支持
- 为受支持模型新增 `none` 与 `xhigh` reasoning effort 选项
- 优化侧栏会话 pin 反馈，并稳定会话分组标识处理
- 在应用更新安装前清理悬浮窗口，提升升级流程稳定性
- 新增 Astraflow（ModelVerse）Provider 支持，并移除已废弃的 Laoshi Provider
- 新增基于项目目录的工作区管理能力，并支持拖拽接入工作区
- 增强悬浮 Agent 按钮，支持全部 Agent 并提升会话管理稳定性
- 优化 Anthropic reasoning 路由，并限制推导出的默认 max tokens，降低模型配置风险

## v1.0.3-beta.2 (2026-04-15)
- Expanded remote control into a unified multi-channel setup with Discord, QQ Bot, and WeChat iLink support
- Added default collapsing for long user messages so dense chats stay readable while attachments remain fully visible
- Polished the new conversation entry flow with a persistent collapsed-sidebar `+` action and a shorter default input box
- Improved streaming responsiveness by reducing renderer reflow and translate popup overhead during live updates
- Fixed ACP terminal permission approval bridging so streamed permission requests stay intact during execution
- 远程控制升级为统一多渠道配置流程，新增 Discord、QQ Bot 与微信 iLink 支持
- 为超长用户消息加入默认折叠，保留附件完整展示，提升长会话可读性
- 打磨新建会话入口体验，在折叠侧栏下保留常驻 `+` 按钮，并缩短默认输入框高度
- 降低流式更新期间的渲染回流与翻译弹窗开销，提升消息流动顺滑度
- 修复 ACP 终端权限审批桥接流程，保证执行期间的流式权限请求信息完整传递

## v1.0.3-beta.1 (2026-04-11)
- Migrated model requests to the AI SDK runtime, improving prompt cache behavior, provider consistency, and streaming stability
- Added NewAPI provider support and refined compatible endpoint configuration
- Improved model management with more stable provider toggles and synchronized Ollama selectable model status
- Added `skill_view` draft flow and automatic tool activation after skill previews to smooth skill setup
- Enhanced Markdown and workspace link navigation, added sidebar panel toggle hotkeys, and fixed artifact viewer sizing in the side panel
- 将模型请求迁移到 AI SDK 运行时，进一步改善 Prompt Cache 表现、Provider 一致性与流式稳定性
- 新增 NewAPI Provider 支持，并完善兼容端点配置体验
- 改进模型管理，修复 Provider 模型开关稳定性并同步 Ollama 可选模型状态
- 新增 `skill_view` 草稿流，并在技能预览后自动激活工具，减少技能接入摩擦
- 优化 Markdown 与工作区链接跳转体验，新增侧栏面板切换快捷键，并修复侧边栏制品预览高度问题

## v1.0.2 (2026-04-08)
- Added provider model list filtering and sorting, and now remembers the sidebar session grouping mode
- Added ACP Agent uninstall support and refined provider prompt cache configuration
- Improved remote delivery ordering for Telegram and Feishu, and fixed db-backed model list sync stability
- Refined dashboard and settings responsiveness, and fixed auto compact settings persistence
- 新增 Provider 模型列表筛选排序能力，并记住侧边栏会话分组方式
- 新增 ACP Agent 卸载支持，并完善 Provider Prompt Cache 配置体验
- 优化 Telegram 与 Feishu 远程消息投递顺序，修复数据库驱动模型列表同步稳定性
- 改进仪表盘与设置页响应式布局，并修复自动压缩设置保存问题

## v1.0.1 (2026-04-02)
- Added in-chat search and Spotlight global search for faster access to messages and app entry points
- Improved the provider database refresh flow and added manual model config refresh
- Updated the Markdown renderer preprocessing flow to improve rendering stability
- Fixed rate limit handling to reduce failures and degraded request experience
- 新增会话内搜索与 Spotlight 全局搜索，方便快速定位历史消息与应用入口
- 优化 Provider 数据库刷新流程，支持手动刷新模型配置
- 更新 Markdown 渲染器预处理逻辑，提升消息渲染稳定性
- 修复速率限制处理问题，减少请求受限时的异常体验

## v1.0.0 (2026-03-31)
- DeepChat 1.0 正式发布：完成全新 Agent 架构切换，统一 DeepChat Agent 与 ACP Agent 主流程，并内置 DimCode Agent
- 新增远程控制能力矩阵：支持 Telegram、Feishu 与 ACP Agent Remote，补齐权限消息、流式块渲染与工作目录选择
- 强化工作流与工具链：支持 RTK 工具调用、Environments、Provider Deeplink 导入、Workspace 拖拽引用与 DeepChat Sub Agent 协作
- 持续打磨桌面端体验：新增浮动窗口、用户仪表盘、自动压缩控制，并优化侧边栏、悬浮按钮、状态栏与工具调用交互
- 完成正式版稳定性收敛：修复 HTML 预览、主题同步、消息标题选择、会话工作目录、MCP 生命周期与历史序列化等问题

## v1.0.0-beta.7 (2026-03-27)
- 新增 Novita AI LLM 提供商接入
- 新增 Provider 配置导入能力（Deeplink 导入）
- 新增 Feishu Bot 远端接入能力
- 改进悬浮窗与侧边栏交互体验：SessionItem 由右键菜单切换为 hover/浮层交互，浮动按钮 hover 与透明度细节优化
- 修复消息标题选择与 MCP 生命周期相关稳定性问题，并清理已过期 MCP Server

## v1.0.0-beta.6 (2026-03-24)
- 新增 Telegram Remote Control，可通过 Telegram 远程查看与驱动会话，远程控制配置也已接入设置页
- 统一 DeepChat Agent 与 ACP Agent 的 Agent 能力和入口，补齐欢迎页、本地化文案与默认配置，整体使用路径更一致
- 优化会话默认工作目录传递，修复 Agent / ACP / Skills 在 session workdir 继承上的问题
- 强化启动与工具输出稳定性，修复 Splash 窗口显示时机，并为大体量工具输出增加保护与批处理适配
- 移除过时 MCP UI 支持，修复 OpenAI Responses 历史序列化问题，同时继续打磨状态同步与路由细节

## v1.0.0-beta.5 (2026-03-22)
- 优化启动 Splash 窗口与 ACP 配置加载提示，启动过程更直观
- 支持 ACP Registry 搜索安装与 ACP 模型选择，ACP Agent 配置体验继续完善
- 新增会话 steer / queue 能力，支持待发送消息排队、转向与恢复处理
- 打磨工具调用卡片、状态栏控制与更新入口，整体交互更顺手
- 修复 OpenAI Compatible MCP 工具、interleaved thinking，以及队列与 stop 状态同步等问题

## v1.0.0-beta.4 (2026-03-18)
- 新增浮动窗口，全新效果一目了然
- 增加用户仪表盘，token使用一目了然
- 重构内建工具链，支持 RTK 工具调用，控制和性能都有提升
- 新增 Environments 设置，方便为不同场景管理独立运行配置
- 修复全新安装时 SQLite 迁移冲突问题，提升首次启动稳定性

## v1.0.0-beta.3 (2026-03-18, withdrawn)
- 新增浮动窗口，全新效果一目了然
- 增加用户仪表盘，token使用一目了然
- 重构内建工具链，支持 RTK 工具调用，控制和性能都有提升
- 统一 Workspace 生命周期刷新，清理旧代码，提升整体稳定性

## v1.0.0-beta.2 (2026-03-13)
- 新增自动压缩控制，可在设置中配置会话摘要压缩行为
- 优化 Yo Browser 生命周期与迁移流程，提升稳定性
- 强化 Skills 运行时执行安全，并补齐欢迎页自定义能力
- 修复多项界面问题，包括 Agent 文案对齐、语音输入按钮显示与悬浮按钮细节

## v1.0.0-beta.1 (2026-03-09)
- 全新 Agent 架构：重构 Agent UI 与 Agent Loop，模块化流处理，统一代码路径
- 移除 Chat 模式：简化模式选择，仅保留 Agent 和 ACP Agent 两种模式
- 默认模型配置系统：新增默认模型与默认视觉模型全局设置
- 内置 DimCode Agent：预置 ACP Agent，开箱即用的代码助手

## v0.5.8 (2026-02-09)
- OpenAI 默认改为 Responses API
- 支持了 Telegram/Discord/Confirmo 通知
- 支持任务生命周期 hooks
- 修复少量 Bug

## v0.5.7 (2026-02-05)
- 完善 Skills 支持
- Agent 现在可以生成可交互的提问信息
- 增加 Voice.ai 为新供应商
- 修复大量 Bug

## v0.5.6-beta.5 (2025-01-16)
- 全新 Skills 管理系统，支持技能安装、同步与多平台适配
- 新增 o3.fan 提供商、优化工具调用（大型调用卸载、差异块展示、权限管理）、性能提升（消息列表虚拟滚动、流式事件批处理调度）
- 修复多项问题：Ollama 错误处理、滚动定位、聊天输入高度、macOS 全屏等
- All-new Skills management system with installation, sync, and multi-platform adapters
- Added o3.fan provider, enhanced tool calls (offloading, diff blocks, permissions), performance boost (message list virtual scrolling, batched stream scheduling)
- Fixed multiple issues: Ollama error handling, scroll positioning, chat input height, macOS fullscreen, etc.

## v0.5.6-beta.4 (2025-12-30)
- 全面重构 Agent 与会话架构：拆分 agent/session/loop/tool/persistence，替换 Thread Presenter 为 Session Presenter，强化消息压缩、工具调用、持久化与导出
- 增强搜索体验：新增 Search Presenter 与搜索提示模板，完善搜索助手与搜索引擎配置流程
- 加固权限与数据：新增命令权限缓存/服务，更新模型与提供商数据库，并补充多语言 i18n 文案
- Agent and session architecture refactor (agent/session/loop/tool/persistence) with Session Presenter replacing Thread Presenter to improve compression, tool calls, persistence, and exports
- Better search experience via new Search Presenter and prompt templates, refining the search assistant and engine setup
- Hardened permissions and data updates with command permission cache/service, refreshed provider/model DB, and broader i18n coverage

## v0.5.6-beta.3 (2025-12-27)
- 全新 Agent Mode，支持 RipGrep 等数十项新特性
- 全新子会话概念，随时针对会话中任意消息单独讨论
- 修复一些已知问题
- ACP Agent 可以直接使用软件里面配置的 MCP
- All-new Agent Mode with dozens of new features, including RipGrep
- New sub-session concept: discuss any message in a conversation at any time
- Fixed some known issues
- ACP Agent can directly use the MCP configured in the app

## v0.5.6-beta.1 (2025-12-23)
- Markdown 优化，修复列表元素异常
- 修复 Ollama 视觉模型图片格式
- Improved Markdown rendering, fixed list element issues
- Fixed Ollama vision model image format

## v0.5.5 (2025-12-19)
- 全新 Yo Browser 功能，让你的模型畅游网络
- All-new Yo Browser lets your model roam the web

## v0.5.3 (2025-12-13)
- 优化 ACP 体验,增加 ACP 调试能力
- 增加了自定义软件字体能力
- add acp process warmup and debug panel
- add font settings
- add Hebrew (he-IL) Translation
