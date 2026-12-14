# DeepChat 贡献指南

欢迎提交 Bug、修复、功能建议或参与维护。

## 开发流程

我们使用 GitHub 管理 Issue 和 Pull Request。

- 小型修复可在完成基本功能和启动检查后直接基于 `dev` 开发。
- 大型功能和重构应使用短生命周期功能分支，评审后合入 `dev`。
- 外部贡献者应先 Fork 仓库，再向 `dev` 提交 Pull Request。
- 发布分支和 `main` 遵循[发版渠道规则](./docs/rules/release-channels.md)。

## 本地开发环境

1. 安装 `package.json` 允许范围内的 Node.js 和 pnpm；`mise.toml` 固定了已验证版本。
2. 安装 Electron 和原生依赖所需的操作系统构建工具。
3. 安装依赖和随包运行时：

   ```bash
   pnpm install
   pnpm run installRuntime
   ```

4. 启动开发应用：

   ```bash
   pnpm run dev
   ```

原生或运行时源码变更可能需要执行仓库准备步骤，并具备本地 Rust/C++ 工具链。正式安装包包含所需运行时，用户无需安装 Rust。

## 贡献实践

- 保持改动聚焦，在 PR 中说明用户可见或维护层面的结果。
- 原生能力必须留在隔离的 preload 边界后，不得暴露凭证或私有用户数据。
- 用户可见的渲染层文案必须经过现有 i18n 流程。
- 不要提交构建产物、凭证、令牌或私有用户数据。

### 供应商预设

新增预设应复用随应用发布的驱动。模型发现、凭证检查和默认地址归 `src/main/provider/` 管理。请在 PR 中写明测试模型 ID 和原生请求的验证结果。

如果驱动缺少必要能力，先单独提交并合入相应的基础设施 PR。PR Check 会拒绝同时新增预设并修改 Dim 桥接层、原生宿主、SDK 补丁、源码准备脚本或运行时锁文件的 PR。推理请求必须经过原生链路。

## 代码风格与验证

- 使用 TypeScript、Vue 3 Composition API 和仓库已有的 UI 原语。
- Oxfmt 强制单引号、无分号和 100 列宽。
- 使用 Conventional Commits，主题不超过 50 个字符；不要添加 AI 共同作者。
- 提交评审前运行：

   ```bash
   pnpm run format
   pnpm run i18n
   pnpm run lint
   pnpm run typecheck
   ```

- 运行最小相关的 main、renderer 或端到端测试，并说明未运行的检查。

## Pull Request 流程

1. 保持 PR 聚焦，说明受影响的行为或契约。
2. UI 变更请附截图或 GIF。
3. 常规工作以 `dev` 为目标分支，合并前取得维护者批准。
4. 只有已批准且提交已存在于 `dev` 的发布分支才能以 `main` 为目标。
5. 按需关联 Issue；不得包含密钥或私有数据。

## 问题反馈

贡献相关问题请使用 `question` 标签创建 Issue。

## 许可证

贡献内容遵循项目许可证。
