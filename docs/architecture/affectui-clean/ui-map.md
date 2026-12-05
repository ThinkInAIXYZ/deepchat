# affectUI Clean → DeepChat UI 映射

本表与[设计规范](./spec.md)配套。点击“原型”可直接定位到选定方案的对应控件或场景。“源码”指后续实现应修改、核对的现有所有者。原型使用示例数据，产品行为由链接中的 Vue、Reka、编辑器和原生宿主提供。

## 如何读表

| 参考方式 | 实施含义 |
| --- | --- |
| 直接 · 组件名 | 固定版本公开 Clean 源文件的对应**视觉部分**。沿用 DeepChat API、状态与事件。 |
| 派生 · 组件名 | 从该公开组件提取边线、表面、状态色、控件间距等。表中描述的布局或交互由 DeepChat 实现。 |
| 自有 | 原型和产品按 DeepChat 的现有能力设计。使用同一套 Clean 语义令牌。 |

六个直接设计依据分别是 [Button](https://github.com/flohoeller/affectui/blob/8578488f55a905fd9707ae38783ec2dfef5e2f3b/components/button-clean.tsx)、[TextField](https://github.com/flohoeller/affectui/blob/8578488f55a905fd9707ae38783ec2dfef5e2f3b/components/text-field-clean.tsx)、[Card](https://github.com/flohoeller/affectui/blob/8578488f55a905fd9707ae38783ec2dfef5e2f3b/components/card-clean.tsx)、[SegmentedControl](https://github.com/flohoeller/affectui/blob/8578488f55a905fd9707ae38783ec2dfef5e2f3b/components/segmented-control-clean.tsx)、[ToolCallCard](https://github.com/flohoeller/affectui/blob/8578488f55a905fd9707ae38783ec2dfef5e2f3b/components/tool-call-card-clean.tsx) 和 [DecisionInbox](https://github.com/flohoeller/affectui/blob/8578488f55a905fd9707ae38783ec2dfef5e2f3b/components/decision-inbox-clean.tsx)。后两项分别用于工具调用摘要和审批选择区。许可证与适用范围见[来源声明](./mock/NOTICE.md)。

基础族中，32 项有 renderer 直接路径导入，`badge`、`sheet` 通过 Dc 封装接入，另 12 项列为“按需”。按需项仍有可操作样例，发现真实调用或迁移产生复用需求时再接入产品。引用计数以基线 `6e8b03c9c` 中包含目录导入的 renderer 源文件数为准。优先在 `dc-ui/button`（147）、`input` 和 `spinner`（各 63）、`dialog`（51）、`label`（43）、`dc-ui/badge`（36）、`select`（32）上验证共用令牌。

## 实施核对

46 个 shadcn 目录与 17 个 Dc 公共导出均有对应的原型样例。以 `6e8b03c9c` 为基线，按组件目录统计实际改动。

| 范围 | 直接修改与共享实现 |
| --- | --- |
| 34 个已接入 shadcn 族 | 23 个直接修改。`accordion`、`alert`、`button-group`、`chart`、`collapsible`、`empty`、`form`、`label`、`separator`、`skeleton`、`spinner` 沿用原语、宿主或主题令牌。 |
| 12 个按需 shadcn 族 | `combobox`、`hover-card`、`menubar`、`navigation-menu`、`toggle` 已在原语内调整样式。另 7 个沿用既有实现，如 `calendar` 复用按钮变体，`aspect-ratio` 将比例交给 Reka。这 12 个均无 renderer 或 Dc 直接导入。 |
| 17 个 Dc 封装 | `badge`、`button`、`choice-group`、`form-actions`、`section-card`、`sheet-panel`、`status-pill` 有直接改动，`DcButton` 与基础 Button 共用变体。其余 10 个通过组合、主题或宿主接入，如 `DcToggleRow` 使用 Switch，`DcInlineError` 使用主题文字色，`DcToast` 的外观由通知宿主提供。[按钮变体](../../../src/dc-ui/components/button/props.ts) · [通知宿主](../../../src/renderer/services/notifications/ManagedNotificationToast.vue) |

产品在既有 Vue、Reka 和 Tailwind 实现上按六个 Clean 参考调整外观，并采用原型的色值与阴影参数。按仓内差异、依赖与构建入口核对，未见产品复制需要新增随包署名的 affectUI 源码、CSS 或素材。原型从产品源码只取应用标识，使用锁文件中的 Vue 和 Markstream。桌面入口未导入原型，打包配置排除 `docs`。原型实际复制了 Tabler 图标路径，其 MIT 署名、全文及原型运行时依赖清单见[来源声明](./mock/NOTICE.md)。[原型入口](./mock/main.js) · [桌面打包配置](../../../electron-builder.yml)

下图从左至右展示同一组生产 Vue 组件的浅色、暗色，以及 `390 × 480` 窄窗内长对话框滚动到底部后的 Apply 按钮。

![共享控件在浅色、暗色下的外观，以及窄窗中可达的 Apply 按钮](./verification/shared-controls.webp)

## 基础组件族（46 项）

下表各行的源码链接指向 `src/shadcn/components/ui` 的真实目录。首批为跨页面原语，随场景项在其消费者内联调。即使同名，基础原语与下节 Dc 封装也各有独立入口。

| 源码 | 原型 | 时机 · 依据 | 产品视觉及应保持的行为 |
| --- | --- | --- | --- |
| [button](../../../src/shadcn/components/ui/button) | [按钮](./mock/affectui.html?component=shadcn/button#catalog) | 首批 · 直接 Button | 主操作用实心单色，次操作用浅边线。`as`、`asChild`、变体及键盘触发沿用当前原语。CLI 审批按钮是一个直接调用方。 |
| [button-group](../../../src/shadcn/components/ui/button-group) | [按钮组](./mock/affectui.html?component=shadcn/button-group#catalog) | 首批 · 派生 SegmentedControl | 相邻操作共享外框，分隔与方向由组控制。外观设置中的多个动作各自可以触发。 |
| [kbd](../../../src/shadcn/components/ui/kbd) | [快捷键](./mock/affectui.html?component=shadcn/kbd#catalog) | 首批 · 自有 | 等宽键帽和弱边线与快捷键设置、菜单对齐。长组合键不挤掉动作名。 |
| [input](../../../src/shadcn/components/ui/input) | [单行输入](./mock/affectui.html?component=shadcn/input#catalog) | 首批 · 直接 TextField | 独立字段表面、细边线和轻阴影，聚焦与错误有不同标志。保留原生类型、透传属性、输入法和清除行为。 |
| [input-group](../../../src/shadcn/components/ui/input-group) | [组合输入](./mock/affectui.html?component=shadcn/input-group#catalog) | 首批 · 派生 TextField | 前后附加区共用字段外框，通过 `focus-within` 提示整组焦点。内嵌按钮仍可聚焦和触发。 |
| [textarea](../../../src/shadcn/components/ui/textarea) | [多行输入](./mock/affectui.html?component=shadcn/textarea#catalog) | 首批 · 派生 TextField | 与单行输入同边线，长文本自然换行。保留调整高度、选择和换行提交策略。 |
| [label](../../../src/shadcn/components/ui/label) | [标签](./mock/affectui.html?component=shadcn/label#catalog) | 首批 · 派生 TextField | 标签、说明、错误分层。点击标签能触发 `for` 关联的原控件。 |
| [form](../../../src/shadcn/components/ui/form) | [基础表单](./mock/affectui.html?component=shadcn/form#catalog) | 首批 · 派生 TextField | 统一字段间距和错误文字位置，保留既有上下文、校验及描述关联。 |
| [checkbox](../../../src/shadcn/components/ui/checkbox) | [复选](./mock/affectui.html?component=shadcn/checkbox#catalog) | 首批 · 派生 Button | 清楚区分未选、选中、混合、禁用。符号和边线在双主题下可辨，Space 仍切换。 |
| [radio-group](../../../src/shadcn/components/ui/radio-group) | [单选](./mock/affectui.html?component=shadcn/radio-group#catalog) | 首批 · 派生 Button | 保留圆点、整组互斥及方向键选择，标签可点击。 |
| [switch](../../../src/shadcn/components/ui/switch) | [开关](./mock/affectui.html?component=shadcn/switch#catalog) | 首批 · 派生 Button | 通过轨道颜色和滑块位置表达值。保留受控更新、禁用和键盘切换。 |
| [select](../../../src/shadcn/components/ui/select) | [选择](./mock/affectui.html?component=shadcn/select#catalog) | 首批 · 派生 TextField | 触发器沿用输入面，选中项对勾清楚。保留受控值、方向键及打开后的定位避让。 |
| [slider](../../../src/shadcn/components/ui/slider) | [滑块](./mock/affectui.html?component=shadcn/slider#catalog) | 首批 · 自有 | 单色填轨和可聚焦把手。键盘增量、范围、禁用及数值格式由参数表单持有。 |
| [dialog](../../../src/shadcn/components/ui/dialog) | [对话框](./mock/affectui.html?component=shadcn/dialog#catalog) | 首批 · 派生 Card | 标题、正文、底部操作分区。维持 Teleport、模态焦点、关闭事件与窄窗口内滚动。 |
| [alert-dialog](../../../src/shadcn/components/ui/alert-dialog) | [警示确认](./mock/affectui.html?component=shadcn/alert-dialog#catalog) | 首批 · 派生 Card | 文案明确后果，危险动作与取消分列。受控外壳的关闭、焦点和显式确认遵循[确认契约](../alert-dialog-confirmation-contract/spec.md)。 |
| [sheet](../../../src/shadcn/components/ui/sheet) | [侧面板](./mock/affectui.html?component=shadcn/sheet#catalog) | 首批 · 派生 Card | 通过 DcSheetPanel 接入。侧边正文可滚动，标题与操作保持可达，继续响应受控打开、遮罩及 Escape。 |
| [dropdown-menu](../../../src/shadcn/components/ui/dropdown-menu) | [下拉菜单](./mock/affectui.html?component=shadcn/dropdown-menu#catalog) | 首批 · 派生 Card | 浮起菜单和整行高亮。菜单层级、方向键、快捷键展示、禁用项与选中回调保留。 |
| [context-menu](../../../src/shadcn/components/ui/context-menu) | [上下文菜单](./mock/affectui.html?component=shadcn/context-menu#catalog) | 首批 · 派生 Card | 在实际触发处展开，与下拉菜单共用行样式。文件、消息与图像的操作集分别由宿主提供。 |
| [popover](../../../src/shadcn/components/ui/popover) | [浮层](./mock/affectui.html?component=shadcn/popover#catalog) | 首批 · 派生 Card | 内容面加细边和阴影。保留锚点、受控状态、碰撞避让及内部输入。 |
| [tooltip](../../../src/shadcn/components/ui/tooltip) | [提示](./mock/affectui.html?component=shadcn/tooltip#catalog) | 首批 · 自有 | 小型文字浮层可读。保留 hover、键盘聚焦、原延时和可访问名称。 |
| [badge](../../../src/shadcn/components/ui/badge) | [基础徽标](./mock/affectui.html?component=shadcn/badge#catalog) | 首批 · 派生 ToolCallCard | 中性底、紧凑内边距，状态同时用字表达。通过 DcBadge 对照工具、能力与供应商标签。 |
| [alert](../../../src/shadcn/components/ui/alert) | [提示块](./mock/affectui.html?component=shadcn/alert#catalog) | 首批 · 自有 | 标题、详情和语义图标对齐。错误/警告可由文字识别，播报沿用原 role。 |
| [empty](../../../src/shadcn/components/ui/empty) | [基础空态](./mock/affectui.html?component=shadcn/empty#catalog) | 首批 · 自有 | 使用简短标题、次级说明与现有下一步操作。空列表与请求失败分开呈现。 |
| [skeleton](../../../src/shadcn/components/ui/skeleton) | [骨架](./mock/affectui.html?component=shadcn/skeleton#catalog) | 首批 · 自有 | 使用当前列表行、卡片的最终尺寸占位。减少动效后仍显示加载占位。 |
| [spinner](../../../src/shadcn/components/ui/spinner) | [加载](./mock/affectui.html?component=shadcn/spinner#catalog) | 首批 · 派生 Button | 加载指示与原图标等宽，操作文字保持位置。双主题可读，沿用调用方忙碌态。 |
| [progress](../../../src/shadcn/components/ui/progress) | [进度](./mock/affectui.html?component=shadcn/progress#catalog) | 首批 · 自有 | 浅轨与实心进度段。沿用调用方实际数值，检查模型下载的起点、进行中与完成。 |
| [card](../../../src/shadcn/components/ui/card) | [卡片](./mock/affectui.html?component=shadcn/card#catalog) | 首批 · 直接 Card | 轻阴影、细边框和独立表面。标题、内容、操作仍使用现有 slots，嵌套时避免重复卡框。 |
| [separator](../../../src/shadcn/components/ui/separator) | [分隔线](./mock/affectui.html?component=shadcn/separator#catalog) | 首批 · 派生 Card | 多行设置优先用弱分隔。保留横竖方向及装饰/语义属性。 |
| [tabs](../../../src/shadcn/components/ui/tabs) | [标签页](./mock/affectui.html?component=shadcn/tabs#catalog) | 首批 · 直接 SegmentedControl（分段外观） | 页内模式使用托盘和浮起选项。导航型标签依原型用底线。由 Reka 维持 tablist、焦点、方向键和面板生命周期。 |
| [accordion](../../../src/shadcn/components/ui/accordion) | [手风琴](./mock/affectui.html?component=shadcn/accordion#catalog) | 首批 · 派生 ToolCallCard | 摘要、展开箭头、详情对齐。保持单项或多项展开及标题键盘操作。 |
| [collapsible](../../../src/shadcn/components/ui/collapsible) | [折叠区](./mock/affectui.html?component=shadcn/collapsible#catalog) | 首批 · 派生 ToolCallCard | 同一表面内展开详情。保留受控值、触发器关联和内容挂载策略。 |
| [scroll-area](../../../src/shadcn/components/ui/scroll-area) | [滚动区](./mock/affectui.html?component=shadcn/scroll-area#catalog) | 随场景 · 自有 | 细滚动条，悬停与拖动可辨。长面板、配置表与聊天各自保持原视口所有权。 |
| [table](../../../src/shadcn/components/ui/table) | [表格](./mock/affectui.html?component=shadcn/table#catalog) | 随场景 · 自有 | 弱分隔、数字对齐。保留语义表头、可选文本、横向溢出容器。 |
| [chart](../../../src/shadcn/components/ui/chart) | [图表](./mock/affectui.html?component=shadcn/chart#catalog) | 随场景 · 自有 | 中性图框、图例和值清晰分层。保留图表库、数据系列和时间范围选择。 |
| [aspect-ratio](../../../src/shadcn/components/ui/aspect-ratio) | [固定比例](./mock/affectui.html?component=shadcn/aspect-ratio#catalog) | 按需 · 自有 | 预留预览尺寸。加载完成前后保持相同比例。 |
| [avatar](../../../src/shadcn/components/ui/avatar) | [头像](./mock/affectui.html?component=shadcn/avatar#catalog) | 按需 · 自有 | 显示应用已有标识或回退文字。保留原图像失败回退，不随原型导入头像资源。 |
| [breadcrumb](../../../src/shadcn/components/ui/breadcrumb) | [路径](./mock/affectui.html?component=shadcn/breadcrumb#catalog) | 按需 · 自有 | 当前项用正文色，上级可聚焦。深路径截断时仍能识别当前位置。 |
| [combobox](../../../src/shadcn/components/ui/combobox) | [可检索选择](./mock/affectui.html?component=shadcn/combobox#catalog) | 按需 · 派生 TextField | 输入式筛选、选中与无结果有独立状态。模型业务选择器继续由原宿主管理。 |
| [field](../../../src/shadcn/components/ui/field) | [字段组](./mock/affectui.html?component=shadcn/field#catalog) | 按需 · 派生 TextField | 标题、控件、帮助和错误共用垂直节奏。保留字段组语义、ID 关联。 |
| [hover-card](../../../src/shadcn/components/ui/hover-card) | [悬停卡](./mock/affectui.html?component=shadcn/hover-card#catalog) | 按需 · 派生 Card | 引用类浮动摘要使用卡面。支持键盘和指针关闭，链接继续可聚焦。 |
| [item](../../../src/shadcn/components/ui/item) | [列表项](./mock/affectui.html?component=shadcn/item#catalog) | 按需 · 派生 Card | 图标、两行内容和尾部操作对齐。长标题和独立操作可并存。 |
| [toggle](../../../src/shadcn/components/ui/toggle) | [切换按钮](./mock/affectui.html?component=shadcn/toggle#catalog) | 按需 · 派生 Button | 按下态与悬停有别，保持 pressed 值及键盘触发。 |
| [calendar](../../../src/shadcn/components/ui/calendar) | [日历](./mock/affectui.html?component=shadcn/calendar#catalog) | 按需 · 自有 | 弱化非当前月份，区分今日、选中、禁用。使用组件已有日期值与语言。 |
| [menubar](../../../src/shadcn/components/ui/menubar) | [菜单栏](./mock/affectui.html?component=shadcn/menubar#catalog) | 按需 · 派生 Card | 复用菜单面和菜单行。原生系统菜单由平台管理。 |
| [navigation-menu](../../../src/shadcn/components/ui/navigation-menu) | [导航菜单](./mock/affectui.html?component=shadcn/navigation-menu#catalog) | 按需 · 自有 | 当前链接和展开提示并存，保留游标及链接语义。 |
| [sidebar](../../../src/shadcn/components/ui/sidebar) | [侧栏](./mock/affectui.html?component=shadcn/sidebar#catalog) | 按需 · 自有 | 目录示例用于核对表面、当前行和收起态。产品会话栏仍映射到 WindowSideBar。 |

## Dc 共享封装（17 项）

公共出入口为 [`src/dc-ui/components/index.ts`](../../../src/dc-ui/components/index.ts)。复用同一套令牌，优先在封装内部接入，再核对直接使用基础原语的消费者。

| 源码 | 原型 | 依据 | 落点与封装契约 |
| --- | --- | --- | --- |
| [button](../../../src/dc-ui/components/button) | [操作与复制](./mock/affectui.html?component=dc-ui/button#catalog) | 直接 Button | `DcButton` 有独立的 `Primitive` 和 [variants](../../../src/dc-ui/components/button/props.ts)，需与基础 Button 同步主次和焦点。保留 `asChild`、按钮类型、图标名、loading、tooltip。`DcCopyButton` 保留复制结果。 |
| [badge](../../../src/dc-ui/components/badge) | [能力徽标](./mock/affectui.html?component=dc-ui/badge#catalog) | 派生 ToolCallCard | 在真实 Badge 原语上适配能力、供应商等变体。文本、图标与语义类别保留。 |
| [status-pill](../../../src/dc-ui/components/status-pill) | [状态标记](./mock/affectui.html?component=dc-ui/status-pill#catalog) | 派生 ToolCallCard | 区分中性、成功、运行、警告和错误。继续使用原别名归一化、文字、可选圆点及 reduced-motion。 |
| [form](../../../src/dc-ui/components/form) | [校验与提交](./mock/affectui.html?component=dc-ui/form#catalog) | 派生 TextField、Button | `DcForm`、`DcFormField`、`DcSubmitButton` 同步标签和反馈位置。保留 form context、无效字段提示及异步提交状态。 |
| [form-actions](../../../src/dc-ui/components/form-actions) | [表单操作区](./mock/affectui.html?component=dc-ui/form-actions#catalog) | 派生 Button | 取消、保存、危险提交使用已有 `DcButton` / `DcSubmitButton`，保留按钮类型、禁用和事件。 |
| [choice-group](../../../src/dc-ui/components/choice-group) | [选项组](./mock/affectui.html?component=dc-ui/choice-group#catalog) | 派生 DecisionInbox | 问答选项以整行标签、原生选择符和说明组织，保留 `DcCheckboxGroup` 的多选值、`DcRadioGroup` 的单选值。 |
| [toggle-row](../../../src/dc-ui/components/toggle-row) | [开关行](./mock/affectui.html?component=dc-ui/toggle-row#catalog) | 自有 | 标签与开关两列，窄屏说明换行。用现有 `Label` 和 `Switch`，检查点击文本或键盘都只切换一次。 |
| [confirm-dialog](../../../src/dc-ui/components/confirm-dialog) | [操作确认](./mock/affectui.html?component=dc-ui/confirm-dialog#catalog) | 派生 Card、Button | `DcConfirmDialog` 使用 Alert Dialog 原语。保留显式 confirm/cancel、受控 open、防重复触发及失败恢复。 |
| [sheet-panel](../../../src/dc-ui/components/sheet-panel) | [表单侧栏](./mock/affectui.html?component=dc-ui/sheet-panel#catalog) | 派生 Card | Sheet + ScrollArea 组合维持面板头、独立滚动区、尾部 actions。提示词长文本在窄屏仍可保存。 |
| [section-card](../../../src/dc-ui/components/section-card) | [设置分组](./mock/affectui.html?component=dc-ui/section-card#catalog) | 直接 Card（表面） | `DcSectionCard` 自行绘制 `<section>`。与设置壳的 `SettingsSectionCard` 对齐卡面，保留 header、actions 和默认 slot。 |
| [dropdown-action-item](../../../src/dc-ui/components/dropdown-action-item) | [菜单操作](./mock/affectui.html?component=dc-ui/dropdown-action-item#catalog) | 派生 Button | 统一菜单行和次级图标色，保留选择、危险、禁用和快捷键语义。 |
| [popover](../../../src/dc-ui/components/popover) | [配置浮层](./mock/affectui.html?component=dc-ui/popover#catalog) | 派生 Card | 工具菜单、小地图和 Tape 使用同样浮层边线。保持 trigger、anchor、受控打开及事件透传。 |
| [tooltip](../../../src/dc-ui/components/tooltip) | [快捷键提示](./mock/affectui.html?component=dc-ui/tooltip#catalog) | 自有 | 保留触发器、显示时机和文字。MCP 工具栏的图标按钮由其自身提供可访问名称。 |
| [empty](../../../src/dc-ui/components/empty) | [操作空态](./mock/affectui.html?component=dc-ui/empty#catalog) | 自有 | 原图标、标题、说明和可选动作，同表单或列表共享留白。 |
| [skeleton](../../../src/dc-ui/components/skeleton) | [列表占位](./mock/affectui.html?component=dc-ui/skeleton#catalog) | 自有 | 组合占位跟随共享 Skeleton 令牌。与目标行同高，保持调用者既有数量和形状。 |
| [inline-error](../../../src/dc-ui/components/inline-error) | [行内错误](./mock/affectui.html?component=dc-ui/inline-error#catalog) | 派生 TextField | 错误色与文字并用。保留错误来源、详细说明及可选重试，表单值继续保留。 |
| [toast](../../../src/dc-ui/components/toast) | [通知](./mock/affectui.html?component=dc-ui/toast#catalog) | 自有 | `DcToast` 是通知 API。可见外观改在 [ManagedNotificationToast](../../../src/renderer/services/notifications/ManagedNotificationToast.vue)。去重、跨窗口归属、动作和播报遵循[通知契约](../notification-feedback-system/spec.md)。 |

## 主窗口、聊天与工作区

有独立地址的场景可直达，其余交互从该行标明的页面操作。工作区原型将多个宿主并排展示，产品仍从真实的侧栏、消息、工具请求或独立窗口进入。

| 原型入口与操作 | 产品宿主 | Clean 外观及产品验收 |
| --- | --- | --- |
| [聊天](./mock/affectui.html#chat)，收放侧栏、切换会话 | [ChatMainApp](../../../src/renderer/src/apps/chat-main/ChatMainApp.vue)、[AppBar](../../../src/renderer/src/components/AppBar.vue)、[WindowSideBar](../../../src/renderer/src/components/WindowSideBar.vue)、[会话项](../../../src/renderer/src/components/WindowSideBarSessionItem.vue) | 侧栏单独铺面，当前行整行高亮，二级操作在 hover/focus 可达。保持原生拖动区域、窗口按钮、分组、快捷键与历史导航。 |
| [新会话](./mock/affectui.html#new)、[会话](./mock/affectui.html#chat) | [NewThreadPage](../../../src/renderer/src/pages/NewThreadPage.vue)、[ChatPage](../../../src/renderer/src/features/chat-page/ChatPage.vue)、[输入框](../../../src/renderer/src/components/chat/ChatInputBox.vue)、[工具栏](../../../src/renderer/src/components/chat/ChatInputToolbar.vue)、[状态栏](../../../src/renderer/src/components/chat/ChatStatusBar.vue) | 输入框用 TextField 派生表面包住编辑区和附件，Button 主按钮在同一位置发送/停止。产品核对草稿、IME、Enter/Shift+Enter、语音及生成中的再输入。 |
| [会话](./mock/affectui.html#chat)，添加附件、选择模型、输入建议 | [附件托盘](../../../src/renderer/src/components/chat/AttachmentShelf.vue)、[附件准备](../../../src/renderer/src/components/chat/AttachmentPreparationDialog.vue)、[ModelSelect](../../../src/renderer/src/components/ModelSelect.vue)、[ModelChooser](../../../src/renderer/src/components/ModelChooser.vue)、[ChatConfig](../../../src/renderer/src/components/ChatConfig.vue)、[建议列表](../../../src/renderer/src/components/chat/mentions/SuggestionList.vue) | 附件、搜索字段、选项行和能力标记保持可辨。保留文件选择/粘贴/拖放、准备失败、模型分组与选择、@/slash 键盘导航。 |
| [会话](./mock/affectui.html#chat)，生成时再发送。切换搜索范围 | [队列](../../../src/renderer/src/components/chat/PendingInputLane.vue)、[小地图](../../../src/renderer/src/components/chat/ChatMinimap.vue)、[Spotlight](../../../src/renderer/src/components/spotlight/SpotlightOverlay.vue)、[会话检索](../../../src/renderer/src/components/chat/ChatSearchBar.vue)、[MCP/Skills](../../../src/renderer/src/components/chat-input/McpIndicator.vue) | 自有队列行、搜索和工具浮层复用输入与卡面。产品核对排队、重排、恢复、失败重试、检索跳转与取消。小地图使用消息索引。会话搜索和全局检索分别返回原焦点。 |
| [评审会话](./mock/affectui.html#chat)、[带表格的会话](./mock/affectui.html#chat/tokens) | [消息列表](../../../src/renderer/src/components/chat/MessageList.vue)、[用户](../../../src/renderer/src/components/message/MessageItemUser.vue) / [助手消息](../../../src/renderer/src/components/message/MessageItemAssistant.vue)、[工具栏](../../../src/renderer/src/components/message/MessageToolbar.vue)、[引用](../../../src/renderer/src/components/message/ReferencePreview.vue)、[搜索结果](../../../src/renderer/src/components/message/MessageBlockSearch.vue)、[MarkdownRenderer](../../../src/renderer/src/components/markdown/MarkdownRenderer.vue) | 自有消息版式，用户消息有表面，助手正文优先阅读。真实 Markstream 显示代码/表格/引用，长内容局部滚动。流式完成、复制选区、翻历史和追尾后锚点正确。 |
| [会话](./mock/affectui.html#chat)，展开工具摘要 | [工具调用](../../../src/renderer/src/components/message/MessageBlockToolCall.vue)、[活动组](../../../src/renderer/src/components/message/MessageBlockActivityGroup.vue)、[思考区](../../../src/renderer/src/components/message/MessageBlockThink.vue) | 直接参考 ToolCallCard 的摘要、状态和明细。只呈现实有的名称、输入、结果、错误及耗时。展开详情期间能持续接收流式更新。 |
| [文件树](./mock/affectui.html#workspace/files)、[Markdown 文件](./mock/affectui.html#workspace/files/review.md)、[Diff](./mock/affectui.html#workspace/diff) | [侧板](../../../src/renderer/src/components/sidepanel/ChatSidePanel.vue)、[工作区](../../../src/renderer/src/components/sidepanel/WorkspacePanel.vue)、[树节点](../../../src/renderer/src/components/workspace/WorkspaceFileNode.vue)、[代码](../../../src/renderer/src/components/sidepanel/viewer/WorkspaceCodePane.vue)、[预览](../../../src/renderer/src/components/sidepanel/viewer/WorkspacePreviewPane.vue)、[Diff](../../../src/renderer/src/components/sidepanel/viewer/WorkspaceDiffView.vue) | 自有树行、查看器工具栏与分隔。桌面与窄窗口均可选择文件、切源码/预览、识别增删。保留原文件路径、编辑器布局和预览隔离。 |
| [终端](./mock/affectui.html#workspace/terminal)、[浏览器](./mock/affectui.html#workspace/browser)、[MCP 应用](./mock/affectui.html#workspace/mcp) | [TerminalPanel](../../../src/renderer/src/components/sidepanel/TerminalPanel.vue)、[BrowserPanel](../../../src/renderer/src/components/sidepanel/BrowserPanel.vue)、[McpAppView](../../../src/renderer/src/components/mcp/McpAppView.vue)、[HostViewFrame](../../../src/renderer/src/components/mcp/HostViewFrame.vue) | 改宿主标题、工具栏、空态与边框。核对终端输入/选择/尺寸、网页 bounds/焦点以及 iframe 挂载与原权限。原型内命令、网页与 MCP 内容为本地样例。 |
| [委派](./mock/affectui.html#workspace/agents)、[Tape](./mock/affectui.html#workspace/tape)、[Trace](./mock/affectui.html#workspace/trace) | [委派面板](../../../src/renderer/src/components/sidepanel/LiveDelegationPanel.vue)、[委派调用卡](../../../src/renderer/src/components/message/LiveDelegationToolCallCard.vue)、[Tape Inspector](../../../src/renderer/src/components/tape-inspector/TapeInspectorPanel.vue)、[TraceDialog](../../../src/renderer/src/components/trace/TraceDialog.vue) | 从 ToolCallCard 派生状态行，使用等宽时间与可展开明细。订阅状态、选中事件、重开明细与已有取消动作由原宿主驱动。 |
| [审批](./mock/affectui.html#workspace/approval) | [工具交互](../../../src/renderer/src/components/chat/ChatToolInteractionOverlay.vue)、[批量问答](../../../src/renderer/src/components/chat/DimQuestionBatch.vue)、[CLI 审批](../../../src/renderer/src/components/cli/CliApprovalDialog.vue)、[MCP](../../../src/renderer/src/components/mcp/McpElicitationDialog.vue) / [ACP 表单](../../../src/renderer/src/components/acp/AcpElicitationForm.vue) | 直接参考 DecisionInbox 的请求摘要、决策选项和操作层级。产品按请求显示真实选项、范围和后果。核对校验、确认/拒绝、取消、重复提交与焦点返回。 |
| [插件](./mock/affectui.html#plugins/all)、[Skills](./mock/affectui.html#plugins/skills)、[MCP](./mock/affectui.html#plugins/mcp) | [插件中心](../../../src/renderer/src/pages/plugins/PluginsHubPage.vue)、[插件目录](../../../src/renderer/src/pages/plugins/PluginsCatalogPage.vue)、[Skills 页](../../../src/renderer/src/pages/plugins/SkillsPluginsPage.vue)、[MCP 页](../../../src/renderer/src/pages/plugins/McpPluginsPage.vue)、[官方插件详情](../../../src/renderer/src/pages/plugins/OfficialPluginDetailPage.vue) | Card 表面与分段导航。检查搜索无结果、安装中、启停、失败及详情回退。全局/Agent 生效范围由现有路由、store 及真实标签提供。 |
| [欢迎页](./mock/affectui.html#welcome) | [WelcomePage](../../../src/renderer/src/pages/WelcomePage.vue) | 用应用已有标识、卡面和主按钮串起现有引导。检查登录或配置后的导航与焦点，以真实引导提供的动作为准。 |

## 设置窗口（21 个评审入口）

所有页面沿用[设置路由表](../../../src/renderer/settings/settingsRouteComponents.ts)、[窗口壳](../../../src/renderer/settings/App.vue)、[页面布局](../../../src/renderer/settings/components/control-center/SettingsPageShell.vue)及[分组卡](../../../src/renderer/settings/components/control-center/SettingsSectionCard.vue)。原型左栏是评审索引。产品沿用既有导航分组、路由名、离开确认与状态。表中每个验收动作均应在产品宿主和实际数据上重走。

| 原型页 | 产品路由名 · 所有者 | 迁移与核对 |
| --- | --- | --- |
| [用量概览](./mock/affectui.html#settings/overview) | `settings-overview` / `settings-dashboard` · [SettingsOverview](../../../src/renderer/settings/components/SettingsOverview.vue)、[DashboardSettings](../../../src/renderer/settings/components/DashboardSettings.vue) | 概览卡、表格、图表共享表面，切换统计范围后刻度、单位和数值可读。两个路由加载同一概览。 |
| [外观](./mock/affectui.html#settings/appearance) | `settings-display` · [DisplaySettings](../../../src/renderer/settings/components/DisplaySettings.vue) | 主题预览、字号与开关行用作首个设置样板。核对亮/暗/系统同步和其他窗口的实时变化。 |
| [通用](./mock/affectui.html#settings/general) | `settings-common` · [CommonSettings](../../../src/renderer/settings/components/CommonSettings.vue) | 标签与开关同一行，说明可换行。修改、持久化、重新打开后取值一致。 |
| [目录环境](./mock/affectui.html#settings/environments) | `settings-environments` · [EnvironmentsSettings](../../../src/renderer/settings/components/EnvironmentsSettings.vue) | 环境行对齐路径、状态和菜单。核对长目录、归档/恢复及当前项。 |
| [模型供应商](./mock/affectui.html#settings/providers) | `settings-provider` · [ModelProviderSettings](../../../src/renderer/settings/components/ModelProviderSettings.vue)、[配置壳](../../../src/renderer/settings/components/ProviderSettingsShell.vue)、[模型列表](../../../src/renderer/settings/components/ProviderModelList.vue) | 搜索、配置字段、连接和模型行分区。覆盖待配置、校验中、失败/重试、启停和切换供应商。认证继续由各适配页处理。 |
| [DeepChat Agent](./mock/affectui.html#settings/agents) | `settings-deepchat-agents` · [DeepChatAgentsSettings](../../../src/renderer/settings/components/DeepChatAgentsSettings.vue) | 列表、编辑字段和能力开关一致。检查创建、编辑与离开确认。 |
| [ACP Agent](./mock/affectui.html#settings/acp) | `settings-acp` · [AcpSettings](../../../src/renderer/settings/components/AcpSettings.vue)、[配置对话框](../../../src/renderer/settings/components/AcpProfileManagerDialog.vue) | 配置与连接状态清楚，验证失败时保留输入。保留启用/禁用、调试入口及键盘关闭。 |
| [MCP 服务](./mock/affectui.html#settings/mcp) | `settings-mcp` · [McpSettings](../../../src/renderer/settings/components/McpSettings.vue) | 统一服务卡、菜单和状态标记。核对启停、编辑、加载与连接错误。 |
| [文字识别](./mock/affectui.html#settings/ocr) | `settings-ocr` · [OcrSettings](../../../src/renderer/settings/components/OcrSettings.vue) | 识别配置、测试结果与行内错误，检查运行中及不可用状态。 |
| [工具链](./mock/affectui.html#settings/toolchains) | `settings-toolchains` · [ToolchainsSettings](../../../src/renderer/settings/components/ToolchainsSettings.vue) | 运行时来源、版本和状态同一组展示。检查检测中、可用、缺失。 |
| [插件设置](./mock/affectui.html#settings/plugins) | `settings-plugins` · [PluginsSettings](../../../src/renderer/settings/components/PluginsSettings.vue) | 设置行和已启用状态可区分，核对现有配置入口和返回导航。 |
| [知识库](./mock/affectui.html#settings/knowledge) | `settings-knowledge-base` · [KnowledgeBaseSettings](../../../src/renderer/settings/components/KnowledgeBaseSettings.vue)、[内置知识库](../../../src/renderer/settings/components/BuiltinKnowledgeSettings.vue) | 各后端的表单、文档行和索引状态用共用样式。检查长文件名、空列表、任务失败和当前来源。 |
| [记忆](./mock/affectui.html#settings/memory) | `settings-memory` · [MemorySettings](../../../src/renderer/settings/components/MemorySettings.vue) | 复用分段导航、列表和内联反馈。原有多面板、选中、空态和变更审阅继续工作。 |
| [提示词](./mock/affectui.html#settings/prompts) | `settings-prompt` · [PromptSetting](../../../src/renderer/settings/components/PromptSetting.vue)、[PromptEditorSheet](../../../src/renderer/settings/components/prompt/PromptEditorSheet.vue) | 长文本在侧栏内滚动，底部可保存。核对离开确认与取消返回。 |
| [定时任务](./mock/affectui.html#settings/cron) | `settings-scheduled-tasks` · [CronJobsSettings](../../../src/renderer/settings/components/CronJobsSettings.vue)、[会话选择器](../../../src/renderer/settings/components/cronJobs/CronJobSessionPicker.vue) | 时间、状态、操作列对齐。核对会话搜索、无结果、启停和编辑提交。 |
| [远程连接](./mock/affectui.html#settings/remote) | `settings-remote` · [RemoteSettings](../../../src/renderer/settings/components/RemoteSettings.vue) | 配对状态和后续动作并列，核对配对、失效与断开后的恢复入口。 |
| [通知与 Hooks](./mock/affectui.html#settings/notifications) | `settings-notifications-hooks` · [NotificationsHooksSettings](../../../src/renderer/settings/components/NotificationsHooksSettings.vue) | 开关、事件选择和编辑反馈一致，核对已有通知分发与重复保存。 |
| [数据与隐私](./mock/affectui.html#settings/data) | `settings-database` · [DataSettings](../../../src/renderer/settings/components/DataSettings.vue) | 备份和危险动作分区。核对原有确认、取消、处理中和失败路径。 |
| [快捷键](./mock/affectui.html#settings/shortcuts) | `settings-shortcut` · [ShortcutSettings](../../../src/renderer/settings/components/ShortcutSettings.vue) | 键帽与录入态明显，长组合键可读。检查冲突和退出录入。 |
| [调试](./mock/affectui.html#settings/debug) | `settings-debug` · [DebugSettings](../../../src/renderer/settings/components/DebugSettings.vue) | 诊断开关、工具入口与反馈区分层。入口打开、关闭后能返回。 |
| [关于](./mock/affectui.html#settings/about) | `settings-about` · [AboutUsSettings](../../../src/renderer/settings/components/AboutUsSettings.vue) | 版本、渠道、检查更新与结果各有位置，检查离线或检查失败反馈。 |

## 附属窗口与宿主（7 个评审入口）

| 原型入口 | 产品宿主 | 显示与交互验收 |
| --- | --- | --- |
| [悬浮球](./mock/affectui.html#windows/floating) | [FloatingButton](../../../src/renderer/floating/FloatingButton.vue) | 单色触发器与弹出列表在透明背景可见。检查展开、收起、拖动和返回会话。 |
| [启动窗口](./mock/affectui.html#windows/splash) | [loading.vue](../../../src/renderer/splash/loading.vue) | 应用标识、启动状态和解锁输入共用主题。验证启动、等待与真实解锁流程，保持原生输入的焦点。 |
| [浏览器活动层](./mock/affectui.html#windows/browser) | [BrowserActivityOverlay](../../../src/renderer/browser-overlay/BrowserActivityOverlay.vue) | 活动指示使用现有可用状态。核对透明区域、指针穿透、窗口尺寸及亮暗背景。 |
| [浏览器画中画](./mock/affectui.html#windows/pip) | [AgentBrowserPiP](../../../src/renderer/src/components/browser/AgentBrowserPiP.vue) | 紧凑控制条和状态文字保持可读，原生视图 bounds、恢复操作及焦点正确。 |
| [桌面画中画](./mock/affectui.html#windows/cua-pip) | [AgentComputerUsePiP](../../../src/renderer/src/components/computerUse/AgentComputerUsePiP.vue) | 状态文字与桌面预览分层，原有工具状态、覆盖位置和控制仍由 Computer Use 宿主决定。 |
| [Computer Use 插件设置](./mock/affectui.html#windows/cua) | [CUA 设置](../../../plugins/cua/settings/index.html)、[插件窗口](../../../src/main/desktop/pluginSettingsWindow.ts) | 独立 HTML/CSS 对齐控件与权限状态，保留真实系统授权、失败及重新检查路径。 |
| [飞书插件设置](./mock/affectui.html#windows/feishu) | [飞书设置](../../../plugins/feishu/settings/index.html)、[插件窗口](../../../src/main/desktop/pluginSettingsWindow.ts) | 域、凭据字段、工具预设与保存沿用插件现有实现，检查中英文、长值及校验反馈。 |

## 手写输入和原生控件收口

基线中原生 `button` 出现在 70 个 renderer Vue 文件，`input` 在 13 个、`select` 在 5 个、`textarea` 在 4 个。优先从以上业务宿主改外观。普通交互能完整保留原语义时可复用已有封装。文件选择、富文本编辑器、系统解锁、独立插件设置和菜单 `asChild` 透传沿用对应宿主。核对文件选择取消、输入法组合、默认按钮类型、标签与焦点，以及禁用和忙碌态后，再关闭该页面的迁移项。
