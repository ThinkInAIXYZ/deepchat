# M04：`ext/deepchat-native` 薄 Rust 原生扩展底座

> **所属阶段**：Phase 2 ｜ **前置依赖**：`M02`、`M03` ｜ **解锁下游**：`M05`、`M06`、`M07`
> **文档清理规范**：本模块开发验收并合入后，**必须在同一 PR 中执行 `git rm .sdd/nsh-migration/modules/M04-nsh-rust-ext-bridge.md`** 并更新 [PROGRESS.md](../PROGRESS.md) 为 `✅ Done（文档已清理）`。

---

## 1. 模块目标

构建 `apps/desktop-nsh/ext/deepchat-native/` Rust `nshm` crate，作为 NSH TSX 界面与 Headless Core（以及操作系统原生能力）之间唯一的类型化原生桥梁，同时完成 `apps/desktop-nsh/src/api/` 对既有 **48 个渲染端 API Client** 的传输层对接，使下游所有 UI 模块（`M05`/`M06`/`M07`/`M08`/`M09`）开箱即用全部后端路由与实时事件。

---

## 2. 核心职责与模块结构

```text
apps/desktop-nsh/ext/deepchat-native/
├── Cargo.toml                  # 依赖 nsh-core, tokio, serde_json, aes, cbc, pbkdf2, sha1, hmac,
│                               # hyper/axum (或轻量 HTTP), keyring/platform crypto, uuid
└── src/
    ├── lib.rs                  # #[native_module("deepchat-native")] 导出模块与类型声明
    ├── supervisor.rs           # 拉起/监护 Headless Core (runtime/node + out/headless/index.js)
    ├── rpc_client.rs           # Unix Socket / Windows Named Pipe 双向帧客户端 + 请求超时/取消
    ├── stream_coalescer.rs     # 高频流式事件帧合并器（chat.stream.updated / terminal.data 按 ~16ms 合并）
    ├── host_callbacks.rs       # 处理 Core 发来的反向 host_req（文件对话框、剪贴板、系统密钥、沙箱注册、打开外链）
    ├── secret_store.rs         # 三端原生系统密钥存储 + Electron safeStorage 只读解密与原子迁移器
    ├── sandbox_http.rs         # 127.0.0.1:0 独立源本地 HTTP 沙箱服务（MCP Apps / Workspace Preview / HTML）
    └── media_cache.rs          # 本地图片/媒体路径安全校验与本地文件物化（替代 imgcache:// 与 deepcdn://）
```

---

## 3. 详细接口与关键工程设计

### 3.1 暴露给 TSX 的 `#[native_module("deepchat-native")]` API
1. **`CoreBridge`（`#[module]`）**：
   - `start(options)`：检查/执行一次性 `safeStorage` 迁移 → 生成一次性 32 字节随机 `authToken` → 拉起 Headless Core 子进程（Token 经 stdin/环境变量传递，绝不进命令行参数）→ 握手就绪。
   - `invoke(routeName: String, inputJson: String, windowId: Option<String>) -> Result<String, String>`（`async fn`）：转发至 Headless Core，在 `background` tokio 运行时异步执行，绝不阻塞引擎线程或 UI 主线程。
   - `onEvent(listener: Callback<String>) -> Stop`：注册事件推送回调（返回停止函数，组件卸载或热重载时自动解绑）。
   - `shutdown() -> Result<(), String>`：发送优雅停机帧并等待 30s 预算内退出，挂接 NSH `on_app_quit`（同时在 Drop/异常退出时关闭套接字触发 Core 的 `parentWatchdog` 自毁）。
   - `status() -> Accessor<CoreStatus>`：返回只读响应式状态（`starting` / `unlock_required` / `ready` / `restarting` / `failed`）。
2. **`SandboxServer`（`#[module]`）**：
   - `origin() -> String`：返回当前进程环回 HTTP 沙箱基准源（如 `http://127.0.0.1:<port>`）。
   - `registerView(viewId, htmlOrDir, csp, allowedOrigins)` / `unregisterView(viewId)`：按视图分配不可预测的一次性 URL Token，拒绝跨视图路径遍历与非法源请求。
3. **`MediaBridge`（`#[module]`）**：
   - `resolveImagePath(imgcacheUri: String) -> Result<String, String>`：将既有 `imgcache://...` 转换为已校验边界的本地绝对路径供 `<Image src={...}>` 直接加载。
4. **`SecretMigration`（`#[module]`）**：
   - `inspectStatus()` / `runMigration(manualPassword?: string)`：检测老版 Electron 密文状态，支持自动钥匙串迁移及 Linux 无密钥环时的手动密码兜底。

