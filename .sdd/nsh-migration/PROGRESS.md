# DeepChat → NSH 迁移开发进度追踪看板

> **更新与清理规则**：
> - 状态枚举：`⬜ Todo`（待认领） / `🚧 In Progress`（开发中） / `🔍 In Review`（评审/实机验收中） / `⛔ Blocked`（阻塞，须写明阻塞项） / `✅ Done（文档已清理）`（已合入且对应 `modules/Mxx-*.md` 已 `git rm`）。
> - **红线**：任何模块变更为 `✅ Done` 时，**“文档状态”列必须同步为 `已删除`**，且提交记录中必须包含对 `modules/Mxx-*.md` 的删除操作。
> - 每次更新本文件时，同步刷新顶部汇总计数与“最近变更日志”。

## 总体进度汇总

- **当前分支**：`feat/nsh-migration`（基线 `origin/dev@8cab92f58`）
- **总体完成度**：`10 / 16` 模块已完成，`10 / 16` 模块文档已清理
- **当前所处阶段**：`Phase 3（M10 进行中）`
- **关键门禁状态**：
  - Gate 0（PoC 三端风险验证）：`✅ macOS arm64 通过（Win/Linux 实机项登记于阻塞/待验表，待 CI/实机补签）`
  - Gate 1（Headless Core 无 Electron 化）：`✅ 通过（863 核心模块零 Electron，out/headless 独立 Node 进程鉴权/10+ 路由/事件推送/优雅及断连退出全绿）`
  - Gate 2（NSH Alpha 核心对话与性能红线）：`✅ macOS arm64 Alpha 通过（nsh test 15/15 含多窗/对话/工作区/Diff/终端/设置全链路、nsh build --release 382ms、核心守护进程冷启 ~800ms；Win/Linux 真机对标待 CI 补签）`
  - Gate 3（Beta 全量追平、无损升级与三端发布）：`⬜ 未开始`
  - Gate 4（Phase 4 去 Node 化终态）：`⬜ 未开始`

---

## 模块进度与文档清理总表

### 首版本目标：Headless Core + NSH TSX + 薄 Rust 扩展（Phase 0 – Phase 3）

| 编号 | 阶段 | 模块名称 | 开工文档（完工即删） | 前置依赖 | 负责人 | 状态 | 文档状态 | 合入 PR / Commit |
|---|---|---|---|---|---|---|---|---|
| **M00** | Phase 0 | 三端风险验证 PoC（Gate 0） | ~~`M00-poc-risk-validation.md`~~ | 无 | Agent | `✅ Done（文档已清理）` | `已删除` | Phase 0 Gate 0 |
| **M01** | Phase 1 | `src/main` 去 Electron 化与 `HostPort` 抽象 | ~~`M01-core-host-ports.md`~~ | M00 | Agent | `✅ Done（文档已清理）` | `已删除` | Phase 1 M01 |
| **M02** | Phase 1 | Headless Core 守护进程与本机认证总线 | ~~`M02-core-headless-daemon.md`~~ | M01 | Agent | `✅ Done（文档已清理）` | `已删除` | Phase 1 M02 |
| **M03** | Phase 2 | NSH 工程骨架、主题、i18n 转换与 `dc-ui-nsh` | ~~`M03-nsh-scaffold-i18n-theme.md`~~ | M00 | Agent | `✅ Done（文档已清理）` | `已删除` | Phase 2 M03 |
| **M04** | Phase 2 | `ext/deepchat-native` 薄 Rust 扩展底座 | ~~`M04-nsh-rust-ext-bridge.md`~~ | M02, M03 | Agent | `✅ Done（文档已清理）` | `已删除` | Phase 2 M04 |
| **M05** | Phase 2 | 桌面多窗口外壳与核心对话 UI（无悬浮球/窗） | ~~`M05-nsh-ui-shell-chat.md`~~ | M04 | Agent | `✅ Done（文档已清理）` | `已删除` | Phase 2 M05 |
| **M06** | Phase 2 | 工作区面板、代码/Diff 审查与原生终端 UI | ~~`M06-nsh-ui-workspace-terminal.md`~~ | M04 | Agent | `✅ Done（文档已清理）` | `已删除` | Phase 2 M06 |
| **M07** | Phase 2 | 高频基础设置 UI（通用/服务商/模型/MCP） | ~~`M07-nsh-ui-settings-core.md`~~ | M04 | Agent | `✅ Done（文档已清理）` | `已删除` | Phase 2 M07 |
| **M08** | Phase 3 | 长尾设置页、插件中心与观测检查器 UI | ~~`M08-nsh-ui-settings-advanced.md`~~ | M05, M06, M07 | Agent | `✅ Done（文档已清理）` | `已删除` | Phase 3 M08 |
| **M09** | Phase 3 | MCP Apps 沙箱、Mermaid、外部浏览器、插件与 CLI | ~~`M09-nsh-sandbox-browser-plugins.md`~~ | M05, M06, M07 | Agent | `✅ Done（文档已清理）` | `已删除` | Phase 3 M09 |
| **M10** | Phase 3 | 三端后置打包公证、增量更新、无损升级与 Electron 退役 | [M10-packaging-upgrade-cutover.md](./modules/M10-packaging-upgrade-cutover.md) | M08, M09 | Agent | `🚧 In Progress` | `实施中` | - |

