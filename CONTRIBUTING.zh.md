# DeepChat 贡献指南

欢迎提交 Bug、修复、功能建议或参与维护。

## 开发流程

我们使用 GitHub 管理 Issue 和 Pull Request。

- 小型修复可在完成基本功能和启动检查后直接基于 `dev` 开发。
- 大型功能和重构应使用短生命周期功能分支，评审后合入 `dev`。
- 外部贡献者应先 Fork 仓库，再向 `dev` 提交 Pull Request。
- 发布分支和 `main` 遵循[发版渠道规则](./docs/rules/release-channels.md)。

## 架构概览

DeepChat 采用 **「DeepChat 是车，Dim 是引擎」** 的架构，使用统一根目录 Rust 工作区（`Cargo.toml`）与原生 NSH 桌面壳（无需 Node.js 或 JavaScript 包管理器）：

- **桌面应用（`apps/desktop-nsh`）**：NSH TSX 界面（`src/`、`i18n/`、`locales/`、`assets/`）与薄 Rust 扩展（`apps/desktop-nsh/ext/deepchat-native`）。`apps/desktop-nsh/nsh.json` 是应用版本号的唯一来源。
- **内置 Dim 引擎（`native/dim/`）**：来自 [arcships/dim](https://github.com/arcships/dim) 的最小 MIT 代理引擎与可复用基础 crate（`dim-agent-types`、`dim-agent-runtime`、`dim-agent-capabilities`、`dim-agent-aimux`、`dim-agent-questions`、`dim-session-title`、`dim-agent-attachments`、`dim-codemode`、`dim-ocr`、`dim-modality`、`dim-modality-aimux`、`dim-image-understanding`、`dim-goal`、`dim-agent-scheduler`；排除 `dim-app-server`/`dim-cli`/`dim-acp`/`web/`）。上游提交与文件摘要记录在 `native/dim/UPSTREAM.json`，通过 `cargo xtask sync-dim` 同步与校验。
- **DeepChat 产品层（`native/deepchat-core`、`native/deepchat-storage`、`native/deepchat-infra`、`native/deepchat-cli`）**：负责 SQLCipher 加密存储（`app_db/agent.db`，实现 Dim 的 `TimelineStore`）、插件管理、CUA/Freefall 与 YoBrowser、知识库、代理记忆、技能目录与自动草稿、会话级 MCP 管理、ACP 外部代理、Remote/IM 远程通道、服务商/OAuth/密钥目录以及原生 `deepchat` 本机控制 CLI——通过窄宿主 Trait 与 `DeepChatPlugin`（`ToolRegistry`/`ToolProvider`、`PrepareContext`、`LoadPrompt`、`Permission::advisors`）接入 Dim。
- **共享契约（`src/shared/`）**：纯 TypeScript 类型与路由/事件描述（无运行时 Schema 依赖，不依赖外部 JavaScript 包）。
- **工程自动化（`xtask/`）**：跨平台 Rust 任务入口，可直接运行 `cargo xtask <cmd>`，或使用 `./scripts/x <cmd>`（macOS/Linux）、`scripts\x.cmd <cmd>` / `scripts\x.ps1 <cmd>`（Windows）。

## 本地开发环境

1. 安装 [Rust](https://www.rust-lang.org/)、[NSH CLI](https://nsh.dev/) 与 [Biome](https://biomejs.dev/)；[mise.toml](./mise.toml) 固定了已验证版本（`cargo xtask` 也可按需下载并校验 Biome）。无需安装 Node.js 或 JavaScript 包管理器。
2. 安装对应操作系统的本地构建依赖：
   - **macOS**：Xcode Command Line Tools
   - **Windows**：Visual Studio C++ Build Tools
   - **Linux**：GTK4、WebKitGTK 6 与 libsecret 开发头文件
3. 安装仓库提交钩子（可选，推荐）：

   ```bash
   cargo xtask hooks-install
   ```

4. 启动开发应用：

   ```bash
   nsh run apps/desktop-nsh
   ```

5. *（可选）* 仅当需要测试依赖可选外部工具链（`uv`、`node`、`cloudflared`）的功能时，执行：

   ```bash
   cargo xtask install-runtime
   ```

正式安装包内置原生运行时与原生 `deepchat` CLI（`native/deepchat-cli`），终端用户无需安装 Rust 或 Node.js。

## 贡献实践

- 保持改动聚焦，在 PR 中说明用户可见或维护层面的结果。
- 原生能力、密钥和存储必须收口在类型化共享契约（`src/shared/contracts/`）和 NSH 桥接层（`apps/desktop-nsh/src/api/` + `apps/desktop-nsh/ext/deepchat-native`）之后，不得向界面层暴露凭证或底层原生句柄。
- 可执行预览必须运行在独立沙盒源上并保持安全隔离。
- 用户可见文案须通过 NSH 本地化流程（`tr()` + `apps/desktop-nsh/i18n/` -> `apps/desktop-nsh/locales/`），并复用现有界面原语（`apps/desktop-nsh/src/ui/`）。
- DeepChat 产品逻辑不要写入 `native/dim/`；同步上游 Dim 时使用 `cargo xtask sync-dim --rev <ref>`，并通过 `cargo xtask sync-dim --check` 校验摘要。
- 不要提交构建产物、凭证、令牌或私有用户数据。

### 供应商预设

新增预设应复用 `native/deepchat-core/src/providers.rs` 与 `native/deepchat-core/src/llm.rs` 中已有的进程内 Rust 驱动（模型目录元数据维护在 `resources/model-db/providers.json`）。请在 PR 中写明测试模型 ID 以及一次真实原生对话请求的验证结果。

如果驱动缺少必要能力，请先单独提交并合入相应基础设施 PR。不要将新增供应商预设与上游 Dim 同步或无关的运行时重构混在同一 PR 中。

## 代码风格与验证

- **TypeScript / TSX / JSON**：使用 NSH TSX（`apps/desktop-nsh`）和纯 TypeScript（`src/shared`），由 [biome.json](./biome.json) 强制单引号、无分号、100 列宽。
- **Rust**：遵循 `cargo fmt` 与 `cargo clippy --workspace --all-targets -- -D warnings`。
- **提交规范**：使用 Conventional Commits（`type(scope): subject`，主题不超过 50 个字符）；不得添加 AI 共同作者。
- 提交评审前运行跨平台校验命令（可通过 `cargo xtask <cmd>`、`./scripts/x <cmd>` 或 `scripts\x.cmd <cmd>` 执行）：

  ```bash
  cargo xtask fmt --check       # cargo fmt + Biome 格式检查（去掉 --check 可自动格式化）
  cargo xtask lint              # cargo clippy + Biome lint
  cargo xtask locales --check   # 校验 i18n 并检查生成文案同步
  cargo xtask icons --check     # 检查已提交 Lucide SVG 与图标注册表
  cargo xtask check-boundaries  # 零 Electron/Vue 依赖边界检查
  nsh check apps/desktop-nsh    # Rust 扩展与 NSH TypeScript 检查
  cargo xtask test              # cargo test --workspace + nsh test apps/desktop-nsh
  ```

  或一键运行完整预审门禁：

  ```bash
  cargo xtask ci
  ```

- 迭代期间可运行最小相关测试集（`cargo test -p <crate>`、`cargo test --workspace` 或 `nsh test apps/desktop-nsh`），并在 PR 中说明未运行的检查。

## Pull Request 流程

1. 保持 PR 聚焦，说明受影响的行为或契约。
2. UI 变更请附简洁的 BEFORE/AFTER ASCII 布局和/或截图。
3. 常规工作以 `dev` 为目标分支，合并前取得维护者批准。
4. 只有已批准且提交已存在于 `dev` 的发布分支（`release/<version>`）才能以 `main` 为目标。
5. 按需关联 Issue；不得包含密钥或私有数据。

## 问题反馈

贡献相关问题请使用 `question` 标签创建 Issue。

## 许可证

贡献内容遵循项目[许可证](./LICENSE)。
