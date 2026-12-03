# 启动窗、浮球与浏览器活动层 / Auxiliary renderer verification

迁移前后均用 Playwright 在 macOS 的 Chrome 中打开产品的 Vue 入口。测试夹具实现窗口 bridge，可重复触发解锁、失败、恢复及会话活动。输入和会话均为合成数据。图中每个组件按 1× 原始像素显示，透明区域合成在参考底色上。

Playwright opened the production Vue entry points in Chrome on macOS before and after the change. A synthetic preload bridge supplied session data and window events. The images retain the original 1× pixels. Keychain access, database recovery and native window movement were outside this renderer comparison.

## 启动与恢复 / Startup and recovery

420 × 340。空密码禁用提交，输入后按 Enter 触发一次提交并清空密码。错误状态重新聚焦输入框。第一次点击 **Start empty** 显示确认文案，第二次点击才产生恢复事件。另验证系统解锁进度、退出与返回启动态。

The password field receives focus and clears after submission. Starting an empty database emits a recovery event on the second confirmation. The renderer also handled the system-unlock progress and quit events.

![同尺寸启动页、错误重试与恢复确认的明暗对照 / Startup, invalid password and recovery confirmation](./hosts-startup.webp)

### Electron 冷启动手动解锁 / Manual unlock on Electron cold start

在 macOS 上从同一份 QA 产品构建分别冷启动两次。每次使用独立的临时 `userData`，设置 `appTheme` 为 `light` 或 `dark`，并配置手动解锁。主进程先发送系统解锁进度，再请求手动输入密码。Vue 挂载后，两个窗口都显示可编辑的空密码框，**Unlock** 按钮均为禁用状态。

Playwright launched Electron with a fresh synthetic profile for each theme and left color-scheme emulation disabled. Electron’s native theme and the renderer’s `prefers-color-scheme` matched the saved preference in both runs. The table gives the computed stage, panel and text colors. Each lossless PNG shows the 420 × 340 product window before any password was entered.

| 浅色 / Light | 深色 / Dark |
| --- | --- |
| ![浅色冷启动解锁窗口，密码框为空](./hosts-electron-unlock-light.png) | ![深色冷启动解锁窗口，密码框为空](./hosts-electron-unlock-dark.png) |
| 背景 / Stage `#f7f7f8` · 面板 / Panel `#ffffff` · 文字 / Text `#18181a` | 背景 / Stage `#151516` · 面板 / Panel `#1e1e20` · 文字 / Text `#fafafa` |

## 浮球与活动层 / Floating widget and browser activity

浮球收起为 50 × 50，三个示例会话展开为 388 × 264。测试通过 Enter 展开、选择长标题会话、Escape 收起，并验证拖动手势的开始与结束事件。440 × 275 的活动层在操作完成后淡出，保持指针穿透。

The floating widget retained keyboard access, session selection and drag events. The transparent browser activity border faded out after completion and ignored pointer input.

![收起、展开与浏览器活动边框的明暗对照 / Collapsed widget, task list and activity border](./hosts-floating.webp)

## 运行采样 / Runtime observations

共采集 32 帧截图，覆盖 8 个状态、2 个主题及迁移前后两个版本。全部状态的页面宽度都在视口内。下表统计截图时 `document.getAnimations()` 中处于 `running` 且无限循环的动画个数。此指标只描述持续动画数量。

All 32 captures fit the viewport width. The counts below are running infinite animations reported by the browser at capture time.

| 状态 / State | 迁移前 / Before | 迁移后 / After |
| --- | ---: | ---: |
| 启动 / Startup | 9 | 0 |
| 系统解锁、手动解锁、密码错误、恢复 / Each unlock and recovery state | 6 | 0 |
| 收起且忙碌 / Collapsed, busy | 4 | 1 |
| 任务列表展开 / Expanded | 4 | 0 |
| 活动层 / Active browser border | 1 | 0 |
