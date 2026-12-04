# 原型素材与许可

聊天、工作区、设置及控件目录的业务界面、示例数据和交互为 DeepChat 原型编写。视觉依据为 affectUI 公开 MIT 仓库的 Clean 组件，固定提交 `8578488f55a905fd9707ae38783ec2dfef5e2f3b`。单色按钮、输入面、卡片阴影、分段选项、工具明细和审批状态分别参考 `button-clean.tsx`、`text-field-clean.tsx`、`card-clean.tsx`、`segmented-control-clean.tsx`、`tool-call-card-clean.tsx` 和 `decision-inbox-clean.tsx`。这六份公开源文件界定了 affectUI 参考范围，排除 Affect Pro、付费演示和网站展示素材。[组件源码](https://github.com/flohoeller/affectui/tree/8578488f55a905fd9707ae38783ec2dfef5e2f3b/components) · [MIT 许可](https://github.com/flohoeller/affectui/blob/8578488f55a905fd9707ae38783ec2dfef5e2f3b/LICENSE)

离线包使用项目锁文件中的 Vue 和 Markstream Vue。按[实施计划](../plan.md)构建时，Vite 将本次打包依赖的许可清单写入 `dist/THIRD-PARTY.md`。分发离线包时须一并附上该清单及本文。

## 图标来源

导航栏使用 DeepChat 仓库已有的应用标识。其来源见[仓库标识文件](../../../../src/renderer/src/assets/splash/logo-v3-light.svg)。

原型的操作图标来自 `@tabler/icons` 版本 `3.34.1`，对应 Git 提交 `e8fcec66034d15fa893d4d3c740e584f8518ed44`。本地 [Tabler 路径子集](./assets/tabler-outline.js) 从该包的 `tabler-nodes-outline.json` 提取，各键沿用 Tabler 的原始图标名。[图标助手](./icons.js) 将界面使用的名称映射到这些路径并生成内联 SVG。[发布包](https://registry.npmjs.org/@tabler/icons/-/icons-3.34.1.tgz) · [上游图标源码](https://github.com/tabler/tabler-icons/tree/e8fcec66034d15fa893d4d3c740e584f8518ed44/icons/outline) · [MIT](https://github.com/tabler/tabler-icons/blob/e8fcec66034d15fa893d4d3c740e584f8518ed44/LICENSE)

## MIT License

affectUI 与 Tabler Icons 的版权声明和 MIT 许可条款如下。

```text
Copyright (c) 2026 Florian Höller (adfects)
Copyright (c) 2020-2024 Paweł Kuna

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```
