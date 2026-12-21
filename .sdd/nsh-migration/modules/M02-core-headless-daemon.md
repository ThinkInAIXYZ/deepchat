# M02：Headless Core 守护进程入口与本机认证 RPC 总线

> **所属阶段**：Phase 1 ｜ **前置依赖**：`M01` ｜ **解锁下游**：`M04`
> **文档清理规范**：本模块开发验收并合入后，**必须在同一 PR 中执行 `git rm .sdd/nsh-migration/modules/M02-core-headless-daemon.md`** 并更新 [PROGRESS.md](../PROGRESS.md) 为 `✅ Done（文档已清理）`。

---

## 1. 模块目标

基于 `M01` 抽离的 `createCoreComposition`，构建独立可运行的 **Headless Core 守护进程**（由随包 `runtime/node/bin/node` 直接启动，零 Electron 依赖），并通过**本机私有认证双向通道（Unix Domain Socket / Windows Named Pipe）** 暴露既有全部 **49 组路由契约**、**32 组事件契约**以及**反向宿主回调**（供 Core 请求 NSH 原生对话框、密钥存储、预览沙箱注册等）。

---

## 2. 参考现有代码

- 路由分发器与调用者身份：`src/main/routes/index.ts`、`src/main/routes/routeRegistry.ts`
- 事件发布契约：`src/shared/contracts/events.ts`、`src/shared/contracts/bridge.ts`
- 进程治理与退出协调（直接复用成熟模式！）：
  - `src/main/agent/dim/runtimeSupervisor.ts`（Unix Socket / Windows Pipe + 进程树清理 + 30s 关闭预算）
  - `src/main/app/mainShutdownCoordinator.ts`（幂等关停协调器）
  - `src/main/agent/shared/process/childProcessRegistry.ts`
- 构建配置：`electron.vite.config.ts`、`scripts/build-cli.mjs`

---

## 3. 目标模块布局与协议设计

### 3.1 新增文件布局

```text
src/main/headless/
├── index.ts                 # 独立进程入口（node out/headless/index.js --socket <path> ...）
├── protocol.ts              # 帧编解码（4字节长度前缀 + UTF-8 JSON，防黏包与单帧上限校验）
├── ipcServer.ts             # Unix Socket (0600) / Windows Named Pipe 服务端 + 握手鉴权
├── hostCallbackClient.ts    # Core → NSH 宿主反向 RPC 适配（实现 headlessHost.ts 的 Dialog/Secret/Shell/Preview 回调）
├── parentWatchdog.ts        # 父进程存活监测（parentPid + 管道 EOF + 心跳超时 15s 自动安全退出）
└── eventFanout.ts           # 将 DeepchatEventPublisher 投递至已认证客户端连接（支持按窗口/会话过滤与背压）
scripts/build-headless-core.mjs  # 单独打包 out/headless/index.js + 3 个 worker 入口（零 electron external）
```

### 3.2 线路协议与鉴权设计（简洁、强校验、易在 Rust 中实现）

- **传输层**：
  - macOS / Linux：宿主在私有临时目录（`0700`）创建 Unix Domain Socket（权限 `0600`）。
  - Windows：宿主生成随机命名管道 `\\.\pipe\deepchat-core-<uuid>`（限定当前登录用户 ACL）。
- **启动鉴权**：
  - 宿主通过环境变量或 stdin 一次性传入 32 字节随机 `authToken`（**严禁写在命令行参数中**，防止 `ps aux` 泄漏！）。
  - 任意新连接首帧必须发送 `{ type: "hello", token, protocolVersion, clientId }`；未在 3 秒内通过校验或 Token 错误立即 `destroy()` 断连。
