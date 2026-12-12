# macOS 原生客户端实施计划

依据：[spec.md](./spec.md)

## 目标与边界

从现有 `dev` 基线规划并实现 macOS Swift/SwiftUI 客户端，使其替代 macOS Electron 壳，Linux/Windows 继续使用 Electron。已通过独立开发版的原生文字聊天验收。当前将 Tahoe 优先的原生组件接入隔离聊天开发版，仅恢复主体聊天及会话管理验收，不扩大迁移范围。尚未达到 macOS Electron 替代验收。

## 实施切片

### 1. 现状与能力基线

- [ ] 已在 RFC 的「功能与验收对照」按用户行为列出 Electron 入口、Swift/Rust 归属、权限数据和验收方式。仍需逐项走查细分行为并确认产品等价范围。
- [ ] 为每项能力标注现有事实拥有者、Swift 目标拥有者、Rust 目标拥有者、协议方向、敏感数据和验收方式。
- [ ] 标出必须保持的行为契约，以及允许采用 macOS 原生交互替代的 UI 部分。
- 完成条件：功能/兼容性矩阵经产品确认，所有当前功能都有目标归属或明确的待决策项。

### 2. Rust desktop host 协议

- [ ] 盘点现有 dim plugin、gateway、app-server、session methods、desktop events、credential 和 storage 接口。
- [ ] 比较 Unix socket JSON-RPC、MessagePack/CBOR 和稳定 app-server 子集，确定协议版本、握手、认证、能力、错误、取消、事件、文件引用和关闭语义。
- [ ] 定义 Swift ↔ Rust host 的安全边界与生命周期状态机。
- [ ] 明确是否以 Rust plugin 作为 Swift host 适配层，以及 plugin 与 host 的编译/发布关系。
- 完成条件：形成独立协议决策文档和可生成的共享契约方向，未解决的字段和边界不得进入实现。

### 3. 数据所有权与迁移

- [ ] 核对 `agent.db`、`chat.db`、WAL/SHM、SQLCipher、`database-security.json`、Electron safeStorage Keychain 和 `dim/rust` 的真实格式与版本。
- [ ] 设计简单的 profile lock/迁移 marker，覆盖 Electron 正在运行、迁移中断和开发者并行启动；正常用户路径以升级迁移为主，不设计长期双客户端并行写入。
- [ ] 设计一次性迁移状态机、备份、校验、失败恢复、重启恢复和迁移完成标记。
- [ ] 明确 provider、model、legacy JSON、凭证、插件、skills、workspace、media、OCR、sync 和 native profile 的迁移顺序。
- [ ] 在真实 macOS Keychain 上验证 Electron safeStorage 包装数据和 SQLCipher 参数的直接兼容性；验证通过后复用现有格式，不另起凭证迁移机制。
- 完成条件：迁移设计能覆盖成功、取消、崩溃、空间不足、密码不可用、版本不兼容和部分文件损坏。

### 4. Swift UI 与原生能力

- [x] 对照现有 DeepChat，提炼中性色、侧栏、会话标题、消息、输入区与状态组件。调研开源 SwiftUI 组件，优先复用系统控件，富文本与多页设置另按需求选型。
- [x] 交付不依赖宿主的独立 Gallery；实机窗口核对明暗、700 点宽布局、空白、新建、输入发送、生成、停止与失败样例。
- [x] Gallery 使用 macOS 26+ 原生 Liquid Glass 与短弹簧，提供旧版样式对照和系统辅助功能降级；构建仍以 macOS 12 为最低部署版本。
- [x] 在 macOS 27.2.1 核对实际玻璃、浅色/深色与手动旧样式对照；通过辅助功能操作检查新建、发送、生成和停止的状态切换。
- [x] 在 Gallery 用实际窗口验证编辑器内 `⌘↩` 发送与 `Esc` 停止。
- [x] AppKit 无窗口回归用 `NSTextView` 的标记与提交文本验证组词期间 Return、数字 Enter、⌘Return、Tab、Esc 交由输入法处理，提交后恢复聊天操作。
- [ ] 在实际输入法候选窗补验上述按键，以及短弹簧、VoiceOver、系统辅助功能降级和 macOS 12 实机兼容。
- [x] 本地聊天开发版复用 Gallery 的侧栏、标题、消息和输入区；用隔离本地模型核对配置、新建、发送、流式回复、停止、重命名、归档/恢复及重启保留记录。
- [x] 确认可独立构建的基础 UI 范围：在不包含会话管理、重连、备份预览改动的副本中构建开发客户端，保留 macOS 12 部署目标并记录实际构建 SDK。该副本未单独做 GUI 验收。

