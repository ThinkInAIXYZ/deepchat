# macOS 原生客户端 RFC

状态：规划中，待产品确认

## 背景

DeepChat 当前以 Electron/Vue 作为三平台桌面壳。Rust `deepchat-dim-host` 已承担 agent、provider connection、凭证引用解析、native session storage、media、memory、MCP、插件 hooks、迁移与同步等核心能力。产品目标是以 Swift/SwiftUI 原生 macOS 客户端替代 macOS Electron 壳，同时保持 Linux 和 Windows 的 Electron 实现。

## 目标

- 用原生 macOS Swift 客户端替代 macOS Electron 客户端。
- 保持现有完整产品功能，不提供 Electron fallback；功能缺口必须显式列出并单独决策。
- Swift 客户端直接启动、管理并监督 `deepchat-dim-host`。
- 设计新的、稳定、可版本化的 Swift ↔ Rust desktop host 协议，不复用 Electron IPC。
- 保留现有 bundle ID、产品版本号和发布渠道，使 Electron 用户可以升级到 Swift 版本。
- 支持 Electron → Swift 一次性迁移，包括旧 `chat.db`、provider 配置和历史凭证。
- 支持 Intel 与 Apple Silicon，发布 universal binary。
- 采用符合 Apple 平台习惯的 SwiftUI/AppKit 设计，不要求像素级复刻 Vue UI。
- 维持 Linux/Windows Electron 路线不变。

## 非目标

- 不保留 macOS Electron fallback。
- 不支持 Swift → Electron 回退。
- 不允许通过共享数据库绕过 Rust/桌面所有权边界。
- 不允许 UI 直接访问凭证、SQLite、native profile、文件系统或 provider 网络。
- 不在本 RFC 中实现 Swift 客户端、Rust 协议或迁移代码。

## 关键决策

### 桌面运行时

Swift App 是 macOS 桌面事实拥有者，负责窗口、菜单、生命周期、用户授权、Keychain 访问、更新和原生权限。Rust host 负责 agent/dim 能力及其 native storage。Swift 与 Rust 之间通过新的本地 IPC/desktop host 协议通信。

当前 v1 通过本机 Unix domain socket 传输有长度前缀的 JSON 帧。Swift 在启动前读取外层 App 签名中的宿主 SHA-256 和大小，核对捆绑 helper 的内容及文件身份，再从原路径启动。Swift 经 stdin 提供随机 token。握手校验 token、协议版本、必填 product version 和 nonce，返回 nonce 及本连接获授能力，后续请求按能力分派。宿主摘要的校验发生在启动前。以下是后续协议目标。每个请求带 request id、deadline 和 cancellation id；事件带 monotonic sequence，断线后由 Swift 按最后序号恢复或重新建立投影。大文件不进入 envelope，只传递由 host 创建并校验的临时文件引用。错误分为 transport、protocol、authorization、validation、provider、storage、cancelled 和 internal 类别，禁止返回凭证、原始响应和本机敏感路径。关闭顺序为 stop accepting、cancel active work、flush durable state、acknowledge shutdown、等待进程退出；超时或崩溃由 Swift 标记为可恢复失败并重新启动。协议契约放在 Rust/Swift 共享生成源中，并通过兼容性版本规则演进。当前 Rust host 的 Unix socket gateway、token 帧和受界限 JSON framing 可作为迁移参考，但不是最终公共协议。

事件原型以单个分支的已持久化 timeline sequence 为游标，不重编号，也不包含继承分支的历史。订阅使用独立的已认证连接；`afterSequence` 为最后确认的序号（0 表示从头），首个响应给出下一序号，且必须先于任何通知；超前游标拒绝。回放与实时投递使用同一轻量元数据投影，不读取或发送消息正文、工具结果或凭证。分支观察器仅推进高水位，不等待 socket 写入。回放保留最新 4096 条；超过窗口时先发送闭区间 gap，再从窗口内继续，客户端可据此重建投影。取消订阅、断线或宿主退出都释放连接的订阅。未连接 runtime 的探针不宣告事件能力。

