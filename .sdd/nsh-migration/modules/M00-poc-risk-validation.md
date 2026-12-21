# M00：Phase 0 三端风险验证 PoC（Gate 0）

> **所属阶段**：Phase 0 ｜ **前置依赖**：无 ｜ **解锁下游**：`M01`、`M03`
> **文档清理规范**：Gate 0 放行且本 PoC 临时代码（`experiments/nsh-poc/`）清理归档后，**必须执行 `git rm .sdd/nsh-migration/modules/M00-poc-risk-validation.md`** 并更新 [PROGRESS.md](../PROGRESS.md) 为 `✅ Done（文档已清理）`。

---

## 1. 模块目标

在**完全不修改现有 Electron 生产代码**的前提下，于隔离目录 `experiments/nsh-poc/` 内用 **2–3 周** 把 NSH 迁移中最具颠覆风险的 **5 项技术假设** 在 **macOS、Windows、Linux 三端实机** 全部打穿，形成可复现的性能基线和 Gate 0 放行结论。

---

## 2. 建议目录结构（临时隔离，最终删除）

```text
experiments/nsh-poc/
├── nsh.json                     # 混合模式配置（dependencies 指向 ext/poc-native）
├── theme.json                   # 从 src/renderer 导出的 shadcn cssVars 主题样例
├── App.tsx                      # 多窗口 + 5 个压测/验证标签页入口
├── src/
│   ├── ChatStressPage.tsx       # 场景 1：100 条混合消息流式 TextView 压测
│   ├── ComposerLabPage.tsx      # 场景 2：RichEditor (@mention / /命令 / IME / 拖放粘贴)
│   ├── SandboxWebViewPage.tsx   # 场景 3：独立源 HTTP + WebView (MCP App / Mermaid)
│   └── SafeStoragePage.tsx      # 场景 4：Electron safeStorage 样本解密核验
└── ext/
    └── poc-native/              # Rust nshm crate
        ├── Cargo.toml
        └── src/
            ├── lib.rs           # #[native_module("poc-native")]
            ├── safe_storage.rs  # 三端只读兼容解密 Electron safeStorage
            ├── sandbox_http.rs  # 127.0.0.1 随机端口独立源 + Nonce + CSP
            └── sidecar.rs       # 拉起子进程 + Unix Socket/Named Pipe 握手与退出清理
```

---

## 3. 五项必测场景与具体实施步骤

### 场景 1：长对话流式渲染与选择复制压测
- **参考现有代码**：`src/renderer/src/components/chat/MessageList.vue`、`src/renderer/src/components/markdown/MarkdownRenderer.vue`。
- **实施要点**：
  1. 用 NSH `<List>`（支持 `inverted`）加载 100 条真实复杂对话（包含 GFM 宽表格、行内/块级 KaTeX 公式、200 行 TypeScript/Rust 代码块、自定义工具调用折叠卡片、静态 SVG 流程图 `<Image>`）。
  2. 模拟 50 tokens/s 高频流式向末条消息 `<TextView options={{ streaming: true }} selectable />` 追加文本，运行 `--fps` 监控。
  3. 人工实测：快速滚轮/触控板惯性滚动时流式不抢占滚动位置；跨多个段落与代码块拖动选择中文文本，按 `Cmd/Ctrl+C` 复制，确认无列表符号/操作按钮文字混入。

### 场景 2：`RichEditor` 聊天输入器交互对标
- **参考现有代码**：`src/renderer/src/components/chat/ChatInputBox.vue`、`src/renderer/src/components/chat/nodes/*`（`FileReferenceView`、`SkillChipView`、`SessionReferenceView`、`CommandFormView`）、`src/renderer/src/components/chat/mentions/*`。
- **实施要点**：
  1. 用 `nsh/base` 的 `createRichEditor` + `defineExtension` 注册 1 个原子行内节点（如 `mention` / `skillChip`）并挂 `addNodeView`。
  2. 注册 `RichEditorPlugin` 拦截 `ArrowUp`/`ArrowDown`/`Enter`/`Escape` 驱动候选项浮层。
  3. 绑定 `onCompositionChange`：在 macOS 拼音、Windows 微软拼音、Linux Fcitx5/IBus 下输入中文，确认**候选态按 Enter 上屏绝不触发发送消息**，非候选态 `Enter` 发送、`Shift+Enter` 换行。
  4. 实测 `onPasteFiles`（截图粘贴与文件复制）与 `onFileDrop`（从系统文件管理器拖入文件）。

### 场景 3：Electron `safeStorage` 三端兼容解密验证（红线）
- **参考现有代码**：
  - `src/main/config/secretStore.ts`
  - `src/main/app/databaseSecurity.ts`
  - `.agents/skills/deepchat-data-import/SKILL.md`（已记录 Electron `safeStorage` 跨平台加密格式！）
