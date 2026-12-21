# M12：Phase 4 Wave 2 — 统一加密持久化存储、FTS 与精确向量扫描迁入 Rust（淘汰 DuckDB）

> **所属阶段**：Phase 4 Wave 2 ｜ **前置依赖**：`M11` ｜ **解锁下游**：`M13`
> **文档清理规范**：本波次迁入验收并移除 Node 数据库/DuckDB 绑定后，**必须在同一 PR 中执行 `git rm .sdd/nsh-migration/modules/M12-rust-wave2-storage-vector.md`** 并更新 [PROGRESS.md](../PROGRESS.md) 为 `✅ Done（文档已清理）`。

---

## 1. 波次目标与关键架构红线

将 DeepChat 的全部核心持久化存储统一收口到 **Rust SQLite + SQLCipher 引擎**：
1. 接管主加密 SQLite 数据库（替换 `better-sqlite3-multiple-ciphers`），包含设置、服务商、MCP、Agent、会话、记忆主表、定时任务、OCR 缓存、同步日志与启动损坏检测/修复机制。
2. 将**记忆向量存储与知识库向量存储**从 `@duckdb/node-api` 迁入纯 Rust 精确向量扫描（基于统一 SQLite 表存储定长浮点向量 Blob + Rust SIMD/多线程余弦相似度扫描），**彻底淘汰重型 `@duckdb/node-api` 及其跨平台 VSS 扩展分发链路**！
   - 架构依据：`docs/decisions/memory-architecture.md` 早已放弃持久化 HNSW 近似索引，改为普通向量表精确扫描——这使脱离 DuckDB 在 Rust 中既更轻又更快！

> **⚠️ 铁律：单一写入者（Single Writer）**
> 严禁 Node 进程与 Rust 进程同时打开并直连写入同一个 SQLite 数据库文件！Wave 2 切换完成的瞬间，**Rust 成为所有数据库文件的唯一打开者与唯一写入者**；尚未在 Wave 3–5 迁入 Rust 的 Node 领域模块，统一通过本机 `StorageProxy` 反向通道（批量事务 RPC）读写数据库，确保 100% WAL 安全与零锁冲突。

---

## 2. 参考现有代码

- 主库初始化、加密与损坏恢复：
  - `src/main/app/data/database.ts`、`src/main/app/databaseInitializer.ts`、`src/main/app/databaseStartup.ts`、`src/main/app/databaseSecurity.ts`
  - `src/main/data/`（15 个文件：`databaseConnection.ts`、`databaseStartupRecovery.ts`、`sqliteCopyOrder.ts`、`sqliteCopyExclusions.ts` 等）
- 各领域数据表定义（Schema 唯一真相，Rust 必须 100% 兼容既有表结构与迁移版本号！）：
  - `src/main/settings/data/`、`src/main/provider/data/`、`src/main/mcp/data/`、`src/main/agent/data/`、`src/main/session/data/`、`src/main/memory/data/`、`src/main/scheduler/data/`、`src/main/ocr/ocrArtifactStore.ts`
- DuckDB 向量与知识库存储：
  - `src/main/memory/infra/memoryVectorStore.ts`、`legacyV1Reader.ts`、`legacyVssLoader.ts`
  - `src/main/knowledge/database/knowledgeDatabase.ts`
- 备份恢复与旧版导入：
  - `src/main/sync/backupArchive.ts`、`src/main/app/startupMigrations/legacyChatImportService.ts`
- 记忆检索质量门禁：
  - `test/main` 下的 `pnpm run test:memory` 与 `pnpm run test:memory:eval`（固定合成语料精确/中文/路径/代码/语义/混合查询评估！）

---

## 3. 目标 Rust 存储架构

新建内部共享 Rust crate（如 `native/deepchat-storage/`，同时被 `ext/deepchat-native` 与后续合并后的统一 Rust 守护进程依赖）：