原型以显式启动选项在同一个 app-server 产品 profile 进程中装载 desktop listener；其认证 token 不与 Electron gateway 混用。当前 app-server 仍需要一个独立的、私有目录内的 Unix listener，原型禁止开启 WebSocket；该内部入口不是 Swift 产品协议，正式替代走 desktop listener。

### JavaScript、插件与浏览器能力

macOS 版本不保留 Node/Electron 主进程。browser overlay 使用 WKWebView，并继续通过独立来源、权限确认和受控 host bridge 隔离网页内容；不把 WKWebView 当作主应用权限边界。插件优先采用 rutis/dim plugin 方案，以 Rust plugin capability、版本握手、权限和生命周期作为事实边界。CLI/local-control 优先由 Rust 原生 control plane 提供；仍需执行 JavaScript 的兼容入口再评估 `rquickjs`、`moejs` 或受控独立 runtime。若直接提供原生转发层，必须保持现有本机调用者校验、能力范围、批准关联、文件边界和退出清理语义。

### 数据所有权

用户目录保持兼容，但 Swift 不直接把 `agent.db` 或 `dim/rust` 当作普通 UI 数据库读写。Rust/native storage 或受控迁移服务拥有 native profile；Swift 通过协议获得所需投影和操作结果。正常用户场景以 Electron → Swift 升级迁移为主，不要求长期支持两个客户端并行运行。Swift 启动时使用一个简单的 profile lock/迁移 marker：发现 Electron 正在运行或迁移未完成时，等待或提示用户退出，不进入数据库写入。开发者同时运行两个版本属于受限场景，失败时必须保持原目录不变。

### 迁移

首次 Swift 启动应检测 Electron profile，显示一次迁移确认，执行可恢复、可验证、带版本记录的迁移并在必要时重启。迁移至少覆盖：当前 `agent.db` 及 WAL/SHM、`dim/rust` native profile、旧 `chat.db`、provider/model 配置、legacy JSON fallback、凭证与 `database-security.json`。

Electron `safeStorage` 包装数据由 Swift 直接兼容读取，视为 macOS 稳定 Keychain API 和现有 SQLCipher 参数的兼容性验证项，而不是另起一套凭证迁移机制。实现前验证 Keychain 服务名、访问组、bundle identity、签名团队、Electron safeStorage backend 和 SQLCipher 参数；验证通过后按现有格式解密，不改变凭证内容。迁移仍需保留原始目录备份、校验和迁移完成标记；失败时停止并保留原始数据，不清除或猜测修复。

### 更新

Swift 与 Electron 使用同一 bundle ID、版本号和发布渠道。允许引入 Sparkle，但必须先决定 Sparkle feed、签名密钥、EdDSA 公钥分发、GitHub Release 资产布局、Electron→Swift 首次更新识别、失败回滚和 CI 公证流程。DMG/ZIP 更新资产和 universal binary 规则需要与现有发布 contract 协调。最低 macOS 版本以当前 Electron 主版本官方支持的最低 macOS 版本为基线；在实际实现前记录对应 Electron 版本、官方支持矩阵和 Sparkle/Rust 依赖的交集，不额外提高系统要求。

## 功能兼容范围

第一阶段目标包含当前产品全部功能：普通聊天、agent/ACP、MCP、provider 与账号登录、media generation、OCR、computer use、workspace、memory、plugins/skills、sync/backup、CLI/local control、多窗口、tray/menu bar、browser overlay，以及现有会话和权限语义。

功能兼容以行为契约为准，而不是 Vue 组件复刻。必须保持凭证不泄露、会话归属、流式输出、取消、恢复、历史分页、文件边界、批准状态、同步恢复和辅助功能语义。

先交付可独立验收的文字聊天闭环：原生窗口使用独立开发 profile，在不读取 Electron 用户数据的情况下配置自定义 OpenAI 兼容模型、新建/重开会话、发送与停止、读取持久化角色文本和失败状态，重启后可恢复。Swift 只调用已认证的白名单 desktop 操作，宿主复用 app-server 的产品语义，不暴露通用 RPC 或凭证读取。历史游标应用于持久化投影，不从元数据事件还原正文。此闭环不代表已经兼容旧 profile、完整 provider 库或 agent 工具交互。