- **实施要点**：
  1. 分别在 macOS、Windows、Linux 用现版 Electron DeepChat 生成测试配置（含 1 个加密 API Key + 1 个启用了加密的 SQLCipher 数据库密码）。
  2. 在 `ext/poc-native/src/safe_storage.rs` 中实现只读解密：
     - **macOS**：读取 Keychain 中 `DeepChat Safe Storage` 密码 → PBKDF2-HMAC-SHA1（salt `saltysalt`, 1003 次迭代, 16 字节）→ 解密 `v10` 前缀 AES-128-CBC（IV 16 字节空格 `0x20`）。
     - **Windows**：调用 Win32 `CryptUnprotectData`（DPAPI）直接解密。
     - **Linux**：按 `safeStorageBackend` 支持 `v11`（Secret Service / `libsecret` / KWallet，salt `saltysalt`, 1 次迭代）与 `v10`（`peanuts` 回退密码），并验证无密钥环环境下的错误分类与手动密码回退。
  3. 用解出的密码在 Rust 中（或交给 `better-sqlite3-multiple-ciphers`）成功 `SELECT count(*) FROM sqlite_master` 验证可读无损。

### 场景 4：本地独立源 `<WebView>` 沙箱 + Windows 置顶层级验证
- **参考现有代码**：`src/main/mcp/apps/sandboxProtocol.ts`、`src/main/mcp/apps/appHost.ts`、`src/main/htmlRender/document.ts`。
- **实施要点**：
  1. `ext/poc-native/src/sandbox_http.rs` 绑定 `127.0.0.1:0`（随机端口），为每个视图生成 32 字节一次性 URL Token，响应头设置严格 CSP 与 `X-Content-Type-Options: nosniff`。
  2. 在 NSH 中用 `<WebView src={url} allowOrigin={origin} onMessage={...} />` 加载一个真实 MCP App HTML 和一个 Mermaid 交互页，测试 `window.nsh.postMessage` ↔ `ref.postMessage` 双向通信。
  3. **Windows 专项必测**：在 `<WebView>` 旁打开 `<Menu>` / `<Select>` / `<Popover>` / `<Dialog>`，验证 NSH Windows 后端下锚定弹出窗口（独立弹出 HWND）或避让布局是否被 WebView2 遮挡；确认禁用列表内嵌 WebView 改由离屏 SVG `<Image>` 的可行性。

### 场景 5：子进程托管 + 三端最小打包与系统集成验证
- **实施要点**：
  1. 在 `ext/poc-native/src/sidecar.rs` 拉起一个最小 Node 子进程（或 `deepchat-dim-host`），通过私有权限 Unix Socket（`0600`）/ Windows Named Pipe 传递一次性握手 Token 并完成 1 次请求-响应 + 流式事件推送。
  2. 测试强制杀掉 NSH 进程（`kill -9` / 任务管理器结束任务）后，子进程在 5 秒内通过心跳/管道 EOF 自动退出，无孤儿残留。
  3. 验证 `nsh/desktop`：`Window`（主窗 + 设置窗共享同一 signal）、隐藏标题栏拖拽、`Tray`、`GlobalShortcut`、`Menu`。
  4. 三端执行 `nsh package`，同时记录 Electron 1.2.1 在同一台机器上的冷启动/内存基线填入 [PROGRESS.md](../PROGRESS.md)。

---

## 4. Gate 0 验收与放行清单

- [ ] macOS、Windows、Linux 三端均可跑通 `nsh run`、`nsh test`、`nsh package`。
- [ ] 百条消息 + 流式输出三端滚动流畅（macOS ProMotion 接近 120 FPS，Win/Linux 稳定 60 FPS），中文跨段落选区复制无乱码/控件杂字。
- [ ] 三端中文输入法组合态按 Enter 不误发，`@mention` 原子节点、图片粘贴与文件拖放正常。
- [ ] 三端真实 Electron `safeStorage` 密文与加密 SQLCipher 数据库 100% 解密成功。
- [ ] 本地独立源 `<WebView>` 双向通信正常，Windows 端确认了无遮挡的交互方案。
- [ ] 强杀主进程后子进程 5 秒内自动退出无残留。
- [ ] 已将实测基线数据写入 [PROGRESS.md](../PROGRESS.md)，并记录任何需规避的 NSH 平台差异。

---

## 5. 收尾清理清单（Gate 0 完成后必做）

- [ ] 删除临时实验目录 `experiments/nsh-poc/`（不要把实验代码带入正式生产目录）。
- [ ] 在同一 PR 中执行 `git rm .sdd/nsh-migration/modules/M00-poc-risk-validation.md`。
- [ ] 更新 [PROGRESS.md](../PROGRESS.md) 中 `M00` 状态为 `✅ Done（文档已清理）`，将 Gate 0 更新为 `✅ 通过`。
- [ ] 勾选 [plan.md](../plan.md) 中 `0.1`–`0.5`。
