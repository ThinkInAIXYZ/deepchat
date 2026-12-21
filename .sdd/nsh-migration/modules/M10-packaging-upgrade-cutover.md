# M10：三端后置组装打包、签名公证、增量自我更新、无损升级与 Electron 退役

> **所属阶段**：Phase 3 ｜ **前置依赖**：`M08`、`M09` ｜ **解锁下游**：`Gate 3`、`M11`（Phase 4）
> **文档清理规范**：首版本 NSH 正式切流且 Electron 旧壳清理合入后，**必须在同一 PR 中执行 `git rm .sdd/nsh-migration/modules/M10-packaging-upgrade-cutover.md`** 并更新 [PROGRESS.md](../PROGRESS.md) 为 `✅ Done（文档已清理）`。

---

## 1. 模块目标

打通 NSH 首版本的**生产级三端发布工程链路**，完成老用户从 Electron 1.2.x 原地升级到 NSH 2.0 的全矩阵验证，切换自动更新体系至 `nsh/updater`，并在 Beta 稳定转正后有序退役 Electron 渲染壳与旧打包配置。

---

## 2. 参考现有代码与构建脚本

- 现有打包配置与签名公证：`electron-builder.yml`、`build/entitlements.mac.plist`、`build/nsis-installer.nsh`、`scripts/notarize.js`、`scripts/notarize-dmg.js`、`scripts/afterPack.js`
- 现有资产与插件构建：`scripts/build-cli.mjs`、`scripts/build-dim-host.mjs`、`scripts/build-freefall-plugin-runtime.mjs`、`scripts/build-cua-plugin-runtime.mjs`、`scripts/plugin.mjs`、`scripts/install-runtime.mjs`、`scripts/installVss.js`
- 现有更新模块：`src/main/upgrade/`、`patches/electron-updater@6.8.9.patch`
- NSH 官方打包与更新规范：`nsh package`、`nsh update-manifest`、`nsh/updater`

---

## 3. 详细工程方案

### 3.1 统一后置组装脚本 `scripts/package-nsh.mjs`
`nsh package` 产出轻量原生应用基底，由 `scripts/package-nsh.mjs` 统一注入 DeepChat 的随包运行时与官方插件并执行平台签公证：

1. **前置资产准备**（复用既有脚本）：
   - `pnpm run build:headless`（Headless Core + 3 workers）
   - `pnpm run cli:build`（`out/cli/`）
   - `pnpm run build:dim-host`（`deepchat-dim-host` + provenance manifest）
   - 平台插件打包（macOS：`freefall` + `feishu` + `nowledge-mem` + `memcode`；Win/Linux：`cua` + `feishu` + `nowledge-mem` + `memcode`）
   - `duckdb` VSS 与 `runtime/node`、`runtime/uv`、`resources/skills`、`resources/cdn`
2. **macOS（`arm64` / `x64`）组装与公证流程**：
   - 运行 `nsh package apps/desktop-nsh --target macos --arch <arch>`（**不传 `--sign`**，先出未签名 `.app` 基底）。
   - 将 `out/headless`、`node_modules`（仅 Headless Core 运行时必需原生模块）、`runtime/`、`cli/`、`plugins/`、`resources/` 写入 `DeepChat.app/Contents/Resources/core/`；将 `DeepChat Freefall.app` 拷入 `Contents/Helpers/`。
   - **由内向外签名**：先签 `Contents/Resources/core/` 下的二进制/dylib/node_modules `.node` 与 `Contents/Helpers/DeepChat Freefall.app` → 再带 Hardened Runtime（`--options runtime --timestamp`）和 `entitlements` 签名主 `DeepChat.app` → `codesign --verify --deep --strict`。
   - `ditto` 打包提交 `xcrun notarytool submit --wait` → `xcrun stapler staple` → `spctl --assess` 校验。
   - 生成分发用 `.dmg`（公证装订）与供 `nsh/updater` 使用的 `DeepChat-<ver>-macos-<arch>.tar.gz`。