配置迁移先在独立预览中验证最小闭环：用户通过系统文件选择器显式选取闭合的明文 `agent.db` 副本；导入器只读验证格式，在写入前预览支持的已启用 OpenAI-compatible provider、模型与 endpoint。用户确认所选行并按需重填 API key，通过已有配置写入边界保存；不从源库读取或导入凭证，不扫描默认目录。源文件和 sidecar 不得改变；不支持的版本、加密或非完整副本明确拒绝。重复选择只更新预览，不自动覆盖配置；此阶段不导入历史或恢复第三方登录。

### 功能与验收对照

下表按 Electron 源码中的用户入口划分。`src/main` 下的相对路径标出原有行为的实现位置；preload 的 `createBridge`、浮窗、浏览器和插件设置各有独立入口。目标中的「宿主」指产品 Rust 宿主，「App」指 Swift 原生客户端。每行列出可直接观察的验收结果，具体完成记录统一维护在 [实施计划](./plan.md)。

| 用户行为 | Electron 现有入口（`src/main/`） | 原生归属、数据流和验收边界 |
| --- | --- | --- |
| 新建、续聊、停止、归档和分支，管理 Agent 与模型 | `agent/manager`、`agent/dim/sessionRuntime.ts`、`session` | App 保管未发草稿，宿主拥有会话、指令、历史和回执；切换、重连或重启仍保持归属，已确认发送只执行一次。编辑、再生成和队列需另验并发及过期操作。 |
| 工具过程、问答、批准、委派、执行追踪 | `approval`、`agent/dim/review`、`orchestration`、`tape` | 宿主向 App 投影执行者、当前轮、请求及状态；App 回答或拒绝后按原请求执行。逐次允许、子 Agent 委派和 trace inspector 各需可审阅及脱敏的独立验收。 |
| ACP Agent 和 MCP 服务 | `agent/manager/directAcpAgentBackend.ts`、`agent/acp`、`mcp` | App 选择服务与授权，宿主管理对端、会话及进程；验初始化、列工具、权限中止、断线、重启，以及对端退出后失效的请求。 |
| Provider、账号、模型能力和生成参数 | `provider`、`agent/dim/modelCatalog.ts`、`agent/dim/providerCredentials.ts` | App 编辑配置和发起授权，宿主管理连接与模型事实；需分别验自定义 endpoint、内置目录、OAuth、模型类型、参数和失败反馈，历史/日志只返回脱敏信息。 |
| 输入、检索消息、渲染、分享及导出 | `agent/dim/messageProjection.ts`、`tape`、`exporter`；renderer `components/markdown` | App 负责选择、复制、格式化、键盘和文件选择器，宿主按游标提供历史。验已加载范围提示、附件匿名展示、Markdown/文本落盘；富图表、公式、搜索全库及其余导出格式单独比对。 |
| 项目、工作区、终端、文件预览及外部编辑器 | `project`、`workspace`、`terminal` | App 持有明确选择的目录与预览，宿主拥有会话工作目录。验归档恢复、默认目录、打开方式、终端退出和目录替换；项目维护、文件浏览与授权执行分开验收。 |
| 文件输入、语音、OCR 和媒体生成 | `file`、`ocr`、`cli/audioTranscriptionService.ts`、`agent/dim/modality.ts` | App 取得系统授权、选择输入及保存结果；宿主按模型能力处理有界内容与任务。需覆盖图文附件、语音、取消、结果类型及对文件/凭证的访问边界。 |
| 技能、插件、插件设置窗、工具链 | `skill`、`plugin`、`toolchains`、`desktop/pluginSettingsWindow.ts` | App 审阅启用范围，宿主管理清单、版本、工具和生命周期。分别验手选技能、发现/安装/固定、插件权限及卸载；关闭设置页和撤权后失效的能力要可复验。 |
| 知识库、记忆、外部记忆服务 | `knowledge`、`memory`、`nowledgeMem`、`agent/dim/memoryViews.ts` | 宿主管理索引、证据和作用域，App 展示来源及编辑操作；验导入、搜索、删除及跨 Agent 隔离，连接凭证不进入聊天投影。 |
| 计划任务、通知、Telegram/飞书远程会话 | `scheduler`、`notifications`、`remote/channels` | 宿主管理任务、绑定、去重和投递，App 管理系统通知及用户确认；验到期运行、取消、重启后重复投递防护和会话路由。 |
| 浏览器侧窗、HTML 成品预览、computer use | `desktop`、`htmlRender`、`plugin/cuaToolAdapter.ts` | App 管理单独的网页来源、窗口和 macOS 权限，宿主只接收明确授权的请求；验导航、撤权、关闭后清理、屏幕录制及辅助功能。 |
| CLI、本机控制与深链接 | `cli/routes.ts`、`cli/policy.ts`、`deeplink` | Rust 提供有范围的本机 API，App 处理唤起和确认；验调用者身份、单次批准、文件引用、错误与退出后的 descriptor 清理。 |
| 多窗口、托盘、快捷键、外观、语言和首次使用 | `desktop/window`、`desktop/tray.ts`、`desktop/shortcut.ts`、`onboarding`，renderer `i18n` | App 拥有窗口与系统事件；验恢复选中会话、菜单命令、输入法、旁白、各语言、最低系统与新系统的材质降级。 |
| 备份、云同步、旧数据及账号迁移 | `sync/replica`、`app/startupMigrations`、`app/databaseSecurity.ts` | 迁移服务及宿主拥有导入事务，App 发起显式确认与 Keychain 访问。以隔离副本验冲突、取消、空间不足及断点恢复，确认源文件未变。 |
| 安装、升级和卸载 | `upgrade`、现有 Electron 打包和更新工作流 | App 与发行流程负责 universal 包、渠道、签名、公证和更新；在真实设备验证 Electron 首次升级、Swift 后续更新、失败恢复、Linux/Windows 继续发行。 |