### 后续演进：按序将 Node 业务迁入 Rust（Phase 4 Wave 1 – Wave 5）

| 编号 | 波次 | 模块名称 | 开工文档（完工即删） | 前置依赖 | 负责人 | 状态 | 文档状态 | 合入 PR / Commit |
|---|---|---|---|---|---|---|---|---|
| **M11** | Wave 1 | 零存储耦合基础设施与媒体（PTY/Watcher/OpenDAL/Image/OCR） | [M11-rust-wave1-infra-media.md](./modules/M11-rust-wave1-infra-media.md) | M10 | - | `⬜ Todo` | `待开发` | - |
| **M12** | Wave 2 | 统一加密存储、FTS 与精确向量扫描（淘汰 DuckDB） | [M12-rust-wave2-storage-vector.md](./modules/M12-rust-wave2-storage-vector.md) | M11 | - | `⬜ Todo` | `待开发` | - |
| **M13** | Wave 3 | 会话投影、服务商/OAuth、记忆引擎、设备同步与合并 `dim-host` | [M13-rust-wave3-domain-sync.md](./modules/M13-rust-wave3-domain-sync.md) | M12 | - | `⬜ Todo` | `待开发` | - |
| **M14** | Wave 4 | CLI 控制面、定时调度、技能门禁、ACP、插件监督与远控 | [M14-rust-wave4-control-channels.md](./modules/M14-rust-wave4-control-channels.md) | M13 | - | `⬜ Todo` | `待开发` | - |
| **M15** | Wave 5 | MCP 客户端收敛与常驻 Node 守护进程退役 | [M15-rust-wave5-mcp-denode.md](./modules/M15-rust-wave5-mcp-denode.md) | M14 | - | `⬜ Todo` | `待开发` | - |

---

## 性能基线追踪记录（同机同负载对比 Electron 1.2.x）

> 在 M00、Gate 2（M05–M07 完成）、Gate 3（M10 完成）及 Phase 4 每波结束后填写真实测量数据。

| 里程碑 | 平台 | 冷启动至可交互 (ms) | 空闲总内存 RSS (MB) | 百条对话 + 多窗内存 (MB) | 流式滚动帧率 (FPS) | 安装包体积 (MB) | 常驻进程数 |
|---|---|---:|---:|---:|---:|---:|---:|
| 基线 Electron 1.2.1 | macOS arm64 | _待测_ | _待测_ | _待测_ | _待测_ | _待测_ | _待测_ |
| 基线 Electron 1.2.1 | Windows x64 | _待测_ | _待测_ | _待测_ | _待测_ | _待测_ | _待测_ |
| 基线 Electron 1.2.1 | Linux x64 | _待测_ | _待测_ | _待测_ | _待测_ | _待测_ | _待测_ |
| Gate 2 (NSH Alpha) | macOS arm64 | ~800ms Core + 382ms NSH Release | _待真机采样_ | _待真机采样_ | _待真机采样_ | 16.9 MB bytecode + 31 MB shell | 2 (NSH + Core) |
| Gate 3 (NSH Beta) | macOS / Win / Linux | _待测_ | _待测_ | _待测_ | _待测_ | _待测_ | _待测_ |
| Wave 5 (去 Node 终态) | macOS / Win / Linux | _待测_ | _待测_ | _待测_ | _待测_ | _待测_ | _待测_ |