3. **Windows（`x64` / `arm64`）组装与签名流程**：
   - 运行 `nsh package apps/desktop-nsh --target windows`。
   - 将 `core/`（Headless Core + 运行时 + 插件 + CLI）拷入 `.nsh/out/DeepChat/core/`。
   - `signtool`（带 SHA256 与时间戳）签 `DeepChat.exe` 及内置 `.exe`/`.dll`/`.node`。
   - 扩展 `nsh package` 生成的 `.iss` Inno Setup 脚本，确保将 `core/` 完整打包并保留原地升级与卸载清理注册项（`--nsh-unregister`），用 `ISCC.exe` 编译 `DeepChat-<ver>-windows-<arch>-setup.exe` 并签名。
   - 生成供 `nsh/updater` 使用的已签名 `DeepChat-<ver>-windows-<arch>.zip`。
4. **Linux（`x64` / `arm64`）双渠道打包流程**：
   - 渠道一（原生包）：`nsh package --target linux --format deb`（及 `appimage`/`tar.gz`），后置注入 `core/` 并校验 `.desktop`、`x-scheme-handler/deepchat` 与权限。明确标注依赖 `libgtk-4-1` 与 `libwebkitgtk-6.0-4`（Ubuntu 24.04+ / Fedora 40+）。
   - 渠道二（**Flatpak 一等渠道**）：基于 `nsh package --target linux --format flatpak` 生成的 manifest 补充 `core/` 安装步骤与所需 XDG 门户权限，产出 `.flatpak` 单文件包，自带 GNOME GTK 4.14 + WebKitGTK 6.0 runtime 兜底老发行版。

### 3.2 自动更新切换至 `nsh/updater`
- 在 `apps/desktop-nsh/nsh.json` 中配置 `updater`（含签名公钥 `publicKey` 与稳定版 / `beta` 频道清单）。
- 在 NSH UI（`AboutPage` 与全局更新横幅）接入 `nsh/updater`：`checkForUpdate`、`downloadUpdate`（进度条）、`installAndRestart` / `installOnQuit`。
- 发布 CI 中运行 `nsh update-manifest *.tar.gz *.zip --previous <prev>/* --notes ... --key ...` 生成带 **zstd 增量补丁**的 `latest.json` 与 `latest.json.sig`。

### 3.3 Electron 1.2.x → NSH 原地无损升级测试矩阵（上线硬门禁）
必须在干净虚拟机/真机上完成以下全部用例并归档脱敏证据：
1. **macOS (arm64 + x64)**：
   - 未加密 DB + API Key + ChatGPT/MCP OAuth + 已启用 Freefall + 多条历史会话与记忆 → 原地覆盖安装 NSH `.app` → 启动自动完成 `safeStorage` 迁移，无需重新登录、历史与记忆 100% 可读。
   - 启用 SQLCipher 加密 DB（`safeStorage` 托管密码）→ 原地升级 → 自动无感解锁；故意模拟迁移写入中断（kill -9）→ 重启后 journal 恢复/回滚成功无数据损坏。
   - 旧配置开启了悬浮球（`floatingButtonEnabled: true`）→ 升级后静默忽略不报错、主窗正常启动。
2. **Windows (x64 + arm64)**：
   - 旧 NSIS 安装版升级至 NSH Inno Setup 安装版，验证 `%APPDATA%\DeepChat` 用户数据目录路径一致（通过 `nsh.json` `dataDir` 对齐既有 Electron `userData` 路径！**关键细节：务必核对三端 `userData` 路径与 NSH 默认 `dataDir` 的一致性，避免升级后读到空目录！**）。
   - 验证 DPAPI 密文迁移、WebView2 存在与卸载缺失时的降级提示、SmartScreen 签名与卸载保留用户数据。
3. **Linux (x64 + arm64)**：
   - 验证 `libsecret` / KWallet 迁移以及无密钥守护进程环境下手动密码解锁提示；验证原生 `.deb`（Ubuntu 24.04）与 Flatpak（Ubuntu 22.04 / Debian 12）跨发行版运行。