```text
native/deepchat-storage/
├── Cargo.toml                 # rusqlite (bundled-sqlcipher-vendored-openssl), fts5, serde_json, zstd/zip
└── src/
    ├── lib.rs
    ├── connection.rs          # SQLCipher 连接池/写队列（单一写连接 + 只读连接）、WAL、PRAGMA 校验
    ├── security.rs            # 加密启停、改密、原生密钥解锁、孤儿 WAL 与损坏检测修复（对齐 databaseStartupRecovery）
    ├── schema_compat.rs       # 兼容既有全部 SQLite 表结构、Schema 诊断与向前迁移
    ├── fts.rs                 # SQLite FTS5 全文检索（含子串匹配与 LIKE 通配符转义，对齐近期修复）
    ├── vector_store.rs        # 记忆与知识库向量表（BLOB f32）+ 纯 Rust SIMD 精确余弦相似度扫描 + 异常隔离标记
    ├── duckdb_importer.rs     # 一次性只读迁移器：仅在检测到遗留 .v2.duckdb / 知识库 duckdb 时导出向量至 SQLite（兼容窗口后删除）
    ├── backup.rs              # 原子备份归档与恢复（支持大库流式打包，兼容既有 backupArchive 格式）
    └── proxy_rpc.rs           # 供 Wave 3-5 过渡期尚未迁移的 Node 模块通过本机通道执行受控事务/查询
```

---

## 4. 实施步骤清单

- [ ] **Step 1**：审计全部既有 SQLite Schema、PRAGMA 配置与 SQLCipher 密码派生参数（**务必确认 `rusqlite` SQLCipher 版本与 `better-sqlite3-multiple-ciphers` 默认加密兼容性参数如 `cipher_compatibility = 4` 完全一致**，否则打不开老用户的加密库！）。
- [ ] **Step 2**：实现 `connection.rs`、`security.rs`、`schema_compat.rs` 与 `fts.rs`，用真实 1.2.x 生成的加密库与非加密库跑通只读/读写/改密/损坏修复测试。
- [ ] **Step 3**：实现 `vector_store.rs`（精确扫描）与一次性 `duckdb_importer.rs`，将遗留记忆向量与知识库向量无损迁移到 SQLite 向量表（失败时保留原 `.duckdb` 不删并写入隔离标记）。
- [ ] **Step 4**：实现 `proxy_rpc.rs`，将 Node Headless Core 中的底层数据库适配器切换为通过 `StorageProxy` 调用 Rust 唯一写入者，确保同一进程树内不再加载 `better-sqlite3-multiple-ciphers` 与 `@duckdb/node-api`。
- [ ] **Step 5**：把 `database-security.routes` 与备份归档底层逻辑切向 Rust，通过既有大体积备份冒烟测试（`smoke:backup`）与记忆检索质量评估（`test:memory` / `test:memory:eval`）。
- [ ] **Step 6**：移除 `better-sqlite3-multiple-ciphers`、`@duckdb/node-api`、`level` 及 `scripts/installVss.js` / `scripts/smoke-duckdb-vss.js`，更新打包脚本并记录安装包体积与内存骤降数据至 [PROGRESS.md](../PROGRESS.md)。

---

## 5. 验收与自检命令

- [ ] 用 Electron 1.2.x / NSH 首版本生成的真实加密 SQLCipher 数据库（含历史会话、记忆、知识库）原地启动 Wave 2：100% 直接解锁读取，零数据丢失。
- [ ] 固定合成语料记忆检索评估（精确、中文、路径、代码、语义、混合）指标不低于原 DuckDB 实现，且 P95 查询延迟符合软期限。
- [ ] 模拟迁移中途强杀进程与孤儿 WAL 场景：重启后安全恢复或隔离，绝不静默覆盖用户数据。
- [ ] 打包产物中不再包含 `@duckdb/node-api`、DuckDB `.duckdb_extension` 与 `better-sqlite3-multiple-ciphers` `.node` 二进制（预计安装包净减 40–80 MB）。
- [ ] `cargo test -p deepchat-storage`、`nsh check`、`nsh test` 与全量回归测试通过。

---

## 6. 收尾清理清单（PR 合入前必做）

- [ ] 在同一 PR 中执行 `git rm .sdd/nsh-migration/modules/M12-rust-wave2-storage-vector.md`。
- [ ] 更新 [PROGRESS.md](../PROGRESS.md) 中 `M12` 状态为 `✅ Done（文档已清理）` 并记录 Wave 2 实测性能与体积收益。
- [ ] 勾选 [plan.md](../plan.md) 中 `4.2`。