### 核心 Agent 优先

文字聊天底座之后，优先实现持久的 Agent 目录、显式选择、每个会话的 Agent 归属和指令生效；在此基础上补齐工作区、工具过程、用户交互、取消和恢复。Agent ID 必须由宿主管理，改名、禁用或选择其他 Agent 不改变已有会话的归属；编辑指令只用于后续新会话，禁用只阻止新建，旧会话仍可继续。界面的历史筛选与下一会话 Agent 选择独立。自定义 Agent 可在管理页设置默认聊天模型；选择下一会话 Agent 时采用该默认模型，手动选择只覆盖当前新会话草稿，不改变已有会话。没有预设时沿用客户端默认；预设或覆盖引用的模型不可用时须显示原因并由用户选择，不静默改用其他模型。用户从界面选择的 Agent 能力和工具权限分别处理；创建旧式空工具会话或读取历史不会提升权限。不增加通用运行时调用入口，工具事件只投影 UI 所需的字段，用户交互以运行时当前请求为准。配置与历史迁移延后，不阻塞这条链路。

原生聊天在没有显式技能选择的情况下，不发现用户目录、工作区或插件中的技能，不把相应内容注入新的模型请求，也不向模型声明技能工具。这不负责清理已经持久化的旧模型上下文，不改变 Electron 或其他宿主入口的行为。选择技能与授权工具分别处理。显式技能第一步保留 Electron 的输入区选择、可移除标记和发送才生效的顺序；目录选择器尚未迁移前，只允许用户选择并预览一份本地 `SKILL.md` 文本快照。首条或后续显式发送将选中快照交给该会话的模型，并纳入会话上下文；不扫描、解析引用或执行脚本，不传路径，不装载或授权工具，不自动固定技能。第一步仅支持空闲发送，一次一份，与普通附件互斥；恢复草稿时不重新打开源文件。历史投影只显示已附技能标记，事件不包含正文。

