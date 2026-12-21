# M01：`src/main` 去 Electron 化与 `HostPort` 宿主端口抽象

> **所属阶段**：Phase 1 ｜ **前置依赖**：`M00` ｜ **解锁下游**：`M02`
> **文档清理规范**：本模块开发验收并合入后，**必须在同一 PR 中执行 `git rm .sdd/nsh-migration/modules/M01-core-host-ports.md`** 并更新 [PROGRESS.md](../PROGRESS.md) 为 `✅ Done（文档已清理）`。

---

## 1. 模块目标

把 `src/main` 中 **100 个直接 `import 'electron'` 的文件** 按职责剥离，引入显式注入的 `HostPort` 抽象层与通用 `forkWorker()` 子进程派生器，使除 Electron 桌面壳适配层（`src/main/desktop/`、`src/main/host/electron/`）之外的所有业务逻辑**零 Electron 运行时依赖**，同时保持现有 Electron 应用 100% 正常工作且全量 Vitest / Playwright E2E 绿灯。

---

## 2. 现状精确清单（100 个导入 `electron` 的文件分类）

### A 类：仅使用路径 / 版本 / 外部打开（约 55 个文件，工作量最轻）
- `src/main/agent/acp/**`（4 个：`acpRegistryService.ts`、`acpProcessManager.ts`、`acpSessionPersistence.ts`、`acpTerminalManager.ts`）
- `src/main/app/`（`databaseInitializer.ts`、`databaseStartup.ts`、`logging.ts`、`rendererPerformanceLogService.ts`、`routes.ts`、`startupMigrations/legacyChatImportService.ts`）
- `src/main/config/`（`migration.ts`、`settingsStore.ts`）
- `src/main/hook/index.ts`、`src/main/knowledge/database/knowledgeDatabase.ts`、`src/main/logging/index.ts`
- `src/main/memory/infra/legacyVssLoader.ts`、`src/main/platform/imageCache.ts`、`src/main/platform/nativeMediaCache.ts`
- `src/main/plugin/index.ts`、`src/main/project/index.ts`、`src/main/provider/providerDbLoader.ts`、`src/main/provider/settings.ts`
- `src/main/remote/conversation/runner.ts`、`src/main/skill/**`（3 个）、`src/main/sync/**`（2 个）、`src/main/upgrade/**`（3 个）
- `src/main/lib/`（`activateApp.ts`、`externalUrl.ts`、`runtimeHelper.ts`）、`src/main/workspace/openInApp/detectors.ts`、`src/main/mcp/mcpClient.ts`、`src/main/mcp/enterpriseIdentityManager.ts`、`src/main/mcp/mcpOAuthProvider.ts`、`src/main/mcp/apps/appHost.ts`、`src/main/provider/auth/chatgpt/index.ts`、`src/main/provider/auth/xaiGrok/index.ts`

### B 类：`safeStorage` 凭据加密（7 个文件，高敏感）
- `src/main/config/secretStore.ts`
- `src/main/app/databaseSecurity.ts`
- `src/main/mcp/oauthCredentialStore.ts`
- `src/main/ocr/ocrCacheKeyProvider.ts`
- `src/main/provider/auth/chatgpt/accountStore.ts`
- `src/main/provider/auth/xaiGrok/credentialStore.ts`
- `src/main/app/composition.ts`（装配点）

### C 类：`utilityProcess.fork` 后台工作进程（3 个文件）
- `src/main/platform/fileWatcher/watcherHostClient.ts`（入口 `src/main/fileWatcherUtilityHostEntry.ts`）
- `src/main/scheduler/schedulerProcessManager.ts`（入口 `src/main/schedulerUtilityHostEntry.ts`）
- `src/main/agent/shared/process/backgroundExecSessionManager.ts`（入口 `src/main/backgroundExecUtilityHostEntry.ts`）

