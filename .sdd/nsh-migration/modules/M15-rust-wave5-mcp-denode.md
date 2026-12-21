# M15：Phase 4 Wave 5 — MCP 客户端收敛与常驻 Node 守护进程正式退役

> **所属阶段**：Phase 4 Wave 5（收官波次） ｜ **前置依赖**：`M14` ｜ **解锁下游**：`Gate 4`（全原生 Rust + NSH 终态）
> **文档清理规范**：本波次验收合入后，**先执行 `git rm .sdd/nsh-migration/modules/M15-rust-wave5-mcp-denode.md`** 更新 [PROGRESS.md](../PROGRESS.md)；随后按 [spec.md](../spec.md) 与 [README.md](../README.md) 完成长期文档提炼并删除整个 `.sdd/nsh-migration/` 临时目录！

---

## 1. 波次目标（终局里程碑）

将最后一个停留在 Node Headless Core 中的业务域 —— **MCP 客户端连接、协议协商、认证与 MCP Apps 宿主桥接** —— 完整迁入 Rust，随后：
1. **正式退役常驻的 Headless Core Node 守护进程**（删除 `src/main/` 残余 Node 主进程代码与 `out/headless/` 构建链路）。
2. **将随包 `runtime/node` 降级为“按需隔离的外部工具运行时”**：当且仅当用户实际启用某个基于 `npx` / Node 脚本的外部本地 MCP Server 或第三方插件时，才由 Rust 监督者以最小环境按需拉起隔离 Node 子进程，停用即回收。
3. 实现 DeepChat **全原生终态**：日常无外部 Node MCP 场景下，全程 **零 Node 进程、零 Chromium 进程**，仅运行单一 NSH + Rust 原生进程（含极低内存占用、毫秒级启动与原生体积）。

---

## 2. 待迁出 Node 模块清单

- `src/main/mcp/`（39 文件，19.8k 行）：
  - 新旧两代 MCP 传输协议（Streamable HTTP 现代无状态协议 + 旧版 SSE / Stdio 传输，以及内置内存服务 `inMemoryServers/`）
  - 不可变本地服务身份与配置代次（改名不改身份、改址/关键认证变更使旧绑定失效）
  - 工具/资源/提示词发现、JSON Schema 完整保留（外部 `$ref` 不联网解析、深度/节点数受限）、变更订阅与取消
  - 交互式 OAuth 外部浏览器回调、机器凭据、企业身份（`enterpriseIdentityManager.ts`）与脱敏诊断
  - 多轮输入、采样（Sampling）、引导（Elicitation）复用同一次请求
  - MCP Apps 宿主桥接（`apps/appHost.ts`、`apps/sandboxRegistry.ts`）直连 `M04` Rust `SandboxServer`
- 待清理 Node 依赖：`@modelcontextprotocol/client`、`@modelcontextprotocol/ext-apps`、`@modelcontextprotocol/sdk`、`@modelcontextprotocol/server`、残余 `src/main/headless/` 及 `scripts/build-headless-core.mjs`。

---

## 3. 详细实施步骤清单

- [ ] **Step 1**：在 `native/deepchat-core/` 中实现 Rust MCP 客户端层（可基于官方/社区 Rust `rmcp` crate 或封装严格遵循 MCP 新旧协议规范的传输层）：
  - 优先尝试现代 Streamable HTTP，仅收到明确旧协议信号时回退 SSE（认证失败/5xx/超时绝不误判回退）。
  - 完整支持 Stdio（不经 shell 拼接、最小环境、进程树清理）与内置内存服务（如内部上下文检索/内置预设服务）。
- [ ] **Step 2**：迁入不可变服务身份管理、Schema 有界校验、OAuth / 企业身份凭据存储（直连 `M04`/`M12` Rust 加密存储）与脱敏诊断面板数据投影。
- [ ] **Step 3**：迁入唯一 MCP 工具权限决策者、多轮 Sampling / Elicitation 交互流，以及 `McpAppHost` 直连本地 `SandboxServer`（彻底去掉经 Node 中转的一跳）。
- [ ] **Step 4**：通过 Strangler Router 将全部 `mcp.*` 路由与事件切至 Rust，验证全部内置/本地/远程新旧协议 MCP 服务与恶意 MCP App 沙箱案例通过。
- [ ] **Step 5**：**退役常驻 Headless Core 守护进程**：
  - 删除 `ext/deepchat-native/src/supervisor.rs` 对 Headless Core 的开机拉起逻辑与 `rpc_client.rs` / `StorageProxy` 过渡桥。
  - 删除残余 `src/main/`、`scripts/build-headless-core.mjs` 与 Headless Core 专属 `node_modules` 打包步骤。
  - 保留 `runtime/node` 仅作为外部工具链资产（由 `toolchains` / MCP Stdio 按需在受限子进程调用，停用即销毁）。
- [ ] **Step 6**：在 macOS、Windows、Linux 三端跑完终态全量实机验收、性能基准终测（对比 Electron 1.2.1 与 Gate 2/3）并填入 [PROGRESS.md](../PROGRESS.md)。

---

## 4. 终态验收与自检命令

- [ ] **零常驻 Node 验证**：在未启用任何基于 Node 的外部 MCP/插件配置下启动 DeepChat 并完成多轮对话、记忆检索、工作区终端、定时任务与设备同步，通过系统进程监视器确认**进程树中无任何 `node` 进程**。
- [ ] **按需 Node 隔离验证**：启用一个基于 `npx`/Node 的本地 MCP Server，确认按需拉起受限子进程并正常工作；关闭该 MCP Server 后子进程在 5 秒内完全回收。
- [ ] **MCP 全协议与安全验证**（对齐 `docs/requirements/mcp.md`）：
  - 新旧协议协商与正确回退（401/500/超时不误判）
  - OAuth 外部浏览器回调、机器凭据、企业身份与脱敏诊断
  - 恶意 MCP App 双层沙箱拦截、拒绝后轮询挂起与跨服务越权阻断
- [ ] **性能与包体终态达成**：三端实测常驻内存、冷启动耗时与安装包体积显著优于 Electron 1.2.x 及 Phase 3（记录完整数据对比）。
- [ ] `cargo test`、`nsh check`、`nsh test`、三端签名公证/Flatpak 安装及 `nsh/updater` 自我更新全部通过。

---

## 5. 收官清理清单（迁移全部结束时必做）

- [ ] 执行 `git rm .sdd/nsh-migration/modules/M15-rust-wave5-mcp-denode.md`。
- [ ] 更新 [PROGRESS.md](../PROGRESS.md) 中 `M15` 为 `✅ Done（文档已清理）`，Gate 4 标记为 `✅ 通过`，确认 `16 / 16` 模块全部清理。
- [ ] 将长期有效的非代码架构决策（NSH 界面边界、无头/原生 Rust 演进、YoBrowser 外部化、悬浮球退役、Linux Flatpak 策略、安全存储边界）提炼并更新到 `docs/requirements/` 与 `docs/decisions/`（严格遵守 `docs/rules/doc-boundaries.md`）。
- [ ] 最后执行 `git rm -r .sdd/nsh-migration/` 清理整个临时迁移工作区，完成迁移收官！