- [x] 以当前 Electron 主版本官方最低 macOS 支持版本为基线：Electron 43.8.3 为 macOS 12，Swift 包部署目标设为 macOS 12。
- [ ] 核对 SwiftUI/AppKit、Sparkle、Rust host 和 computer-use 权限在 macOS 12 上的可用性。
- [ ] 设计窗口、导航、会话、流式消息、编辑器、搜索、workspace、设置、菜单、快捷键、tray/menu bar 和辅助功能。
- [ ] 设计 WKWebView browser overlay 的独立来源与 host bridge，盘点 computer-use 权限流程。
- [ ] 定义 Swift UI 只消费协议投影、不直接访问 native storage/credential 的边界。
- 完成条件：全部功能均有 macOS 交互方案和权限/失败行为，且不以像素级 Vue 复刻为验收标准。

### 5. JS/插件兼容方案

- [ ] 以 rutis/dim plugin 方案盘点插件能力与权限边界。
- [ ] 比较 Rust 原生 CLI/local-control、`rquickjs`、`moejs` 和受控转发层，优先避免为 CLI 引入完整 JS runtime。
- [ ] 为每类插件确定沙箱、权限、文件、网络、版本和迁移策略。
- 完成条件：不存在未识别的 Node/Electron 硬依赖；每个例外都有产品批准。

### 6. 发布与自动更新

- [ ] 设计 Swift universal app 的签名、公证、DMG/ZIP、GitHub Release 资产和 CI 流程。
- [ ] 评估 Sparkle 与现有发布 contract 的兼容性，确定 feed、签名密钥、EdDSA、公钥轮换和失败回滚。
- [ ] 设计 Electron→Swift 首次更新识别、迁移确认、重启、失败重试和旧版本保护。
- [ ] 明确 beta/stable、版本比较、架构选择和更新元数据命名。
- 完成条件：发布和更新方案可在干净 macOS 设备上完成安装、升级、失败恢复和回滚验收。

### 7. 迁移与协议验证原型

- [x] 最小 Rust host 握手原型：`deepchat-dim-host desktop-server --socket <path>`，stdin 首行传 64 位小写 hex token，关闭 stdin 即优雅退出并删除 socket。
  - 帧格式：4 字节大端长度 + JSON，单帧上限 16 MiB；字段统一 camelCase，`kind` 为判别字段。
  - 握手校验 token（常量时间比较）、协议版本、nonce；未握手或 token 错误返回 `unauthorized` 并断开。
  - 已实现 handshake、ping、cancel（目前只回执）；Rust 单测与 Swift↔Rust 端到端测试通过。
- [x] Swift 客户端探针：`native/macos` Swift Package（`DeepChatHostProtocol`），含帧编解码、token 生成、阻塞式 Unix socket 客户端（关闭 SIGPIPE）。
- [x] 事件帧合同：Swift/Rust 已实现 `subscribe`、`unsubscribe`、`event`、`gap`，sequence 使用 `u64`/`UInt64`，事件 payload 支持任意 JSON；standalone host 在尚未接 runtime 时返回明确错误。
- [x] 在同一 app-server 进程中接入认证事件监听；已用 SQLite 验证回放窗口、gap 和取消，并用独立宿主进程验证历史、实时和断线续订。保留独立探针和 Electron 启动路径。
- [x] 打包 App 启动前从签名元数据读取配套 helper 的 SHA-256 与大小并复验文件身份。已用 ad-hoc 签名包验证正确及篡改情形。每条连接按实际握手能力授权，已验仅订阅的连接不能列会话。
- [ ] 补齐请求级取消语义，移除原型对内部 app-server listener 的依赖。
- [ ] 在真实 Electron profile 副本上验证数据库、safeStorage、native profile 和 provider migration。
- [x] 已验证 Rust host 早退、协议不兼容、stdin 关闭优雅退出，以及 Swift 静默 socket 对端超时。
- [x] 隔离子进程回归通过 3 项：启动超时会回收忽略 TERM 的子进程，强制停止已暂停的宿主会释放 socket 并关闭连接，宿主异常退出后可以清理并重启。
- 完成条件：原型证明关键风险可解决，再进入正式实现；否则回到对应设计切片。

### 8. 分阶段实现