### 3.2 高频流式帧合并器（`stream_coalescer.rs`）
- **背景**：模型流式吐字与终端输出可能达到数百次/秒；如果逐条跨 QuickJS 边界派发会造成无谓的 JS 轮次与 GC 压力。
- **规则**：
  - 对 `chat.stream.updated` 按 `(sessionId, requestId)` 保留窗口内**最新完整快照**（因 DeepChat 推送的是增量后的块快照），每 16ms 最多向 TSX 交付一次；遇到终态/错误事件立即冲刷不延迟。
  - 对 `terminal.data` 按 `terminalId` 拼接缓冲字节块，每 16ms 或超过 64 KiB 立即冲刷。
  - 对其他低频业务事件（审批请求、会话列表变更、MCP 状态变更）零延迟直通。

### 3.3 Electron `safeStorage` 三端原子迁移器（`secret_store.rs`）
- 承接 `M00` 已验证的三端兼容解密算法，补齐生产级事务安全：
  1. 在 `<userData>/nsh-secret-migration.journal.json` 写入迁移开始日志，并备份原 `config.json` 与 `database-security.json` 至 `.pre-nsh-backup`。
  2. 逐项解密 `SecretStore` 全部已封装密钥、`databaseSecurity` 的 `wrappedPassword`、`mcp/oauthCredentialStore`、`ocrCacheKeyProvider`、`chatgpt/accountStore`、`xaiGrok/credentialStore`。
  3. 用 NSH 自有原生系统密钥存储重新加密，**反向解密核验与原文一致**后原子替换元数据文件并标记 `version: 'nsh-v1'`。
  4. 失败时按 journal 自动恢复 `.pre-nsh-backup`，确保用户回退旧版 Electron 或重试仍 100% 完好；任何密钥原文严禁写入日志或返回给 TSX。

### 3.4 复用既有 48 个 `src/renderer/api/*Client.ts`
- 参考 `src/renderer/api/core.ts` 与 `src/preload/createBridge.ts`：
  - 在 `apps/desktop-nsh/src/api/bridge.ts` 中实现完全同构的 `DeepchatBridge`（`invoke` + `on`，使用 `zod` `{ jitless: true }`）。
  - 评估将 `src/renderer/api/*Client.ts` 中与 DOM/Vue 无关的 48 个客户端提取至 `src/shared/api/`（或直接从 `apps/desktop-nsh/src/api/` 复用），仅把 `core.ts` 与 `runtime.ts`（剪贴板/打开外链/窗口 ID/平台信息）绑定到 NSH 原生 API！这一步可省去数千行重复客户端代码！

---

## 4. 实施步骤清单

- [ ] **Step 1**：搭建 `apps/desktop-nsh/ext/deepchat-native` Cargo 配置与 `#[native_module("deepchat-native")]` 导出骨架，确认 `.nsh/types/deepchat-native.d.ts` 自动生成。
- [ ] **Step 2**：实现 `supervisor.rs` + `rpc_client.rs` + `host_callbacks.rs`，跑通与 `M02` Headless Core 的双向通信与优雅退出。
- [ ] **Step 3**：实现 `stream_coalescer.rs` 并用高频模拟流压测，验证不丢终态且 JS 唤醒频率稳定在 <=60Hz。
- [ ] **Step 4**：实现 `secret_store.rs`（三端原生钥匙串 + Electron `safeStorage` 兼容解密与 journal 原子迁移），编写 Rust `cargo test` 覆盖正常迁移、中途中断恢复、密码错误与无钥匙串降级。
- [ ] **Step 5**：实现 `sandbox_http.rs`（独立源 + 一次性 Token + 严格 CSP + 路径穿越拒绝）与 `media_cache.rs`。
- [ ] **Step 6**：实现 `apps/desktop-nsh/src/api/bridge.ts` 并复用既有 48 个类型化 API Client；补齐 `runtime.ts` 的 NSH 适配（`Clipboard`、`openUrl`、`currentWindow().id`、`platform`）。

---

## 5. 验收与自检命令

- [ ] `cargo test --manifest-path apps/desktop-nsh/ext/deepchat-native/Cargo.toml` 全部通过（覆盖 RPC 帧协议、流式合并、安全存储迁移回滚、沙箱 HTTP 越权拒绝）。
- [ ] `nsh check apps/desktop-nsh && nsh test apps/desktop-nsh` 通过。
- [ ] 在真实本机拉起 NSH + Headless Core：成功调用 `sessions.listLightweight`、`providers.listSummaries`、`chat.send` 并收到完整合并后的流式响应。
- [ ] 强杀 NSH 后确认 Headless Core 与 `dim-host` 全部退出无残留。
- [ ] 仓库检查通过：`pnpm run format:check && pnpm run lint && pnpm run typecheck`。

---

## 6. 收尾清理清单（PR 合入前必做）

- [ ] 移除开发期联调 Mock Bridge。
- [ ] 在同一 PR 中执行 `git rm .sdd/nsh-migration/modules/M04-nsh-rust-ext-bridge.md`。
- [ ] 更新 [PROGRESS.md](../PROGRESS.md) 中 `M04` 状态为 `✅ Done（文档已清理）`。
- [ ] 勾选 [plan.md](../plan.md) 中 `2.2` 及 `2.3` 的客户端适配部分。