第一步会话分支从已完成的用户文本消息截取原子历史前缀，打开新会话并预填可编辑草稿；没有隐式发送，不修改源会话，且不等同于 Electron 的原地编辑或再生成。来源必须已空闲；允许分支的 Agent 沿用源会话的指令、工作区和能力，不应用后来编辑的指令。停用仍阻止创建新会话。若无法确认沿用当前模型，明确提醒用户在发送前检查。助手回复的独立重试必须从已完成回复精确关联回唯一、可重发的用户输入；不按转录中最近消息猜测，不自动调用模型。「Branch to New Chat」是独立操作：选中单一纯文本输入、无工具轮的最终完成回复，复制到其成功 `TurnEnd` 的原子批末；新会话草稿为空，不发送。结果未知时只刷新列表，不重放。派生历史保留事件 ID，但仅最后一条 `session/forked` 之后的操作可作为新会话的提交或编辑回执，不能用继承的操作 ID 构造成功。原地编辑与再生成以稳定的产品会话和用户消息标识为准，不要求底层 Dim 日志就地改写。宿主按操作标识幂等准备隐藏目标，在校验当前代际和已发布历史版本后原子切换；准备失败时原会话仍可用。发送、队列和删除必须与发布互斥；过期的订阅、游标和动作不得落到新版本。新版本保留一次接收语义，未知提交结果仅查询不重放。第一步仅支持空闲、无待发项且能精确截取历史的主会话纯文字输入，不以公开分支、删会话、改名或切换选中项模拟。准备记录在创建物理目标之前提交，并唯一标识该隐藏目标；发布在与时间线同一个存储事务内比较来源和目标的持久历史头，再更新产品代际及操作结果。旧代际、未发布目标和失败目标不会因使用物理 ID 而变得可访问。发布不调用模型；客户端以新代际的提交回执确认是否接收，不能把未知的发布或提交结果当作重试指令。

会话文本草稿在隔离本地 profile 中按会话保存，重开后恢复，与按 Agent 保存的新会话草稿分离。只有确认正常发送或入队后才清除相应草稿；从 Agent 交接到已确认创建的会话时，须原子移动且不得覆写目标。普通文字发送前，本地记录提交标识和草稿指纹，不在回执记录中保留第二份正文。丢失回执时只查询同一公开主会话的持久接收记录，不唤醒冷会话、不重放，不把已接收显示为已回复。未知状态跨重连或重启保留草稿和确认提示；未查到不是拒绝。如果用户决定继续编辑，须明确解除保护并了解原消息仍可能到达。新会话的纯文字首发在确认创建后，先把草稿移入该会话，再沿用已有会话的回执恢复；若创建回执丢失，不发送、不按标题或时间猜会话，Agent 草稿仍保留，可能留下一个空会话。应用在交接后、写入发送意图前退出时，会话仍保留可编辑草稿；意图已写入但结果未知时，仅查回执，不自动续发。纯文本入队沿用这条草稿保护路径，但持久回执与普通发送分开，只确认已接收为待发输入，不确认已开始或完成回复；即使之后消费或移除，仍可查询这次接收。附件不在这条回执恢复路径内。未发送的附件快照仅保留在当前应用进程中，并绑定到对应 Agent 或会话。