- [ ] 将 desktop host 协议和 Swift 宿主生命周期从原型推进到可发布实现。
- [x] 独立预览 profile 的 OpenAI-compatible 原生文字聊天：配置模型、选择工作区、新建会话、发送、流式回复、停止、脱敏失败、退出后恢复。
  - Apple Silicon 签名开发 `.app` 用隔离本地模型验证配置、新建、发送、停止、退出清理及重启恢复；真实 Rust 宿主集成测试覆盖流式输出与脱敏失败。未打开 Electron 用户数据。
- [x] 会话重命名、可逆归档、宿主异常退出与重连；隔离原生窗口验证重连后恢复历史并继续发送。
- [x] 核心 Agent：目录、创建、编辑、停用/恢复、显式选择和持久会话归属；用隔离模型验证原指令与修改后的指令、重启和原生窗口。停用不是硬删除。
- [x] 每 Agent 独立新会话草稿；在原生窗口验证跨退出重启、切换 Agent 后恢复，以及确认提交后进入真实会话。
- [x] Agent 执行首刀：工具状态时间线、显式提问、回答/停止；真实宿主验证。默认不启用工具，不开放一般权限确认或任意请求转发。
- [ ] 补验改版问答实窗：按 Electron 在输入区上方默认展开、可收起，确认后或 Stop 后移除，切换会话不串答案；不再弹出模态问答。
- [x] 用于编辑及重试的独立会话草稿；真实宿主回归验证冷启动、精确历史版本与不修改源会话。原生隔离窗口已验重试预填、未自动发送和编辑后发送；最终版本冷启动编辑仍待补实窗。
- [x] 对照「Branch to New Chat」：从完成回复的原子批末创建新会话。隔离窗口验证首轮的操作栏及右键入口、新会话草稿为空、源会话后续消息和未发送草稿保留；真实宿主验证首轮初始化上下文不计为第二条用户输入、不触发模型调用、父子会话回执隔离。
- [ ] 实现可恢复的原地编辑及重新生成。已核对 Electron 会话代际切换与当前 Dim 的能力差异；覆盖发布前后退出、操作竞争、过期句柄和发送不重放；不以公开分支冒充原地替换。
  - 原生预览已接入限于空闲、无待发项的纯文字原地替换，保留独立分支。发布和显式发送分离；丢回执或重启后仅查状态，普通草稿不覆盖。隔离真宿主已验冷重启、双写竞争、旧订阅失效、元数据和用户消息标识稳定、发布无模型调用、发送丢回执不重放和删除后不可见；隔离 SQLite 已验双历史头不符及旧宿主拒绝打开升级库。实窗仍待解锁后补验确认、取消、保留草稿、送出及重启恢复。
