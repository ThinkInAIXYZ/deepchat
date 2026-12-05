# 桌面页面图库 / Desktop page gallery

Electron 截图采自 macOS arm64 的 QA 构建，各场景使用隔离的测试配置，聊天、工作区、技能与插件安装使用合成数据。启动恢复状态、工具审批焦点等截图在 Chrome 中通过模拟 preload 桥接采集。完整快照保留了逐页截图和采集条件。[完整桌面图库](https://github.com/ThinkInAIXYZ/deepchat/blob/bd095561518a01e6458dee41dfea535892cb020b/docs/architecture/affectui-clean/verification/pages/desktop/README.md)

Electron captures come from the macOS arm64 QA build with isolated test profiles. Chat, workspace, skills, and plugin installation use fixture data. Chrome captures, including startup recovery states and tool approval focus, use a simulated preload bridge. The full gallery records the capture conditions for each screen. [Full desktop gallery](https://github.com/ThinkInAIXYZ/deepchat/blob/bd095561518a01e6458dee41dfea535892cb020b/docs/architecture/affectui-clean/verification/pages/desktop/README.md)

- 聊天、工作区、亮暗色、窄屏 / Chat, workspace, light, dark and compact layouts. [迁移前后对照 / Before and after](../../visual-review.md)
- 数据库解锁、启动反馈、浮球与浏览器活动层 / Database unlock, startup feedback, floating widget and browser activity overlay. [附属窗口 / Companion windows](../../hosts.md)
- 工具审批焦点与终端滚动 / Tool approval focus and terminal scrolling. [交互验收 / Interaction checks](../../interaction.md)
- Computer Use 与飞书独立设置窗口 / Computer Use and Feishu/Lark settings windows. [插件设置 / Plugin settings](../../plugin-settings.md)