生成期间可以显式排入后续文本。等待中的消息与正式转录分开，只有宿主实际消耗后才显示为已发送；移除等待项不能停止生成，未知结果不自动重放。入队成功响应必须晚于持久接收；同一会话同一入队标识不得替另一段文字确认，不得重复入队。明确未接收时保留可编辑草稿；结果未知时只查该操作，不重发。旧宿主未声明回执能力时沿用原协议。队列恢复和后续写入必须按序处理；恢复的等待项计入容量。队列编辑只对支持的宿主开放，第一步限已加载主会话中全局最后一个仍未释放、正文未截断的原生纯文本待发项（最多 32 KiB），不能转成 `/compact` 或插入当前轮。宿主在队列恢复、提交检查和调度追平后，以同一已提交历史头复验来源及运行状态，在一个持久批次中移除旧输入并追加替换输入；不改变其他等待项或占用额外容量。与新输入、停止及轮结束发生竞争时，不满足前置条件即不改动，也不退回普通发送。编辑回执绑定同一会话、原输入和操作标识，可在冷会话中查询；丢回执只查不重试。已确认前保存编辑副本且与输入框草稿分离；舍弃保存副本不撤销已接受的操作。首条和后续消息共用附件规则：可通过 `+` 选择或从 Finder 拖入单张本地 JPEG/PNG，或一个不超过 8 KiB 的本地 UTF-8 文本文件；拖入不会写入文件路径或自动发送。应用从打开的本地常规文件读取有界快照，不将路径、文件名或持续读取权传给模型；图片会限制尺寸、重新编码并移除元数据。一次最多发送一个附件，可无提示文字，仅在会话空闲时发送；宿主按已采用的模型能力和上下文预算复核。发送会与模型分享附件内容，内容可保留在会话上下文并在后续回合使用。原生历史投影标示附件，不主动返回原始附件内容；模型回复仍可能引用它。带附件的消息不支持按纯文本编辑或重试。选取工作区不等同于授权模型浏览目录或执行命令。

调整待发顺序仅限生成中的当前轮。App 提交用户看见的连续队尾 ID、目标顺序、会话代际和操作 ID；首个位置变化之前的前缀保持原事件身份。宿主从已持久的输入重建文本，拒绝重复项、混合来源、已释放输入、附件、技能及变化的轮次或顺序。一次重排涉及 2 至 10 项，同批移除和重新插入后才确认；冲突时保留原队列。丢回执或重启后只能查询原操作，分支继承的记录不能确认新会话的操作。插入正在执行的轮次另行实现。

手动 `/compact` 沿用 Electron 的独立命令语义：仅既有、空闲、未归档会话且不带附件时显式执行；不把命令写成用户消息或加入后续队列。启动回执只确认宿主已提交命令，结果单独查询，以同一会话和命令位置为准，不泄露摘要及底层错误。后台压缩不得挡住客户端连接或触发会话空闲回收，停止经实际运行时中断；断线后不自动重放或以最近一次结果猜测是否接收。只读查询不唤醒会话。

工具审批放在当前会话的输入区上方，沿用 Electron 的就地处理；只展示公开主会话中仍在等待决定的已持久请求，不回放历史审批。第一步为不可安全审阅的请求提供明确拒绝和原有 Stop，不把原始工具参数、策略原因、凭证或外部工具描述同步到聊天历史，也不提供盲目允许。后续只在有可完整审阅的受支持工具及其参数时提供逐次允许。每次答复绑定同一会话的当次请求，不重试、不改变全局权限，不因失败或重连自动授权。

外部 ACP Agent 是由 DeepChat 发起的出站客户端连接，不复用 Dim 作为 ACP Agent 对外服务的入口。隔离传输支持 v1 纯文字单轮，协商后新建会话、按会话投影文字，支持停止或断开；权限请求返回取消，超时或超限返回有界状态。管理页的本地连接检查需用户选择具体程序并再次确认启动；界面显示所选路径及程序拥有的系统访问权限。Swift 仅在这次检查中监督 helper 与对端，在初始化结束、超时或取消后回收直接子进程。后续由 Rust 宿主管理用于聊天的长期进程、持久会话身份和恢复。

### 日常使用对照

新会话沿用 Electron 的主区起始页而非模态表单：欢迎标题和正常输入栏居中，Agent、模型和工作区靠近输入栏选择。侧栏仍可直接切回已有对话；编辑草稿或切换选项不会创建会话，首次显式发送才创建。草稿按 Agent 恢复，保留输入法组词与多行输入。

保存的工作区是新会话的目录快捷方式，与聊天的历史工作目录分开。用户显式选取本地目录才可加入；选择已保存目录或发送前复核目录身份，失效不能自动改用其他目录。归档隐藏新会话快捷方式，恢复重新显示；忘记仅删除快捷记录，既有聊天仍按其历史目录分组，既不修改聊天归属也不删磁盘内容。选择或保存快捷方式不授予文件栏访问、模型工具访问或执行权限。