### D 类：核心域中夹杂的少量桌面/网络 API（约 12 个文件）
- `net`（`src/main/agent/acp/catalog/acpRegistryService.ts`、`src/main/remote/runtime/adapter.ts`）→ 统一改用 `undici` / 注入 `HttpFetchPort`
- `powerMonitor`（`src/main/scheduler/index.ts`）→ 注入 `PowerEventsPort`（Headless 下可由宿主通过 RPC 通知或回退时钟漂移检测）
- `dialog` / `clipboard` / `nativeImage`（`src/main/device/index.ts`、`src/main/file/index.ts`、`src/main/workspace/index.ts`、`src/main/workspace/openInApp/linuxDesktopEntries.ts`、`src/main/lib/watermark.ts`、`src/main/lib/scrollCapture.ts`）→ 分别收口至 `DesktopDialogPort`、`ClipboardPort`、`ImageCodecPort`（图像编解码用已有 `sharp` 替代 `nativeImage`）
- `BrowserWindow` 引用残留（`src/main/provider/auth/githubCopilotDeviceFlow.ts`、`githubCopilotOAuth.ts`、`provider/auth/index.ts`、`src/main/remote/index.ts`、`src/main/deeplink/actions.ts`、`src/main/routes/index.ts`、`src/main/notifications/electronWindowNotificationTargets.ts`）→ 替换为无 Electron 依赖的 `ClientTargetPort` / `AuthPresentationPort`
- `protocol` / `session`（`src/main/app/protocols.ts`、`src/main/mcp/apps/sandboxProtocol.ts`、`src/main/mcp/apps/sandboxRegistry.ts`、`src/main/workspace/workspacePreviewProtocol.ts`、`src/main/platform/proxy.ts`）→ 协议注册保留在 Electron 壳；Headless 模式下由 `PreviewOriginPort` 指向 Rust 扩展提供的本地 HTTP 沙箱；`proxy.ts` 的 Electron `session.setProxy` 变为可选回调（Node 自身网络已由 `undici` + `https-proxy-agent` 处理）

### E 类：纯 Electron 桌面壳目录（保留在 Electron 壳，不进入 Headless Core）
- `src/main/appMain.ts`、`src/main/app/mainProcess.ts`、`src/main/app/splashWindow.ts`、`src/main/app/clipboardIpc.ts`、`src/main/app/rendererIpcSecurity.ts`
- `src/main/desktop/**`（23 个文件，含窗口、托盘、菜单、快捷键、悬浮球、YoBrowser、Freefall 引导窗等）
- `src/main/notifications/electronWindowNotificationTargets.ts`

---

## 3. 目标目录与接口设计

新增 `src/main/host/` 目录（严格显式注入，严禁全局单例查找）：

```text
src/main/host/
├── ports.ts              # 聚合接口定义：AppPathsPort, SecretCryptoPort, ShellPort, DialogPort,
│                         # ClipboardPort, PowerEventsPort, WorkerForkPort, ClientWindowPort,
│                         # PreviewOriginPort, ProxySessionPort, UpdaterHostPort
├── electronHost.ts       # Electron 过渡实现（封装 app / safeStorage / shell / dialog / utilityProcess / session）
├── headlessHost.ts       # 无头守护进程实现（环境变量+参数路径 / 宿主回调用 RPC 或原生密钥桥 / child_process.fork）
└── workerProcess.ts      # 统一 ManagedWorker 接口（屏蔽 Electron UtilityProcess 与 Node ChildProcess 差异）
```

### 关键接口约定
1. **`AppPathsPort`**：`getUserDataPath()`、`getAppPath()`、`getResourcesPath()`、`getTempPath()`、`getAppVersion()`、`isPackaged()`、`getLocale()`。
2. **`SecretCryptoPort`**：`isAvailable()`、`encryptString(plain)`、`decryptString(buf)`、`getBackendName()`。
   - Electron 模式下直接代理 `safeStorage`。
   - Headless 模式下由 `M04` Rust 扩展在启动握手时提供的密钥服务能力（或本地加密回调）实现，确保老用户迁移与日常加解密走同一接口。
