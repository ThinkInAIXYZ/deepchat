# M11：Phase 4 Wave 1 — 零存储耦合的基础设施与媒体能力迁入 Rust

> **所属阶段**：Phase 4 Wave 1 ｜ **前置依赖**：`M10` ｜ **解锁下游**：`M12`
> **文档清理规范**：本波次迁入验收并移除对应 Node 依赖后，**必须在同一 PR 中执行 `git rm .sdd/nsh-migration/modules/M11-rust-wave1-infra-media.md`** 并更新 [PROGRESS.md](../PROGRESS.md) 为 `✅ Done（文档已清理）`。

---

## 1. 波次目标与排序理由

**为什么第一个迁它们？**
这 5 项能力均**不拥有核心业务数据库表写权**，却在 Node 侧绑定了最重、最易在不同 OS/架构构建失败的 C++/Rust N-API 插件（`node-pty`、`@parcel/watcher`、`opendal`、`sharp`、`@arcships/light-ocr`、`@ff-labs/fff-node`）。先将它们迁入 Rust，可以零数据迁移风险地快速裁掉大量脆弱原生二进制，并立即降低进程数与内存占用。

---

## 2. 待迁出模块与目标 Rust 替换映射

| 迁出能力 | 现有 Node 实现与依赖 | 目标 Rust 实现与归属 |
|---|---|---|
| **1. 交互式终端 PTY** | `src/main/terminal/`、`src/main/agent/acp/auth/acpTerminalAuthRunner.ts`、`src/main/agent/acp/runtime/acpTerminalManager.ts`；依赖 `node-pty` | Rust `portable-pty`（放于 `ext/deepchat-native` 或统一 `deepchat-daemon` crate）；`terminal.routes` 由 NSH 直接走 Rust，不再经 Node 转发！ |
| **2. 工作区文件监听与快速文件搜索** | `src/main/platform/fileWatcher/`（含 `fileWatcherUtilityHost` 独立子进程）+ `src/main/workspace/fileSearcher.ts`；依赖 `@parcel/watcher`、`@ff-labs/fff-node` | Rust `notify` + 去抖/防短暂缺失误删状态机（复用原有 `eventCoalescer` 语义）+ `ignore`/`nucleo` 搜索；**顺势淘汰 `fileWatcherUtilityHost` 独立 Node 子进程**！ |
| **3. 云存储读写后端** | `src/main/sync/cloudStorageService.ts`；依赖 `opendal` + 8 个 `@opendal/lib-*` 平台二进制包 | Rust 原生 `opendal` crate（`opendal` 本身就是 Rust 库！）——通过本机 RPC 暴露给尚在 Node 的 `sync` 编排层，直到 Wave 3 合并进 Rust。 |
| **4. 图像编解码与缩略图处理** | `src/main/platform/imageCache.ts`、`src/main/ocr/imagePreprocessor.ts`、`src/main/lib/watermark.ts`；依赖 `sharp` + `@img/*` | Rust `image` + `fast_image_resize` + `resvg` crate；移除全平台 `sharp` 预构建二进制与 `scripts/install-sharp-for-platform.js`。 |
| **5. 离线文字识别（OCR）** | `src/main/ocr/`（19 文件，含 `lightOcrHelper` 独立子进程）；依赖 `@arcships/light-ocr` | 复用/整合既有 `native/dim-source/crates/dim-ocr` 与有界队列/并发/取消控制，淘汰 `lightOcrHelper` Node 进程。 |

---

## 3. 路由无缝切流机制（保持 NSH UI 零改动）

在 `ext/deepchat-native` 的 `CoreBridge.invoke(routeName, ...)` 中引入**本地 Rust 路由拦截表（Strangler Router）**：
- 若 `routeName` 已迁入 Rust（本波次：`terminal.*`、部分 `workspace.watch*` / `workspace.search*`、`ocr.*`），直接由 Rust 本地执行并按既有事件契约推送给 TSX，**完全绕过 Node Headless Core**。
- 尚未迁入 Rust 的 Node 模块（如 `sync` 仍需云存储读写、ACP 仍需 PTY）在过渡期内通过既有 `host_req` 反向通道调用 Rust 的 `opendal` / `pty` / `ocr` 能力。
- NSH TSX 界面层无需修改任何业务调用代码！

---

## 4. 实施步骤清单

- [ ] **Step 1**：在 Rust 扩展/核心 crate 中引入 Strangler Router 机制（支持按路由名前缀把流量从 Node 切向 Rust）。
- [ ] **Step 2**：迁移 **终端 PTY**（`portable-pty`），接入 `terminal.routes` 与 `terminal.events`，验证多终端缩放、UTF-8 字符边界、中文输入与退出清理；为 ACP 终端提供反向调用能力；移除 `node-pty`。
- [ ] **Step 3**：迁移 **文件监听与文件搜索**（`notify` + 去抖防误删 + 忽略规则），下线 `fileWatcherUtilityHost` 子进程，移除 `@parcel/watcher` 与 `@ff-labs/fff-node`。
- [ ] **Step 4**：迁移 **OpenDAL 云存储**与 **图像处理**（`opendal`、`image`），移除 `opendal` N-API 包、`@opendal/lib-*` 与 `sharp`。
- [ ] **Step 5**：迁移 **离线 OCR 管线**（保持有界并发、交互优先、防跨会话饥饿、缓存密钥加密与异常退出回收临时目录），下线 `lightOcrHelper`，移除 `@arcships/light-ocr`。
- [ ] **Step 6**：更新 `scripts/package-nsh.mjs`，将已移除的 N-API 原生产物从打包清单剔除，测量并记录 Wave 1 的包体与内存收益至 [PROGRESS.md](../PROGRESS.md)。

---

## 5. 验收与自检命令

- [ ] 终端交互、工作区文件实时同步（含短暂原子替换保存不误删持久状态）、云备份上传下载（对照既有 `smoke:opendal:native` 场景）、图片压缩/预览、离线 OCR 识别与取消三端全通过。
- [ ] `package.json` 及打包产物中不再包含 `node-pty`、`@parcel/watcher`、`opendal`、`sharp`、`@arcships/light-ocr`、`@ff-labs/fff-node`。
- [ ] 常驻后台进程减少 2 个（`fileWatcherUtilityHost`、`lightOcrHelper` 已退役）。
- [ ] `cargo test`、`nsh check`、`nsh test`、Headless Core 回归测试与仓库 `lint`/`typecheck` 全绿。

---

## 6. 收尾清理清单（PR 合入前必做）

- [ ] 删除已被 Rust 接管的旧 Node 实现文件与脚本（如 `scripts/install-sharp-for-platform.js`、`scripts/smoke-light-ocr.js`、`src/main/fileWatcherUtilityHostEntry.ts`、`src/main/lightOcrHelperEntry.ts`）。
- [ ] 在同一 PR 中执行 `git rm .sdd/nsh-migration/modules/M11-rust-wave1-infra-media.md`。
- [ ] 更新 [PROGRESS.md](../PROGRESS.md) 中 `M11` 状态为 `✅ Done（文档已清理）` 并记录 Wave 1 实测性能。
- [ ] 勾选 [plan.md](../plan.md) 中 `4.1`。