> **⚠️ 极其关键的路径对齐检查**：
> - Electron 默认 `app.getPath('userData')`：
>   - macOS：`~/Library/Application Support/DeepChat`
>   - Windows：`%APPDATA%\DeepChat`
>   - Linux：`~/.config/DeepChat`
> - NSH 默认 `dataDir`（按 `id = com.wefonk.deepchat`）：
>   - macOS：`~/Library/Application Support/com.wefonk.deepchat`
>   - Windows：`%APPDATA%\com.wefonk.deepchat`
>   - Linux：`$XDG_DATA_HOME/com.wefonk.deepchat`
> - **必须在 `ext/deepchat-native` 传给 Headless Core 的 `--user-data-dir` 中显式兼容并沿用既有 Electron `userData` 目录**（或在 `nsh.json` / Rust 路径解析器中固定指向既有目录），否则老用户升级后会看到一个全新的空白数据目录！

### 3.4 Beta 转正与 Electron 旧壳退役步骤
待 Beta 通道经过足够验证并正式发布稳定版后，单独提一个清理 PR：
- 移除 `src/renderer/`（Vue 3 旧界面，**先确认 `src/renderer/src/i18n/` 已迁出为仓库顶层 `locales-source/` 或 `apps/desktop-nsh/locales/` 单一真相源！**）、`src/dc-ui/`、`src/shadcn/`、`src/preload/`、`src/main/desktop/`、`src/main/host/electronHost.ts`、`src/main/appMain.ts`。
- 移除 `electron`、`electron-vite`、`electron-builder`、`electron-updater`、`electron-window-state`、`electron-store`、`@electron/notarize`、`patches/electron-updater@6.8.9.patch`、Vue/Pinia/TipTap/xterm/markstream 等仅旧前端使用的依赖。
- 保留 `src/main`（Headless Core）供 Phase 4（`M11`–`M15`）逐波迁入 Rust。

---

## 4. 实施步骤清单

- [ ] **Step 1**：核对并锁定三端用户数据目录（`userData`）兼容策略，确保 NSH 版本原地读取既有 `DeepChat` 数据目录。
- [ ] **Step 2**：编写 `scripts/package-nsh.mjs` 与 CI 工作流（PR 构建校验无密钥，Release 构建注入签名公证密钥），打通 macOS/Windows/Linux（含 Flatpak）三端产出。
- [ ] **Step 3**：接入 `nsh/updater`、配置签名公钥与 `beta`/正式频道清单，跑通 zstd 增量补丁生成与真机端到端自我更新。
- [ ] **Step 4**：在三端干净真机/虚拟机跑完 3.3 无损升级与断电回滚矩阵，并把 Gate 3 性能对比数据写入 [PROGRESS.md](../PROGRESS.md)。
- [ ] **Step 5**：发布 NSH Beta 公测并修复阻断反馈；正式切流后执行 3.4 退役 Electron 旧壳（确保迁移 `i18n` 唯一源目录）。

---

## 5. 验收与自检命令

- [ ] 三端干净环境安装与首次启动通过（macOS 公证装订 `spctl --assess` 通过、Windows 签名验签通过、Linux `.deb` 与 Flatpak 均通过）。
- [ ] 三端 Electron 1.2.x → NSH 原地升级（加密库 + 非加密库 + OAuth + 插件 + 旧悬浮球配置）100% 无损通过。
- [ ] 跨版本自我更新（`nsh/updater` zstd 差分补丁下载、验签、替换重启）三端实机通过。
- [ ] Electron 退役后 `pnpm install --frozen-lockfile`、`pnpm run lint`、`pnpm run typecheck`、`nsh check`、`nsh test` 与 Headless Core 集成测试全绿。

---

## 6. 收尾清理清单（PR 合入前必做）

- [ ] 清理过渡期双壳切换脚本与临时构建配置。
- [ ] 在同一 PR 中执行 `git rm .sdd/nsh-migration/modules/M10-packaging-upgrade-cutover.md`。
- [ ] 更新 [PROGRESS.md](../PROGRESS.md) 中 `M10` 状态为 `✅ Done（文档已清理）`，将 Gate 3 标记为 `✅ 通过`，阶段推进至 `Phase 4`。
- [ ] 勾选 [plan.md](../plan.md) 中 `3.4`、`3.5`、`3.6`。