- [x] 生成中显式排队文本，区分待运行与正式转录；实际窗口及真实宿主验证移除不打断当前轮，已验证宿主重启后的正式转录。
- [x] 纯文字入队丢失回执时保留草稿并冷查原操作；真实宿主验证满额拒绝、同标识不重复入队、跨会话隔离及重启后的回执。未知结果不重发；实窗补验草稿保护。
- [ ] 与 Electron 对齐的生成中主按钮：隔离窗口已验证空草稿停止、有草稿时主操作入队，以及 Return/Tab 入队。待实窗补验队满或等待用户交互时禁入队且仍可单独停止。已通过待发、问答和拒绝审批的宿主回归。
- [ ] 队列原地编辑：只开放未释放的纯文本尾项，行内保存/取消；宿主用已提交历史头的原子批次替换，丢回执只冷查并保留编辑副本。已用真实宿主验证满额、竞争编辑同一项仅一次成功、消费后禁止编辑、跨会话、丢回执和冷重启不重放；Electron 两项队列集成通过。隔离窗口已验证行内取消保留原消息，以及保存后同一待发位置显示替换内容、最终只消费替换。丢回执恢复仍待实窗补验，排序和插入当前轮单独对照。
- [x] 生成中队列排序按当前轮、代际和用户看到的连续队尾一次提交。真实宿主验证冲突、保留前缀身份、消费顺序、丢回执后冷查及分叉会话隔离。
- [ ] 实窗补验队列移动按钮和过期反馈。插入当前轮另行验收。
- [x] 已有会话显式选取单张本地 JPEG/PNG；原生窗口验证选取、草稿预览、发送和重启占位，真实宿主验证图片到达支持的模型以及容量、模型能力拒绝。
- [x] New Chat 改为 Electron 式主区，沿用聊天输入区并就近选择模型、Agent、工作区；原生窗口已验按钮和 Return 首发、Shift-Return 换行、重启恢复首发草稿。
- [x] 会话文字草稿独立于 Agent 新会话草稿保存，原生窗口验证重启恢复，边界回归验证命名空间、清除、容量和 symlink 拒绝。
- [x] 事件订阅限定为受支持的 public Agent 会话主分支，真实宿主验证拒绝范围外的请求且认证连接可继续使用。
- [x] 首条与后续消息共用 `+` 文件选择器和 Finder 单文件拖入；隔离窗口验证图片和文档首发、后续文档发送、预览/移除及切换草稿隔离，并实拖验证两处输入框只接收附件、不插入路径。真实宿主验证文档进入上下文但不随历史投影和事件暴露。
- [x] 侧栏左上只筛选历史，Settings 管理 Agent，新会话输入区附近选择发送 Agent。
- [x] 聊天输入区下方显示宿主估算用量；真实宿主验证已加载会话的用量及冷态无副作用。
- [x] 自定义 Agent 默认聊天模型：隔离窗口验证设置预设、手动覆盖及左上筛选不改变发送 Agent 或模型。真实宿主验证精确配对、旧更新保留、明确清除、重启和已有会话不变。失效预设要求手选模型。
- [x] 丢失发送回执时恢复既有会话的普通文字提交：同一 ID 查询接收记录，保留未知草稿，重启后复查且不重发。真实宿主回归模拟丢回执；隔离窗口验证重启后显示未知状态、复查保留草稿、明确解锁不发送和显式发送后清除。
- [x] 新会话首条纯文字在确认创建后原子交接草稿，沿用同一发送回执机制；未确认创建则不发送。验证目标冲突不覆盖、重开保留原字节，以及实际宿主首条回执可冷读且不重发。
- [x] Workspace 右侧栏本地文件基线：隔离窗口验证显式选目录、展开、预览、附到当前草稿及切换草稿隔离。没有 Git、目录监视或模型权限。
- [x] 手动 `/compact`：宿主短启动回执、精确状态查询和输入区状态已接入；真实宿主回归验证 Stop、重启后非唤醒查询和不产生用户消息。
- [ ] 实窗补验 `/compact`：新会话、忙时及带附件拦截；进行、停止、完成和跳过的反馈。
- [x] 工具审批第一步：沿用输入区上方的交互面板，只投影仍待处理的已持久审批，按当次请求明确拒绝或 Stop；不暴露原始参数、不开放盲目允许。真实宿主用隔离的无副作用工具验证错误会话与旧请求无法答复、拒绝或 Stop 后未执行、冷读不恢复请求。
- [ ] 实窗补验工具审批面板展开/收起、拒绝和 Stop 后消失，以及切换会话不串审批。逐次允许随首个可验证的 typed 工具交付：只对可完整、无泄密审阅的当前执行参数开放 Allow Once，不发送通用参数、不扩大默认工具权限。
- [x] 隔离原生聊天的隐式技能发现与模型注入：真实宿主回归验证用户目录和工作区夹具不进入模型请求，显式写下的 `$skill:` 保持普通文字；不改变其他宿主入口，不重写旧上下文。
- [x] 显式技能第一步：New Chat 与已有空闲会话从输入区 `/` 或 `/skill` 选择、预览并附加一份本地 `SKILL.md` 快照；发送才交给模型。真实宿主验证有界输入、转义、历史/事件无正文、重启后模型上下文仍保留，以及无隐式扫描和新增工具。未知发送不自动重投，快照不随草稿持久化。
- [ ] 补验原生窗口的技能选择/取消/预览、保留已有文字、跨 Agent/会话隔离、发送和匿名历史占位。技能目录搜索、固定和权限授权不在本切片。
- [x] 外部 ACP v1 传输用隔离双工夹具验证单轮文本、会话过滤、取消及权限拒绝。Agent 管理页可通过系统选择器选定可执行文件，确认后仅检查初始化。Rust 传输回归 6 项，Swift 真实 helper 回归 3 项覆盖握手、超时、取消、进程回收及文件替换。
- [ ] 外部 ACP 聊天仍需宿主管理长期对端、Agent 身份、持久历史及断线恢复，另验第三方对端与实窗流程。一次性连接检查由 Swift 监督。
- [ ] 围绕 Agent 分阶段迁移工作区操作、MCP、附件、完整技能目录、记忆及会话分支；随后推进 OCR、computer use、plugins、CLI、overlay、sync/backup。
- [ ] 日常聊天对照：工作区分组、搜索、富文本、复制和导出、重连；以隔离数据和本地模型验证各项行为。
  - 用户和助手消息均可在消息操作栏复制文字，保留右键入口；无文字附件不覆盖剪贴板。聊天顶部分享菜单可将已加载的转录保存为 Markdown 或纯文本，不包含排队内容和附件原文；隔离窗口已验证两种格式落盘、正文完整且不含未发送草稿。
  - 会话置顶独立成组，普通分组不重复。隔离窗口验证置顶、取消、Agent 历史筛选、归档恢复和重启；Electron 置顶元数据待迁移时导入。
  - 工作区分组已接入组内「+」和展开/收起；文件栏仅可在 Finder 定位明确选中的目录，回归覆盖原路径消失、换目录及换成符号链接。已接入独立工作区快捷目录：显式添加本地文件夹、归档/恢复、忘记，持久隔离且复核目录身份；既有会话和文件不变，不自动授权文件栏或模型。隔离回归通过，待实窗验证空组「+」、归档/恢复/忘记及组内新会话不改变发送 Agent 或历史筛选。已验证默认工作区及每个发送 Agent 的显式目录选择跨重启保留，归档或忘记会同时清除默认值。项目移除与清理会话项目归属仍待交付。