开发期间以隔离 profile 和可重现的 Electron 导入样例对照日常流程，不把单个组件或功能原型作为用户验收请求。不就地修改 Electron 数据；导出的历史如果只是文本投影，明确标示只读，不冒充可继续执行的原生会话。列表优先按工作区组织，搜索区分会话标题与正文，并对不完整的本地搜索范围作明确提示。原生聊天支持复制和导出可见文字；消息格式化不主动加载网络或本地资源，不执行消息内容。

### 原生组件优先

先建立可独立审阅的 SwiftUI 组件，不以扩展后端功能作为 UI 验收条件。延续 Electron 的中性明暗层级、工作区分组侧栏、工作区 / 会话标题、右侧用户气泡、左侧无气泡回复，以及两行输入区；不逐像素移植 CSS。选中与键盘焦点遵循系统行为，使用 SF Symbols、系统字体和原生菜单。颜色适配系统明暗及提高对比度设置。

macOS 26 及以上优先用系统 Liquid Glass：侧栏主要操作、会话标题操作与浮动输入区可用系统玻璃，文本与长列表仍在高可读的底色上。状态切换与按压用短弹簧动效，不逐条动画化实时文本。macOS 12–15 保留同样的信息层级与操作，使用原生材质或实色和简化反馈，不仿制玻璃；开启减少透明度、提高对比度或减少动态效果时分别降级材质或动效。部署基线仍为 macOS 12。

组件只接收展示模型、绑定与操作回调，不管理宿主或读取用户配置。独立 Gallery 用固定样例展示普通、空白、生成、停止和失败状态，供检查明暗外观、窗口缩放、键盘与辅助功能。组件独立验证与整合验证分别记录；迭代过程中不把功能原型当作正式产品界面或最终验收。

## macOS 基线

最低 macOS 跟随当前 Electron 主版本：`electron` 43.8.3 的官方 README 写明支持 macOS Monterey (12) 及以上，因此 Swift 客户端的部署目标为 macOS 12。SwiftUI/AppKit、Sparkle、Rust host 和 computer-use 权限 API 必须在 macOS 12 上可用，或提供运行时降级。发布形态为 universal binary（Intel + Apple Silicon）。

## 验收标准

- Swift 包能在现有 Electron 安装目录上完成受控迁移，成功后数据、会话、provider、凭证和 native profile 可用。
- 迁移失败、取消、崩溃和磁盘不足均保留原始数据，不产生半迁移事实。
- Swift 与 Rust host 通过版本化、认证、可取消、可恢复的协议完成启动、调用、事件、关闭和重启恢复。
- macOS 功能矩阵中的全部功能均有 Swift 实现或已批准的等价能力。
- Swift 客户端不依赖 Node/Electron 主进程运行。
- Swift 版本使用现有产品身份发布，支持签名、公证、universal binary、Sparkle 更新和失败回滚。
- Linux/Windows Electron 构建和更新行为不因 macOS 替换而退化。
- 真实 macOS 设备验收 Keychain、数据库解密、迁移、窗口、菜单栏、辅助功能、屏幕录制、computer use、插件、更新和卸载/重新安装。

## 未决问题

- desktop host envelope 选用 JSON 还是 MessagePack，以及共享契约的生成方式。
- Rust host 的具体 Swift 启动参数、stdin token 传递和 Unix socket 路径布局。
- Keychain 兼容验证所需的真实 Electron profile、签名团队和测试设备。
- `rquickjs`、`moejs` 和完全原生 control plane 之间的最终取舍。
- Sparkle feed、更新签名密钥、GitHub Release 资产命名和 Electron→Swift 版本切换规则。
- WKWebView overlay 与 computer-use helper 的权限和进程生命周期细节。
- 当前完整功能矩阵、公开 Rust API 和外部验收设备清单。
