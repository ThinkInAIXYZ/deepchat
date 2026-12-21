# M03：NSH 混合工程骨架、主题映射、i18n 单源管线与 `dc-ui-nsh` 基础组件库

> **所属阶段**：Phase 2 ｜ **前置依赖**：`M00`（可与 `M01`/`M02` 并行启动） ｜ **解锁下游**：`M04`、`M05`、`M06`、`M07`
> **文档清理规范**：本模块开发验收并合入后，**必须在同一 PR 中执行 `git rm .sdd/nsh-migration/modules/M03-nsh-scaffold-i18n-theme.md`** 并更新 [PROGRESS.md](../PROGRESS.md) 为 `✅ Done（文档已清理）`。

---

## 1. 模块目标

在仓库中建立生产级 NSH 混合工程骨架（建议路径 `apps/desktop-nsh/`，或根级 `nsh.json` 指向 `src/nsh/`），打通 **TypeScript 类型共享**（直连 `src/shared/contracts`）、**shadcn 主题令牌同步**、**529 份 `vue-i18n` 文案向 `rust-i18n` 的单源构建期转换**，以及基于 `nsh/base` 封装的业务视觉组件库 `dc-ui-nsh` 和 SVG 图标体系。

---

## 2. 参考现有代码

- 现有设计系统与样式：`src/dc-ui/`（20 个组件）、`src/shadcn/`（主题变量）、`src/renderer/src/assets/`（CSS 令牌）
- 现有国际化与校验：`src/renderer/src/i18n/`（24 个 locale、528 个 namespace、4,842 条文案契约）、`scripts/validate-i18n.mjs`、`scripts/generate-i18n-types.js`
- 现有图标生成：`scripts/generate-icon-collections.mjs`、`@iconify-json/lucide`、`@iconify-json/vscode-icons`
- 共享契约：`src/shared/contracts/`（routes / events / bridge / types）

---

## 3. 目标工程结构

```text
apps/desktop-nsh/
├── nsh.json                     # id: com.wefonk.deepchat, entry: App.tsx, theme: theme.json,
│                                # schemes: ["deepchat"], singleInstance: true, dependencies -> ext/deepchat-native
├── nsh.lock                     # 锁定 nshm 与扩展版本
├── tsconfig.json                # extends ./.nsh/tsconfig.json，配置 @shared/* -> ../../src/shared/*
├── theme.json                   # shadcn cssVars 格式（light/dark + DeepChat 品牌/语义令牌）
├── App.tsx                      # NSH 入口（mount + 根 Context/Theme/i18n Provider + 多窗口声明）
├── locales/                     # （构建产物，由脚本从 src/renderer/src/i18n 自动生成，不手改）
├── assets/
│   └── icons/                   # 从 Lucide / 业务自定义 SVG 导出的静态 SVG 图标集
├── ext/
│   └── deepchat-native/         # Rust 扩展骨架（M04 填充核心实现）
└── src/
    ├── ui/                      # dc-ui-nsh（基于 nsh/base 的带样式组件库）
    │   ├── Button.tsx
    │   ├── Input.tsx
    │   ├── TextArea.tsx
    │   ├── Select.tsx
    │   ├── Combobox.tsx
    │   ├── Switch.tsx
    │   ├── Checkbox.tsx
    │   ├── RadioGroup.tsx
    │   ├── Slider.tsx
    │   ├── Tabs.tsx
    │   ├── Dialog.tsx
    │   ├── ConfirmDialog.tsx
    │   ├── Sheet.tsx
    │   ├── Popover.tsx
    │   ├── Tooltip.tsx
    │   ├── DropdownMenu.tsx
    │   ├── ContextMenu.tsx
    │   ├── Toast.tsx
    │   ├── Badge.tsx
    │   ├── StatusPill.tsx
    │   ├── SectionCard.tsx
    │   ├── ToggleRow.tsx
    │   ├── EmptyState.tsx
    │   ├── Skeleton.tsx
    │   ├── InlineError.tsx
    │   ├── CommandPalette.tsx
    │   └── Icon.tsx
    ├── api/                     # 客户端适配层（M04 接入真实传输，本模块提供 Mock/Stub 支撑并行开发）
    └── stores/                  # 基于 nsh signal/computed 的基础应用状态骨架（theme / locale / window）
```

---

## 4. 关键实现细节

### 4.1 单源国际化转换脚本 `scripts/generate-nsh-locales.mjs`
- **铁律**：`src/renderer/src/i18n/` 保持唯一人工维护源，严禁在 `apps/desktop-nsh/locales/` 中手改文案！
- **转换规则**：
  1. 读取 `src/renderer/src/i18n/<locale>/*.json`（24 种语言，含 `zh-CN`、`en-US`、`ja-JP`、`ko-KR`、`ar-SA`、`he-IL`、`fa-IR` 等）。
  2. 按命名空间合并为 `apps/desktop-nsh/locales/<locale>.json`（`rust-i18n` v1 嵌套 JSON 格式）。
  3. **占位符语法转换**：将 `vue-i18n` 的 `{name}` 插值转换为 `rust-i18n` 的 `%{name}`（注意避开转义字符与 JSON 样例中的花括号，并针对复数格式 `a | b` 做显式校验或转换报告）。
  4. 增加 `--check` 模式接入 CI，确保 `src/renderer/src/i18n/` 更新后 NSH locales 同步一致。