- [ ] 延后 Electron 数据迁移：明确区分导出副本与 Agent 可续跑历史；完整备份和凭证另外验证，不作为核心 Agent 的前置条件。
- [ ] 最后切换 macOS 发布产物并停止 Electron macOS 发布。隔离提交 `65a6f9584` 已生成并解包复验 ad-hoc universal 验证包，App 和宿主均有 arm64/x86_64、最低部署目标 12.0；Intel release 宿主在 Rosetta 通过 4 项协议测试。该包的 arm64 冷历史替换曾复现恢复输入确认与 reserve/claim 的竞争。`55a043a52` 排空打开会话引起的连续派发后再取头，保留原 CAS；修正版 arm64 release 连过 8 次冷替换及 4 项真实协议测试。`a160faa9e` 的独立 universal ZIP（SHA-256 `0fe10e9563d2766e7a429c624aaea1433e5b8f61ca8d88b323877ea7613d4aa4`）在解包后按架构各通过 6 项真实宿主回归，包括冷历史替换及队列重排。两架构的 App 和 helper 最低目标均为 12.0，ad-hoc 严格验签通过。该提交对应 arm64 Swift 全套 72 项、Rosetta x86_64 协议 44 项。后续提交、macOS 12 与 Intel 实机、CI、Developer ID、公证、更新及发行切换仍待验。
- 完成条件：功能矩阵全部通过真实 macOS 验收，Electron→Swift migration 和 Sparkle 更新闭环完成。

## 本地验证命令

- Rust：`rustup run 1.98.1 cargo test --manifest-path native/dim-host/Cargo.toml --bin deepchat-dim-host desktop_`（默认 stable 为 1.95 时低于 crate 要求的 1.98）。
- Swift：先 `rustup run 1.98.1 cargo build --manifest-path native/dim-host/Cargo.toml`，再在 `native/macos` 下执行 `swift build --build-tests`，然后 `DEEPCHAT_DIM_HOST=<path>/native/dim-host/target/debug/deepchat-dim-host swift test`。
  - 当前验证环境为 Xcode 27.2（`/Applications/Xcode.app/Contents/Developer`），测试使用 Swift Testing；仅 Command Line Tools 环境仍可能需要先 build 再 `--skip-build`。
  - 开发 `.app` 用 `sh native/macos/build-dev-app.sh` 生成。已有独立 ad-hoc 验证包 CI 定义，首次运行需默认分支可见；正式包的 Developer ID 签名、公证及更新未验。

## 依赖

- Rust dim source/API 和 plugin 构建方式稳定。
- Apple Developer 签名、公证、Keychain 和权限环境可用。
- GitHub CI 可增加 Swift/Swift Package Manager/macOS runner 任务。
- Electron 现有 release contract、版本和 bundle ID 规则获得兼容性决策。

## 全局质量门禁

- [ ] 安全审查：凭证、IPC、文件引用、插件、权限、日志和更新签名。
- [ ] 数据审查：迁移可恢复、不会覆盖原始数据、并发访问有锁。
- [ ] 生命周期审查：启动、退出、取消、崩溃、更新、回滚和后台进程清理。
- [ ] 兼容审查：Intel/Apple Silicon、最低 macOS、Electron 旧 profile、Linux/Windows 不回归。
- [ ] 真实设备验证：签名、公证、Keychain、屏幕录制、辅助功能、computer use、更新和卸载。
- [ ] 文档收敛：完成后将稳定决策提取到 `docs/decisions/` 和 `docs/requirements/`，删除临时 `.sdd` 目录。