3. **`WorkerForkPort`**：`fork(entryScript, args, options) -> ManagedWorker`（统一 `postMessage` / `on('message')` / `on('exit')` / `kill()` / `pid`）。
   - 修改 `src/main/fileWatcherUtilityHostEntry.ts`、`schedulerUtilityHostEntry.ts`、`backgroundExecUtilityHostEntry.ts`：检测 `process.parentPort`（Electron `utilityProcess`）与 `process.send`（Node `child_process.fork`）双模兼容！
4. **移除 `electron-store` 强耦合**：检查 `src/main/config/settingsStore.ts` 与 `src/main/app/databaseSecurity.ts` 对 `electron-store` 的引用——`electron-store` 内部依赖 `electron.app.getPath('userData')`！必须显式传入 `cwd: paths.getUserDataPath()` 或替换为极薄的纯 Node JSON 原子读写存储（避免 `electron-store` 在非 Electron 下 `import('electron')` 崩溃！）。
5. **悬浮球与 YoBrowser 边界**：
   - 将 `FloatingButtonPresenter` 设为可选注入端口；无头模式下不实例化，但 `SettingsDatabase` / `config.routes.ts` 对旧悬浮球字段读取返回安全默认值、写入静默容错。
   - `YoBrowser` 工具路由抽象为 `BrowserAutomationPort`（Electron 模式注入现有 `YoBrowserPresenter`，无头模式注入占位或 `M09` 外部 CDP 适配器）。

---

## 4. 实施步骤清单

- [ ] **Step 1**：新建 `src/main/host/ports.ts` 与 `src/main/host/electronHost.ts`，封装全部 A–D 类宿主能力。
- [ ] **Step 2**：解决 `electron-store` 的隐式 `electron` 依赖（审计所有 `import ... from 'electron-store'` 文件并改为无 Electron 依赖的原子 JSON 存储实现，保持文件格式与路径 100% 向后兼容）。
- [ ] **Step 3**：重构 B 类（7 个 `safeStorage` 文件）改为构造期接收 `SecretCryptoPort`。
- [ ] **Step 4**：重构 C 类（3 个 `utilityProcess` 宿主 + 3 个 `*UtilityHostEntry.ts`）改为使用 `WorkerForkPort` 并支持 Node `child_process.fork` 双模通信。
- [ ] **Step 5**：批量重构 A 类（~55 个文件）与 D 类（~12 个文件），消除全部业务域对 `electron` 的直接导入。
- [ ] **Step 6**：拆分 `src/main/app/composition.ts` 为两层：
  - `createCoreComposition(hostPorts, ...)`（纯核心业务与全部 49 组路由 + 32 组事件，零 Electron 导入）
  - `attachElectronShell(core, ...)`（绑定 Electron 窗口、托盘、协议、预加载与 IPC）
- [ ] **Step 7**：新增静态守卫脚本（如 `scripts/check-core-no-electron.mjs`）并在 CI/本地校验核心模块依赖闭包中不含 `electron` 和 `electron-store`。

---

## 5. 验收与自检命令

- [ ] 运行核心零 Electron 静态依赖守卫，确认核心域及其全部传递导入不含 `electron`。
- [ ] 验证 3 个后台工作宿主在纯 `node`（非 Electron）进程下可被 `child_process.fork` 独立拉起、收发消息与终止。
- [ ] 运行仓库检查与既有测试：
  ```bash
  pnpm run format:check
  pnpm run lint
  pnpm run typecheck
  pnpm run test:main
  pnpm run e2e:smoke
  ```
- [ ] 验证 Electron 应用仍可正常启动、打开设置、运行对话、加密开库与关闭退出（无任何行为回归）。

---

## 6. 收尾清理清单（PR 合入前必做）

- [ ] 确认无临时调试代码残留。
- [ ] 在同一 PR 中执行 `git rm .sdd/nsh-migration/modules/M01-core-host-ports.md`。
- [ ] 更新 [PROGRESS.md](../PROGRESS.md) 中 `M01` 状态为 `✅ Done（文档已清理）`。
- [ ] 勾选 [plan.md](../plan.md) 中 `1.1`、`1.2`、`1.4`。