- **帧类型（对称双向）**：
  1. **UI → Core 路由调用**：`{ type: "req", id, route, input, windowId }` → 回复 `{ type: "res", id, ok: true, output }` 或 `{ type: "res", id, ok: false, error: { code, message } }`。
     - 内部直接调用 `dispatchDeepchatRoute(dispatcher, route, input, context)`，其中 `RouteCaller` 扩展支持 `{ kind: 'nsh', clientId, windowId }`（或在 `routeRegistry.ts` 中兼容现有 `requireRendererCaller` 语义）。
     - 所有路由入参和出参继续经过 `src/shared/contracts/routes` 的 Zod Schema 校验与 `projectJsonRouteOutput`。
  2. **Core → UI 事件推送**：`{ type: "event", seq, name, payload, targetWindowId? }`。
     - 对 `chat.stream.updated` 等高频事件保留事件序号 `seq`，支持下游 Rust 扩展按帧去重合并。
  3. **Core → 宿主反向调用**（当 Core 需要弹系统文件选择框、访问原生密钥、注册沙箱预览、打开外部 URL 时）：
     `{ type: "host_req", id, method, params }` → `{ type: "host_res", id, ok, result | error }`。
  4. **心跳与优雅关停**：
     - `{ type: "ping", ts }` / `{ type: "pong", ts }`（每 5 秒一次，连续 3 次超时触发安全退出）。
     - `{ type: "shutdown", reason }` → 触发 `MainShutdownCoordinator`：停止接收新 `req` → 取消活跃非持久任务 → 30 秒预算内关闭 `dim-host`、`worker` 子进程、MCP 进程、SQLite WAL checkpoint → 回复确认后 `process.exit(0)`。

### 3.3 Electron 过渡验证模式（可选开关）
- 在开发期支持通过环境变量（如 `DEEPCHAT_USE_HEADLESS_CORE=1`）让一个独立测试脚本或 Electron 壳连上本机 Headless Core 跑路由冒烟，提前暴露序列化或 `windowId` 语义差异。

---

## 4. 实施步骤清单

- [ ] **Step 1**：设计并实现 `src/main/headless/protocol.ts`（含最大单帧 16 MiB 限制、非法 JSON/超限断连保护）。
- [ ] **Step 2**：扩展 `src/main/routes/routeRegistry.ts` 与 `src/main/routes/index.ts`，使 `dispatchDeepchatRoute` 支持来自 Headless IPC 总线的客户端上下文（包括设置窗与主窗的启动任务跟踪识别）。
- [ ] **Step 3**：实现 `src/main/headless/ipcServer.ts`、`hostCallbackClient.ts`、`eventFanout.ts` 与 `src/main/host/headlessHost.ts`。
- [ ] **Step 4**：实现 `src/main/headless/parentWatchdog.ts` 并接入 `MainShutdownCoordinator`（同时覆盖 `SIGTERM`/`SIGINT`/父进程退出/心跳超时）。
- [ ] **Step 5**：实现 `src/main/headless/index.ts` 与 `scripts/build-headless-core.mjs`（在 `package.json` 增加 `build:headless` 脚本），确保构建产物与原生模块（`better-sqlite3-multiple-ciphers`、`@duckdb/node-api`、`opendal`、`sharp`、`node-pty` 等）加载路径在开发与打包态均正确解析。
- [ ] **Step 6**：编写最小耐久集成测试（仅覆盖跨进程核心契约）：
  - 握手成功与错误 Token 拒绝测试
  - 代表性路由调用（会话创建/列表、设置读写、流式事件推送）端到端测试
  - 父进程断开 / `shutdown` 后子进程与套接字干净退出测试

---

## 5. 验收与自检命令

- [ ] `pnpm run build:headless` 构建成功，且产物依赖分析中 **零 `electron` 引用**。
- [ ] 使用随包或本机 `node` 直接启动 `out/headless/index.js`，完成握手、调用至少 10 个代表性路由并接收实时事件。
- [ ] 强制 `kill -9` 客户端测试桩后，Headless Core 及其派生的 `dim-host` 和 3 个后台 worker 在 10 秒内全部退出、无残留进程。
- [ ] 运行全套检查：
  ```bash
  pnpm run format:check
  pnpm run lint
  pnpm run typecheck
  pnpm run test:main
  ```

---

## 6. 收尾清理清单（PR 合入前必做）

- [ ] 清理临时手工联调脚本（保留最小耐久契约集成测试）。
- [ ] 在同一 PR 中执行 `git rm .sdd/nsh-migration/modules/M02-core-headless-daemon.md`。
- [ ] 更新 [PROGRESS.md](../PROGRESS.md) 中 `M02` 状态为 `✅ Done（文档已清理）`，将 Gate 1 标记为 `✅ 通过`。
- [ ] 勾选 [plan.md](../plan.md) 中 `1.3`、`1.5`。