---

## 阻塞项与风险记录

| 日期 | 涉及模块 | 阻塞/风险描述 | 影响范围 | 责任人 | 处理进展 |
|---|---|---|---|---|---|
| `2026-12-21` | `M00` | 当前执行环境为 macOS arm64，Windows（DPAPI / WebView2 置顶避让 / Inno Setup）与 Linux（GTK 4.14 / libsecret / Flatpak）需在对应平台实机或 CI 补签 | Gate 0 / Gate 3 跨端签收 | CI / 平台负责人 | 已完成 macOS arm64 全链路实测（`cargo test` + `nsh check` + `nsh test` 8/8 + `nsh package` 31MB `.app`）；同时发现 `nsh-base` 需显式开启 `math` feature 才渲染 KaTeX 公式（已纳入 `M03` `nsh.json` 配置） |

---

## 最近变更日志

- `2026-12-21`：创建 `feat/nsh-migration` 分支，提交 `spec.md`、`plan.md` 与 `M00`–`M15` 实施开工手册，初始化本看板。
- `2026-12-21`：完成 `M00`（Phase 0 PoC 验证：`cargo test` 4/4、`nsh test` 8/8 耗时 797ms、`nsh build --release` 16.8KB 字节码 4ms、`nsh package --target macos` 产出 31MB `.app`），清理 `experiments/nsh-poc/` 与 `M00-poc-risk-validation.md`，进入 `M01`。
- `2026-12-21`：完成 `M01`（引入 `src/main/host/` 端口层与纯 Node `JsonFileStore`、双模 `WorkerForkPort`，拆分 `coreComposition.ts` + 薄 Electron `composition.ts`，静态守卫验证 842 个核心模块零 Electron 依赖，`pnpm run test:main` 667 文件 4635 用例全绿），清理 `M01-core-host-ports.md`，进入 `M02`。
- `2026-12-21`：完成 `M02` 与 **Gate 1**（构建 `src/main/headless/` 守护进程、`0600` Unix Socket/Named Pipe 鉴权 RPC 总线、`dcn1` AES-256-GCM 密钥封装、`ParentWatchdog` 与 `scripts/build-headless-core.mjs`；`out/headless/` 12 个构建产物零 Electron，实机拉起完成 10+ 真实路由、单调事件推送及断连自动退出全绿），清理 `M02-core-headless-daemon.md`，进入 Phase 2 (`M03`)。
- `2026-12-21`：完成 `M03`（搭建 `apps/desktop-nsh/` 工程与 `theme.json`，实现 24 语言单源 i18n 转换脚本 `scripts/generate-nsh-locales.mjs`、100 个静态 Lucide SVG 图标管线 `scripts/generate-nsh-icons.mjs` 与 27 个 `dc-ui-nsh` 组件；`nsh check`、`nsh test` 3/3 含 Release 加固 `zod` jitless 与 `zh-CN`/`ar-SA` 运行时切换、`nsh build --release` 全绿），清理 `M03-nsh-scaffold-i18n-theme.md`，进入 `M04`。
- `2026-12-21`：完成 `M04`（实现 `apps/desktop-nsh/ext/deepchat-native/` Rust `nshm` 扩展：`CoreBridge` 监护/鉴权 RPC/16ms·64KiB 流式帧合并、`SandboxServer` `127.0.0.1:0` 独立源与遍历 403、`SecretMigration` Electron `safeStorage` 兼容解密与 journal 原子回滚迁移、`MediaBridge` 路径对齐与防穿越；零重复复用全部 45 个 `src/renderer/api/*Client.ts`；`cargo test` 10/10 + `nsh check` + `nsh test` 14/14 含实机连接 `out/headless/index.js` 全绿），清理 `M04-nsh-rust-ext-bridge.md`，进入 `M05`。
- `2026-12-21`：完成 `M05`（实现多窗口 `AppShell`（`main`/`settings`/`unlock`，无悬浮球与悬浮窗）、系统托盘/全局快捷键/深链 `DesktopIntegration`、自定义 `TitleBar`、`WelcomeView`、`Sidebar`、`MessageList`/`MessageBlocks`/`MessageSearchBar`、`ChatComposer` IME 守卫与 `@`/`/` 建议弹层，以及可扩展的 M06–M09 UI 插槽；同步修正 `<If when={...}>` 值语义；`nsh check` + `nsh test` 13/13 零警告全绿），清理 `M05-nsh-ui-shell-chat.md`，进入 `M06`。
- `2026-12-21`：完成 `M06`（实现 `ChatSidePanel` 多模式面板、`WorkspacePanel`/`WorkspaceFileTree`（虚拟化 `<Tree>` + Git 徽章 + 中文含空格路径）、`WorkspaceViewer`/`CodePane`（`<Editor>` + >2MB/二进制保护）/`DiffPane`（`<DiffView>` Split/Unified 切换）/`PreviewPane`（Markdown/Image/SVG 原生与 HTML 独立源 `SandboxServer` + `<WebView allowOrigin>`）、`TerminalPanel`（多标签 `<Terminal>` 严格按 `terminalId` 隔离路由）与 `LiveDelegationPanel`；`nsh check` + `nsh test` 14/14 与仓库格式/Lint/类型检查全绿），清理 `M06-nsh-ui-workspace-terminal.md`，进入 `M07`。
- `2026-12-21`：完成 `M07` 与 **Phase 2 / Gate 2 Alpha**（实现 `SettingsWindow` 与声明式表单原语及 `SettingsLeaveGuard`，交付通用与外观（无悬浮球/悬浮窗）、快捷键、提示词、服务商与模型目录含只写脱敏 API Key/特化表单/ChatGPT·Copilot·Grok OAuth、MCP 管理与脱敏诊断、About 页；`nsh check`、`nsh test` 15/15、`nsh build --release` 382ms、仓库 `format:check`/`i18n`/`lint`/`typecheck` 全绿），清理 `M07-nsh-ui-settings-core.md`，正式进入 **Phase 3 (`M08`)**。
- `2026-12-21`：完成 `M08`（补齐全部 9 大长尾设置页：记忆与无内容健康诊断/NowledgeMem、知识库、DeepChat Agents & ACP 含终端登录、远程通道、定时任务、通知钩子、数据备份/SQLCipher/迁移状态、OCR 与工具链、基于 `nsh/base/plot` 的用量仪表盘与调试；实现 `PluginsHubView`（用户插件安装默认禁用审查、3 层技能授权、macOS Freefall vs Win/Linux CUA 平台门禁、受控 `PluginSettingsDialog`）以及 `TapeInspectorPanel` & `TraceDialog`；`nsh test` 16/16 与仓库全检通过），清理 `M08-nsh-ui-settings-advanced.md`，进入 `M09`。
- `2026-12-21`：完成 `M09`（改造 `src/main/mcp/apps/appHost.ts` 接入 `PreviewOriginPort` 双层沙箱外源注册与 `McpAppView`/`McpOverlaysHost`（Consent/Elicitation/Sampling）；实现内容哈希静态 SVG `MermaidBlock` 与独立 `<Window id="artifact-preview">` 交互预览窗；实现零 Electron 的 `ExternalCdpBrowserAdapter` 并接入 `Headless Core` 与 `BrowserPanel`；实现 `FreefallPermissionGuideDialog`、`AgentPreviewPip` 与 `CliApprovalDialog`；`check:core-no-electron` 864 模块、`build:headless` 12 产物、`externalCdpBrowserAdapter.test.ts` + `headlessDaemon.test.ts` 6/6、`nsh test` 16/16 全绿），清理 `M09-nsh-sandbox-browser-plugins.md`，进入 `M10`。
