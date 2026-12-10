# macOS 原生客户端实施计划

依据：[spec.md](./spec.md)

## 目标与边界

从现有 `dev` 基线规划并实现 macOS Swift/SwiftUI 客户端，使其替代 macOS Electron 壳，Linux/Windows 继续使用 Electron。当前处于第 7 节协议原型阶段。

## 实施切片

### 1. 现状与能力基线

- [ ] 建立 Electron 主进程、preload、renderer、Rust dim-host、插件和 CLI/local-control 的完整能力清单。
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
- [ ] 原型补齐：将事件订阅连接到 `desktop_events` runtime registry，并实现 sequence 回放、gap 和连接断开清理。
- [ ] 请求级取消语义、build digest 校验。
- [ ] 将 desktop-server 接入 app-server 进程（当前为独立子命令，未连接 dim runtime）。
- [ ] 在真实 Electron profile 副本上验证数据库、safeStorage、native profile 和 provider migration。
- [x] 已验证 Rust host 启动超时/早退、协议不兼容、cancel 回执、stdin 关闭优雅退出，以及 Swift 静默 socket 对端 deadline。
- 完成条件：原型证明关键风险可解决，再进入正式实现；否则回到对应设计切片。

### 8. 分阶段实现

- [x] 先实现 Rust desktop host 稳定协议和 Swift 宿主生命周期。
- [ ] 再实现数据访问投影、provider/auth、会话和普通聊天。
- [ ] 逐项迁移 agent/ACP、MCP、media、OCR、computer use、workspace、memory、plugins/skills、sync/backup、CLI 和 overlay。
- [ ] 最后切换 macOS 发布产物并停止 Electron macOS 发布。
- 完成条件：功能矩阵全部通过真实 macOS 验收，Electron→Swift migration 和 Sparkle 更新闭环完成。

## 本地验证命令

- Rust：`rustup run 1.98.1 cargo test --manifest-path native/dim-host/Cargo.toml --bin deepchat-dim-host desktop_`（默认 stable 为 1.95 时低于 crate 要求的 1.98）。
- Swift：先 `rustup run 1.98.1 cargo build --manifest-path native/dim-host/Cargo.toml`，再在 `native/macos` 下执行 `swift build --build-tests`，然后 `DEEPCHAT_DIM_HOST=<path>/native/dim-host/target/debug/deepchat-dim-host swift test`。
  - 当前验证环境为 Xcode 27.2（`/Applications/Xcode.app/Contents/Developer`），测试使用 Swift Testing；仅 Command Line Tools 环境仍可能需要先 build 再 `--skip-build`。
  - 正式 App target、签名、公证和 CI 仍需在完整 Xcode/macOS runner 上完成。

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