### 4.2 `theme.json` 与外观切换
- 将 DeepChat 当前 Tailwind v4 / shadcn 浅色、深色色板（含 sidebar、border、muted、destructive、accent、圆角 `radius`、字体族）导出到 `apps/desktop-nsh/theme.json`（标准 `cssVars` 格式）。
- 运行时主题跟随系统/手动浅深色使用 NSH `setColorScheme` / `colorScheme()` 与 `token(...)`，自定义主题色扩展通过 `setTheme` 驱动。

### 4.3 `dc-ui-nsh` 组件封装原则
- 行为、键盘焦点、ARIA/VoiceOver/UIA 无障碍语义、弹出层定位全部委托给 `nsh/base`；`dc-ui-nsh` 仅负责 DeepChat 视觉风格（Tailwind 类 + `theme.json` token）、统一尺寸变体（`sm`/`md`/`lg`）与常用组合（如 `ConfirmDialog`、`SectionCard`、`ToggleRow`、`FormActions`）。
- 图标方案：通过构建脚本 `scripts/generate-nsh-icons.mjs` 从现有 `lucide` 与自定义图标按需提取 `.svg` 至 `apps/desktop-nsh/assets/icons/`，配合 `<Icon name="..." size={16} />` 使用 NSH 原生 `<Image src={...} tintColor={...} />` 渲染。

### 4.4 `src/shared` 类型与校验兼容性核验
- 验证 `apps/desktop-nsh/` 通过相对路径或 TS paths 导入 `src/shared/contracts/routes`、`events`、`types` 时，**不含任何 Node/Electron 专用导入**。
- 注意：QuickJS Release 构建禁用 `new Function`（见 NSH 加固文档）！`zod` v4 在 `createBridge.ts` 中已支持 `{ jitless: true }`（见 `src/preload/createBridge.ts#L111`）——NSH 侧务必使用 `jitless: true` 或轻量运行时断言，避免在 Release 构建中触发 `Function constructor is disabled`！

---

## 5. 实施步骤清单

- [ ] **Step 1**：初始化 `apps/desktop-nsh/`，配置 `nsh.json`（含 `id`、`schemes: ["deepchat"]`、`singleInstance: true`、`window` 默认尺寸与隐藏标题栏、`application.quitMode: "platform"`）与 `tsconfig.json`。
- [ ] **Step 2**：编写 `theme.json`，验证浅色/深色系统切换与自定义品牌令牌。
- [ ] **Step 3**：编写 `scripts/generate-nsh-locales.mjs`（含 `--check` 模式与单元测试覆盖 `{var}` → `%{var}` 边界），跑通全部 24 种语言并实测 `nsh/i18n` 的 `t()` 与 `setLocale()` 运行时切换（含 `ar-SA` RTL 验证）。
- [ ] **Step 4**：编写 `scripts/generate-nsh-icons.mjs` 与 `<Icon>` 组件。
- [ ] **Step 5**：实现 `apps/desktop-nsh/src/ui/` 全部 ~25 个基础组件，并配一个内置组件画廊测试页（`nsh test` 无头交互测试覆盖按钮、开关、选择器、弹窗、Toast、快捷键）。
- [ ] **Step 6**：验证 `src/shared/contracts` 在 NSH QuickJS **Release 加固构建**（`nsh test` / `nsh build --release`）下可正常导入与运行（无 `eval`/`Function` 报错）。

---

## 6. 验收与自检命令

- [ ] `node scripts/generate-nsh-locales.mjs --check` 通过，24 种语言零丢失键。
- [ ] `nsh check apps/desktop-nsh` 通过，零类型错误、零无效 Tailwind 类警告。
- [ ] `nsh test apps/desktop-nsh` 无头测试全部通过（覆盖 Release 加固模式下的 `dc-ui-nsh` 与 `zod` jitless 验证）。
- [ ] `nsh run apps/desktop-nsh` 在至少 macOS + Windows/Linux 展示组件画廊，浅深主题与中英阿语切换即时生效。
- [ ] 仓库检查通过：`pnpm run format:check && pnpm run i18n && pnpm run lint && pnpm run typecheck`。

---

## 7. 收尾清理清单（PR 合入前必做）

- [ ] 清理临时组件预览入口（保留 `nsh test` 耐久组件契约测试）。
- [ ] 在同一 PR 中执行 `git rm .sdd/nsh-migration/modules/M03-nsh-scaffold-i18n-theme.md`。
- [ ] 更新 [PROGRESS.md](../PROGRESS.md) 中 `M03` 状态为 `✅ Done（文档已清理）`。
- [ ] 勾选 [plan.md](../plan.md) 中 `2.1` 及 `2.3` 的组件库部分。
