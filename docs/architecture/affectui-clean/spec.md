# DeepChat 界面迁移 RFC · affectUI Clean

**决策已确认。** DeepChat 以 affectUI 开源 Clean 组件的视觉语言设计下一版桌面界面。产品视觉验收以当前[交互原型](./mock/affectui.html)为准，产品行为以现有 Vue/Electron 实现为准。[实施计划](./plan.md)记录真实 Vue/Electron 界面的接入与验收。仓库盘点基线为 `6e8b03c9c`，截图和性能对照使用产品代码相同的设计提交 `3ba02a41a`。

| 实施时要回答的问题 | 依据 |
| --- | --- |
| 这个控件看起来怎样，在哪里可以操作？ | [控件目录](./mock/affectui.html#catalog)；同名的 shadcn 原语和 Dc 封装分别展示。 |
| 改哪个 Vue 模块，参考哪个公开组件，验收哪种状态？ | [UI 映射表](./ui-map.md)，逐项列出 46 个基础组件族、17 个 Dc 模块及业务界面。 |
| 先做哪一批，如何验证、交付和回退？ | [实施计划](./plan.md)，该文件是唯一进度清单。 |
| 哪些源码可以借用，分发时需保留什么？ | [来源与许可](./mock/NOTICE.md)。 |

## 公开设计依据

affectUI 固定在 `flohoeller/affectui@8578488f55a905fd9707ae38783ec2dfef5e2f3b`。下表是本方案实际参考的六份公开 Clean 源文件。它们提供外观和状态参考；产品使用本仓库的 Vue 3、Reka UI、Tailwind 与既有图标来实现。直接改写或分发上游实质性代码及 CSS 时，随产品分发相应 MIT 署名和许可文本。订阅 Pro 的实现、宣传截图、专属布局和素材不在本方案的设计来源内。[上游许可证](https://github.com/flohoeller/affectui/blob/8578488f55a905fd9707ae38783ec2dfef5e2f3b/LICENSE)

| 公开源码 | 提取的设计决定 | 使用位置 |
| --- | --- | --- |
| [Button](https://github.com/flohoeller/affectui/blob/8578488f55a905fd9707ae38783ec2dfef5e2f3b/components/button-clean.tsx) | 深色主操作、低阴影次操作、独立的聚焦和按下状态 | 发送、保存、对话框动作、工具栏 |
| [Text Field](https://github.com/flohoeller/affectui/blob/8578488f55a905fd9707ae38783ec2dfef5e2f3b/components/text-field-clean.tsx) | 实色输入面、细边、统一前后缀、聚焦加深边界 | 搜索、供应商配置、编辑侧栏 |
| [Card](https://github.com/flohoeller/affectui/blob/8578488f55a905fd9707ae38783ec2dfef5e2f3b/components/card-clean.tsx) | 10px 圆角、细描边和短阴影，标题、正文、操作区可组合 | 设置分组、文件卡片、插件详情、浮层表面 |
| [Segmented Control](https://github.com/flohoeller/affectui/blob/8578488f55a905fd9707ae38783ec2dfef5e2f3b/components/segmented-control-clean.tsx) | 浅底托盘上突出当前选项，长标签可达 | 同组互斥选择、供应商切换；导航标签仍按所在容器组织 |
| [Tool Call Card](https://github.com/flohoeller/affectui/blob/8578488f55a905fd9707ae38783ec2dfef5e2f3b/components/tool-call-card-clean.tsx) | 摘要行展示工具、状态和耗时，详情按需展开 | 消息内工具调用、侧栏工具详情、错误回显 |
| [Decision Inbox](https://github.com/flohoeller/affectui/blob/8578488f55a905fd9707ae38783ec2dfef5e2f3b/components/decision-inbox-clean.tsx) | 把请求、依据和可执行动作放在同一决策表面 | DeepChat 已有权限审批、结构化提问和取消 |

映射表中由这些基础样式推导的控件沿用 DeepChat 的键盘、表单和路由语义。文件树、Trace/Tape、委派、终端、PiP 和插件窗口按 DeepChat 自身的信息结构设计。原型使用的 Tabler 图标已附独立许可，产品可继续使用现有图标资源。

## 从原型令牌映射到产品样式

下列颜色来自选中的原型。实现时在产品已有语义变量上设置值，同时核对 `@theme` 映射、暗色覆盖和历史别名的实际消费路径。两个项目的 `accent` 含义不同：原型的 `--accent` 供**文字与图标**使用，产品 `--accent` 供**背景**使用。一一按名字替换会让选中项的文字失去对比。[原型令牌](./mock/themes.css) · [产品主题与 Tailwind 映射](../../../src/renderer/src/assets/style.css)

| 用途 | 原型浅色 / 深色 | 产品落点 |
| --- | --- | --- |
| 窗口与侧栏底色 | `#f7f7f8` / `#151516` | `--container`、`--sidebar` 和 `--bg-window-background`；窗口的原生透明区域继续由宿主管理 |
| 正文面、卡片、输入和浮层 | `#ffffff` / `#1e1e20` | `--background`、`--card`、`--popover`；编辑器、菜单和工作面读取各自语义变量 |
| 次级背景、悬停、选中托盘 | `#f4f4f5` / `#252527`；`#eaeaec` / `#333337`；`#ebebed` / `#343438` | `--secondary`、`--muted`、菜单及侧栏的 `accent` 背景。会话导航选中项按原型呈独立卡面 |
| 正文、辅助文字、选中前景 | `#18181a` / `#fafafa`；`#65656c` / `#aaaab1`；`#26262a` / `#e9e9ec` | `--foreground`、`--muted-foreground`、`--accent-foreground`；卡面、菜单和侧栏配对前景同步 |
| 主动作底色与文字 | `#252526` 配 `#fcfcfc` / `#f6f6f7` 配 `#18181a` | `--primary`、`--primary-foreground` 及仍被调用的动作别名。仅给当前任务的主要动作高对比度填色 |
| 卡片轮廓与键盘焦点 | 分隔线 `#dedee1` / `#3d3d40`，焦点 `#737580` / `#b5b5bd` | `--border`、`--sidebar-border`、`--ring`、`--sidebar-ring`。焦点线宽 2px，外偏移 2px。 |
| 可编辑字段的边界 | 浅 `#898991` / 深 `#74747d` | `--input`。实测空字段与卡面同色时，原型分隔线只有 1.34:1 / 1.54:1。字段单独使用较深或较亮的细边，在卡面上达到 3.47:1 / 3.60:1。 |
| 成功、待处理、错误 | `#287653` / `#85caa6`；`#93601c` / `#e3b36b`；`#b13c42` / `#fa9295` | 作为状态前景；通知仍使用配对的 `--dc-notification-*`。危险实心按钮单独检查其背景与文字对比，图表与代码保留分类色 |

**尺寸与表面。** 默认控件圆角 6px，内容卡片 10px。常用工具行以 28–32px 为参考，设置输入约 32px，会话导航行约 34px。现有按钮 `xs/sm/default/lg/icon` 的层次和可点击区域继续有效。卡片、按钮、字段各取原型对应的短阴影；贴边分隔用细线，避免在每一行都叠卡片。正文使用产品字体与用户字号，原型基准为正文 14px、控件文字 13px；快捷键、路径、耗时和代码沿用等宽字体。引用链接要有文字之外可识别的交互提示。[原型外壳](./mock/shell.css) · [按钮接口与尺寸](../../../src/dc-ui/components/button/props.ts)

**通用状态。** 默认、悬停、按下、键盘聚焦和失效应能分别辨认。选中同时提供文字、勾选或 ARIA 状态；异步操作原位显示进度，保持按钮宽度并防止重复提交；失败把原因和恢复动作放回触发它的字段或请求。颜色只作补充。沿用现有过渡时长和降低动态效果设置，流式消息及列表更新无需入场动画。[原型表单与反馈](./mock/affectui.html#catalog) · [产品动效](../../../src/dc-ui/styles/motion.css)

## 页面组合与实现归属

主窗口由导航、消息区和上下文栏组成。已选外观让导航与窗口底面相连，主工作面有细边框，长消息区域及固定输入框保持同一阅读轴。设置使用导航、分组标题、字段行和操作区；工具权限请求把请求者、请求内容、影响和允许/拒绝动作放在一个可读面板内。浏览器原型的评审顶栏、控件目录、模拟终端命令和示例数据仅服务于设计验收。真实导航、Electron 拖动区、窗口按钮和持久化设置仍取自产品。

| 层 | 负责的变化 | 行为与数据归属 |
| --- | --- | --- |
| 应用主题 | 将 Clean 的前景/背景、圆角、焦点与表面落实到主题根，适配 `light/dark/system` | 字号、语言方向、主题首帧和窗口间同步仍由 [documentAppearance](../../../src/renderer/src/foundation/appearance/documentAppearance.ts) 及各窗口现有 store 管理 |
| 基础原语 | 改 [shadcn-vue](../../../src/shadcn/components/ui) 的变体和状态类，使直接导入和封装使用者同时受益 | 保留 Reka 的 `v-model`、事件、slots、`asChild`、portal、锚点避让、焦点约束和 Escape 协议 |
| 共享封装 | 在 [dc-ui](../../../src/dc-ui/components) 统一应用按钮、表单、确认、状态与通知外观 | 复用当前 props、异步提交与通知所有权；设置页面只传业务状态，不另造主题分支 |
| 页面和宿主 | 对照[业务页面映射](./ui-map.md)组合控件，逐屏替换局部手写样式 | 既有 composable/store → renderer API → typed preload/IPC → presenter 的链路保持既有授权、校验、执行与订阅行为 |

宽窗口以三栏为视觉样板；空间不足时先收起上下文，再将导航切为可收放层。参考原型 940px 和 760px 两个折叠点，产品以原生视图 bounds、分栏可用宽度和窗口最小尺寸验收。保持阅读区最小宽度、消息与输入栏对齐。翻译变长时普通表单行允许折行，路径允许截断并能查看全名，长代码及表格在自己的内容区域滚动。浮层持续使用现有层级与 portal，使焦点环、选项、确认和通知在暗色及窄窗口中可见。

### Markdown 阅读样式

聊天和工作区的 Markdown 预览共用同一套阅读样式。验收时可直接比较[消息中的表格](./mock/affectui.html#chat/tokens)和[工作区里的同类内容](./mock/affectui.html#workspace/files/review.md)。生产入口使用用户字号缩放；下表尺寸为原型在默认字号下的对照值。[原型 Markdown 样式](./mock/markdown.css)

| 内容 | Clean 的目标 | 产品验收 |
| --- | --- | --- |
| 正文、标题、列表 | 正文 14px、行高 1.72，二级标题 20px、三级标题 16px；用 `--ms-*` 管理层次和块间距 | 调整用户字号后同比缩放，长列表和流式生成的尾部保持可读 |
| 行内代码、代码块 | 等宽字、浅底、细线；块标题栏与代码区靠表面层级区分 | 复制、语言标签、已有语法高亮与长行滚动可用 |
| 表格 | 正文色和卡面，表头用次级背景与辅助字色，单元格内边距约 `0.48em 0.75em` | 暗色表头、表体有层次，宽表局部滚动，消息区和输入栏保持对齐 |
| 引用、链接 | 引用使用细线和辅助文字；链接在正文中能辨认，键盘聚焦时显示清晰轮廓 | 打开引用、复制、鼠标选区和键盘导航沿用产品行为 |

## 必须保留的产品契约

- **Markdown 与流式消息。** 保留锁定的 `markstream-vue`、生产 `MarkdownRenderer` 和原有消息视口。正文、列表、表格、引用、行内代码、代码块标题栏的色彩与间距在渲染器宿主范围覆盖；保留用户字体缩放、代码高亮、现有节点拆分、虚拟化、Worker、链接处理及可访问性模式。Mock 的静态 `pre` 和流式计时器属于示例实现。连续输出时手动上滚能停留在阅读位置，回到底部后恢复追尾。[渲染入口](../../../src/renderer/src/components/markdown/MarkdownRenderer.vue) · [渲染契约](../chat-markstream-rendering-pipeline/spec.md) · [滚动契约](../chat-scroll-ownership/spec.md)
- **编辑器与会话。** Tiptap 保持当前输入法组合、Enter/Shift+Enter、粘贴/拖放、附件转换、@ 与斜杠建议、跨会话草稿。队列重排、重试、停止和恢复交由现有状态机。模型、附件与发送/停止采用 Clean 外观，原快捷键和真实业务反馈可达。[聊天编辑器](../../../src/renderer/src/components/chat/ChatInputBox.vue) · [队列](../../../src/renderer/src/components/chat/PendingInputLane.vue)
- **确认、权限与通知。** 外观统一后，取消、关闭、确认、进行中和失败重试仍有各自语义。异步审批显示原始请求上下文，按原请求 ID 回应；通知的去重、生命周期、动作、跨窗口归属以及读屏播报遵从现有契约。[确认契约](../alert-dialog-confirmation-contract/spec.md) · [通知契约](../notification-feedback-system/spec.md)
- **独立渲染入口。** 设置、浮球、启动页沿用各自入口；浏览器 overlay 有独立样式入口，官方 Computer Use 和飞书设置页加载各自资源。只调整由 DeepChat 绘制的表面。保留浏览器与插件的隔离来源、原生视图边界、键鼠转发、IPC sender 校验与启动解锁路径。[Electron 入口](../../../electron.vite.config.ts) · [浏览器活动层](../../../src/renderer/browser-overlay/BrowserActivityOverlay.vue) · [插件设置宿主](../../../src/main/desktop/pluginSettingsWindow.ts)

## 产品验收

1. 在默认字号下，用同尺寸的原型和产品走一次「新对话 → 发送带附件的消息 → 展开工具 → 查看文件 → 编辑供应商设置」。每一步的主操作、焦点、背景分层和状态说明符合本规范；亮、暗及跟随系统的实际窗口都可操作。
2. 映射表中的每个基础族和封装都有对应实例、生产归属及实施决定；高频入口实际使用统一样式。没有生产调用的族保留原型参照，启用条件见映射。能从表中查明任一业务界面应修改哪个宿主。
3. 用键盘和中文输入法完成编辑、模型选择和一次确认。取消不会执行操作，焦点返回触发控件；异步失败可重试。切换会话后草稿、队列与当前模型仍对应各自会话。
4. 在长回复中手动滚动、选择、复制、展开代码和查看引用；载入旧消息后阅读锚点稳定。工作区与原生浏览器边界、权限提示和工具动作仍与现有产品一致。
5. 在窄窗口、长翻译、大字号与降低动态效果下，操作可达且没有整窗横向溢出。实施切片由真实 Electron 入口完成产品验收，浏览器原型提供可重复对照的视觉基准。
