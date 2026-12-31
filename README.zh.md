<p align='center'>
<img src='./build/icon.png' width="150" height="150" alt="DeepChat AI助手图标" />
</p>

<h1 align="center">DeepChat - 开源本地优先 Agent 桌面客户端</h1>

<p align="center">DeepChat 是一款开源、本地优先的 Agent 桌面客户端，具有丰富的 Agent 能力，基于 Tape.systems 哲学设计，支持 MCP、Skills、ACP，并具备丰富的远程控制能力，可无缝接入各种 IM 工具。</p>

<p align="center">
  <a href="https://github.com/ThinkInAIXYZ/deepchat/stargazers"><img src="https://img.shields.io/github/stars/ThinkInAIXYZ/deepchat" alt="Stars Badge"/></a>
  <a href="https://github.com/ThinkInAIXYZ/deepchat/network/members"><img src="https://img.shields.io/github/forks/ThinkInAIXYZ/deepchat" alt="Forks Badge"/></a>
  <a href="https://github.com/ThinkInAIXYZ/deepchat/pulls"><img src="https://img.shields.io/github/issues-pr/ThinkInAIXYZ/deepchat" alt="Pull Requests Badge"/></a>
  <a href="https://github.com/ThinkInAIXYZ/deepchat/issues"><img src="https://img.shields.io/github/issues/ThinkInAIXYZ/deepchat" alt="Issues Badge"/></a>
  <a href="https://github.com/ThinkInAIXYZ/deepchat/blob/main/LICENSE"><img src="https://img.shields.io/github/license/ThinkInAIXYZ/deepchat" alt="License Badge"/></a>
  <a href="https://github.com/ThinkInAIXYZ/deepchat/releases/latest"><img src="https://img.shields.io/endpoint?url=https://api.pinstudios.net/api/badges/downloads/ThinkInAIXYZ/deepchat/total" alt="Downloads"></a>
</p>

<div align="center">
  <a href="https://trendshift.io/repositories/15162" target="_blank"><img src="https://trendshift.io/api/badge/repositories/15162" alt="ThinkInAIXYZ%2Fdeepchat | Trendshift" style="width: 250px; height: 55px;" width="250" height="55"/></a>
</div>

<div align="center">
  <a href="./README.zh.md">中文</a> / <a href="./README.md">English</a> / <a href="./README.jp.md">日本語</a>
</div>

## 📑 目录

- [📑 目录](#-目录)
- [🚀 项目简介](#-项目简介)
- [💡 为什么选择DeepChat](#-为什么选择deepchat)
- [📦 快速开始](#-快速开始)
  - [下载安装](#下载安装)
  - [配置模型](#配置模型)
  - [开始对话](#开始对话)
- [🔥 主要功能](#-主要功能)
- [📼 Tape 与 Trace](#-tape-与-trace)
- [🧠 Skills 支持](#-skills-支持)
- [🧩 ACP 集成（Agent Client Protocol）](#-acp-集成agent-client-protocol)
- [📡 远程控制](#-远程控制)
- [🤖 支持的模型提供商](#-支持的模型提供商)
  - [兼容任何OpenAI/Gemini/Anthropic API格式的模型提供商](#兼容任何openaigeminianthropic-api格式的模型提供商)
- [🔍 使用场景](#-使用场景)
- [💻 开发指南](#-开发指南)
  - [安装依赖](#安装依赖)
  - [开始开发](#开始开发)
  - [构建](#构建)
- [👥 社区与贡献](#-社区与贡献)
- [⭐ Star历史](#-star历史)
- [👨‍💻 贡献者](#-贡献者)
- [📃 许可证](#-许可证)

## 🚀 项目简介

DeepChat 是一款功能强大的开源、本地优先 Agent 桌面客户端，将模型、工具、Skills、Agent Runtime、Tape 和长会话统一在一款桌面应用中。无论是云端 API 如 OpenAI、Gemini、Anthropic，还是本地部署的 Ollama 模型，DeepChat 都能提供流畅的用户体验。

DeepChat 的会话与 Agent 过程基于 Tape.systems 的哲学设计：把过程保留下来，让上下文、工具调用、请求与结果可恢复、可追踪、可审计。它同时提供出色的 MCP 支持、可安装 Skills、ACP Agent 集成，以及可接入 Telegram、飞书/Lark、QQBot、Discord、微信 iLink 等 IM 工具的远程控制能力。

<table align="center">
  <tr>
    <td align="center" style="padding: 10px;">
      <img src='./assets/screenshots/main-light.png' alt="DeepChat 浅色主界面" width="400"/>
      <br/>
    </td>
    <td align="center" style="padding: 10px;">
      <img src='./assets/screenshots/main-dark.png' alt="DeepChat 暗色主界面" width="400"/>
      <br/>
    </td>
  </tr>
</table>

## 💡 为什么选择DeepChat

与其他AI工具相比，DeepChat具有以下独特优势：

- **本地优先 Agent 桌面客户端**：在一个本地应用里运行 DeepChat Agent、ACP Agent 和可远程控制的 Bot
- **Tape.systems 哲学**：保留可恢复的会话历史，追踪请求上下文，并在复杂 Agent 任务中检查 token 预算
- **可迁移的 Skills**：按会话安装、导入、导出和启用 Skills，覆盖代码审查、文档、前端、Office/PDF 等任务
- **原生 ACP 集成**：将 ACP 兼容的编码/任务 Agent 作为一等“模型”使用
- **出色的 MCP 支持**：支持 Resources、Prompts、Tools、多种传输协议、inMemory 服务和一键安装
- **远程工作流**：支持通过 Telegram、飞书/Lark、QQBot、Discord 和微信 iLink 控制 DeepChat 会话
- **多模型统一管理**：一个应用支持主流云端 LLM 和本地 Ollama 模型，无需在多个应用间切换
- **注重隐私保护**：本地数据存储，支持网络代理，减少信息泄露风险
- **开源友好**：基于 Apache License 2.0 协议，适合商业和个人使用

## 📦 快速开始

### 下载安装

您可以通过以下任一方式安装 DeepChat：

**方式一：GitHub Releases**

从[GitHub Releases](https://github.com/ThinkInAIXYZ/deepchat/releases)页面下载适合您系统的最新版本：

- Windows: `.exe`安装文件
- macOS 14+: `.dmg`安装文件
- Linux: `.AppImage`或`.deb`安装文件

Linux 的 amd64 和 arm64 安装包中，自带的 Light OCR 需要 glibc 2.38 及提供 `GLIBCXX_3.4.32` 的 libstdc++。amd64 上的 S3 兼容云备份也需要 glibc 2.38。

**方式二：官网下载**

从[官网下载页面](https://deepchatai.cn/#/download)获取安装包。

**方式三：Homebrew（仅 macOS）**

macOS 用户可以使用 Homebrew 安装：

```bash
brew install --cask deepchat
```

### 配置模型

1. 启动DeepChat应用
2. 点击设置图标
3. 选择"模型提供商"选项卡
4. 添加您的API密钥或配置本地Ollama

### 开始对话

1. 点击"+"按钮创建新对话
2. 选择您想使用的模型
3. 开始与AI助手交流

## 🔥 主要功能

- 🤖 **本地优先 Agent 桌面客户端**
  - 从同一个类似模型选择器的入口选择 DeepChat、ACP 和远程能力 Agent
  - 支持项目目录、权限模式、工具输出和可恢复上下文，适合长时间运行任务
- 📼 **Tape 与 Trace**
  - Session Tape 记录结构化工作历史，为恢复、续跑和未来 Agent 记忆流程打底
  - Trace 预览展示请求序号、供应商/模型元数据、Tape 视图清单、上下文条目和 token 预算
- 🧠 **Skills**
  - 支持从文件夹、ZIP 文件或 URL 安装 Skills
  - 可按会话启用 Skills，让 DeepChat 加载任务专用说明、参考资料和可选脚本
  - 支持与 Claude Code、Codex、Cursor、Windsurf、GitHub Copilot 等兼容工具导入/导出
- 🤝 **ACP（Agent Client Protocol）Agent 集成**
  - 将 ACP 兼容 Agent（内置或自定义命令）作为可选“模型”使用
  - Agent 提供时，支持 ACP Workspace UI 展示结构化计划、工具调用与终端输出
- 📡 **远程控制**
  - 支持通过 Telegram、飞书/Lark、QQBot、Discord 和微信 iLink 控制 DeepChat 会话
  - 可绑定远程端点、切换模型、处理待确认交互、停止任务，并在桌面打开对应会话
- 🌐 **多种云端LLM提供商支持**：DeepSeek、OpenAI、Moonshot/Kimi、Grok、Gemini、Anthropic等
- 🏠 **本地模型部署支持**：
  - 集成Ollama，提供全面的管理功能
  - 无需命令行操作即可控制和管理Ollama模型的下载、部署和运行
- 🚀 **丰富易用的聊天功能**
  - 完整的Markdown渲染，代码块渲染基于业界顶级的 [CodeMirror](https://codemirror.net/) 实现
  - 多窗口+多Tab架构，各个维度支持多会话并行运行，就像使用浏览器一样使用大模型，无阻塞的体验带来了优异的效率
  - 支持 Artifacts 渲染，多样化结果展示
  - 消息支持重试生成多个变体；对话可自由分支，确保总有合适的思路
  - 支持渲染图像、Mermaid图表等多模态内容；支持GPT-4o,Gemini,Grok的文本到图像功能
  - 支持在内容中高亮显示搜索结果等外部信息源
- 🔍 **强大的搜索扩展能力**
  - 内置集成博查搜索、Brave Search 等领先搜索 API，让模型智能决定何时搜索
  - 通过模拟用户网页浏览，支持Google、Bing、百度、搜狗公众号搜索等主流搜索引擎，使LLM能像人类一样阅读搜索引擎
  - 支持读取任何搜索引擎；只需配置搜索助手模型，即可连接各种搜索源，无论是内部网络、无API的引擎，还是垂直领域搜索引擎，作为模型的信息源
- 🔧 **出色的 MCP（Model Context Protocol）支持**
  - 完整支持 Resources / Prompts / Tools 三大核心能力
  - 支持 StreamableHTTP、SSE、Stdio 等传输协议
  - 可在设置中安装官方 Node.js 工具链，供 npx/node 类服务使用
  - 支持 inMemory 服务，内置代码执行、网络信息获取、文件操作等实用能力
  - 提供清晰的工具调用展示和参数/返回数据调试体验
  - 支持通过 DeepLink 一键安装 MCP 服务
- 💻 **多平台支持**：Windows、macOS、Linux
- 🎨 **美观友好的界面**，以用户为中心的设计，精心设计的明暗主题
- 🔗 **丰富的DeepLink支持**：通过链接发起对话，与其他应用无缝集成，也支持一键安装 MCP 服务
- 🚑 **安全优先设计**：聊天数据和配置数据预留加密接口和代码混淆能力
- 🛡️ **隐私保护**：支持屏幕投影隐藏、网络代理等隐私保护方法，降低信息泄露风险
- 💰 **商业友好**：
  - 拥抱开源，基于 Apache License 2.0 协议，企业使用安心无忧
  - 企业集成只需要修改极少配置代码即可使用预留的加密混淆的安全能力
  - 代码结构清晰，无论是模型供应商还是 MCP 服务都高度解耦，可以随意进行增删定制，成本极低
  - 架构合理，数据交互和UI行为分离，充分利用 Electron 的能力，拒绝简单的网页套壳，性能优异

## 📼 Tape 与 Trace

DeepChat 的 session Tape 继承 Tape.systems 的哲学，让 Agent 工作可恢复、可检查。Trace 预览可以查看请求序号、供应商/模型元数据、Tape 视图清单、包含/排除的上下文条目和 token 预算，让长会话更容易调试和续跑。

## 🧠 Skills 支持

DeepChat Skills 是兼容标准 Agent Skills 规范的设计。一个 Skill 可以包含任务说明、参考资料、素材和可选脚本，让 DeepChat 在启用后更像某个领域的专门助手。

你可以从文件夹、ZIP 文件或 URL 安装 Skills，也可以与 Claude Code、Codex、Cursor、Windsurf、GitHub Copilot、Kiro、Antigravity、OpenCode、Goose、Kilo Code 等兼容工具导入/导出。

内置 Skills 覆盖算法艺术、代码审查、DeepChat CLI、DeepChat 设置、文档协作、DOCX、前端设计、git commit 信息、信息图语法、MCP 构建、记忆管理、PDF、PPTX、Skill 创建和 XLSX 工作流。

快速上手：

1. 打开 **设置 → Skills**
2. 安装或导入一个 Skill
3. 在需要对应能力的会话中启用它

## 🧩 ACP 集成（Agent Client Protocol）

DeepChat内置对 [Agent Client Protocol（ACP）](https://agentclientprotocol.com) 的支持，让你可以把外部 Agent Runtime 以原生体验接入 DeepChat。启用后，ACP Agent 会作为一等“模型”出现在模型选择器中，你可以直接在 DeepChat 内使用编码/任务类 Agent，并配合 Workspace UI 进行交互。

快速上手：

1. 打开 **设置 → ACP Agent** 并开启 ACP
2. 启用一个内置 ACP Agent，或添加自定义 ACP 兼容命令
3. 在模型选择器中选择该 ACP Agent，开始一个 Agent 会话

ACP 生态中更多兼容 Agent/Client 参考：https://agentclientprotocol.com/overview/clients

## 📡 远程控制

DeepChat 可以通过聊天软件远程控制，让你离开桌面后也能继续使用同一个会话。配置入口在 **设置 → Remote**。

当前支持 Telegram、飞书/Lark、QQBot、Discord 和微信 iLink。远程端点可以绑定到一个 DeepChat 会话，然后在远程聊天中创建新会话、列出和切换最近会话、停止生成、在桌面打开当前会话、回答待确认问题或权限请求、切换模型并查看运行状态。

常用命令包括 `/start`、`/help`、`/pair`、`/new`、`/sessions`、`/use`、`/stop`、`/open`、`/pending`、`/model` 和 `/status`。

## 🤖 支持的模型提供商

<table>
  <tr align="center">
    <td>
      <img src="./src/renderer/src/assets/llm-icons/deepseek-color.svg" width="50" height="50" alt="Deepseek Icon"><br/>
      <a href="https://deepseek.com/">Deepseek</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/moonshot.svg" width="50" height="50" alt="Moonshot Icon"><br/>
      <a href="https://moonshot.ai/">Moonshot</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/openai.svg" width="50" height="50" alt="OpenAI Icon"><br/>
      <a href="https://openai.com/">OpenAI</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/gemini-color.svg" width="50" height="50" alt="Gemini Icon"><br/>
      <a href="https://gemini.google.com/">Gemini</a>
    </td>
  </tr>
  <tr align="center">
    <td>
      <img src="./src/renderer/src/assets/llm-icons/ollama.svg" width="50" height="50" alt="Ollama Icon"><br/>
      <a href="https://ollama.com/">Ollama</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/qiniu.svg" width="50" height="50" alt="Qiniu Icon"><br/>
      <a href="https://www.qiniu.com">Qiniu</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/newapi.svg" width="50" height="50" alt="New API Icon"><br/>
      <a href="https://www.newapi.ai/">New API</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/grok.svg" width="50" height="50" alt="Grok Icon"><br/>
      <a href="https://x.ai/">Grok</a>
    </td>
  </tr>
  <tr align="center">
    <td>
      <img src="./src/renderer/src/assets/llm-icons/zhipu-color.svg" width="50" height="50" alt="Zhipu Icon"><br/>
      <a href="https://open.bigmodel.cn/">Zhipu</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/ppio-color.svg" width="50" height="50" alt="PPIO Icon"><br/>
      <a href="https://ppinfra.com/">PPIO</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/minimax-color.svg" width="50" height="50" alt="MiniMax Icon"><br/>
      <a href="https://platform.minimaxi.com/">MiniMax</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/fireworks-color.svg" width="50" height="50" alt="Fireworks Icon"><br/>
      <a href="https://fireworks.ai/">Fireworks</a>
    </td>
  </tr>
  <tr align="center">
    <td>
      <img src="./src/renderer/src/assets/llm-icons/aihubmix.png" width="50" height="50" alt="AIHubMix Icon"><br/>
      <a href="https://aihubmix.com/">AIHubMix</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/doubao-color.svg" width="50" height="50" alt="Doubao Icon"><br/>
      <a href="https://console.volcengine.com/ark/">Doubao</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/alibabacloud-color.svg" width="50" height="50" alt="DashScope Icon"><br/>
      <a href="https://www.aliyun.com/product/bailian">DashScope</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/groq.svg" width="50" height="50" alt="Groq Icon"><br/>
      <a href="https://groq.com/">Groq</a>
    </td>
  </tr>
  <tr align="center">
    <td>
      <img src="./src/renderer/src/assets/llm-icons/jiekou-color.svg" width="50" height="50" alt="JieKou.AI Icon"><br/>
      <a href="https://jiekou.ai?utm_source=github_deepchat">JieKou.AI</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/zenmux-color.svg" width="50" height="50" alt="ZenMux Icon"><br/>
      <a href="https://zenmux.ai/">ZenMux</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/github.svg" width="50" height="50" alt="GitHub Models Icon"><br/>
      <a href="https://github.com/marketplace/models">GitHub Models</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/lmstudio.svg" width="50" height="50" alt="LM Studio Icon"><br/>
      <a href="https://lmstudio.ai/docs/app">LM Studio</a>
    </td>
  </tr>
  <tr align="center">
    <td>
      <img src="./src/renderer/src/assets/llm-icons/hunyuan-color.svg" width="50" height="50" alt="Hunyuan Icon"><br/>
      <a href="https://cloud.tencent.com/product/hunyuan">Hunyuan</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/302ai.svg" width="50" height="50" alt="302.AI Icon"><br/>
      <a href="https://302ai.cn/">302.AI</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/together-color.svg" width="50" height="50" alt="Together Icon"><br/>
      <a href="https://www.together.ai/">Together</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/poe-color.svg" width="50" height="50" alt="Poe Icon"><br/>
      <a href="https://poe.com/">Poe</a>
    </td>
  </tr>
  <tr align="center">
    <td>
      <img src="./src/renderer/src/assets/llm-icons/vercel.svg" width="50" height="50" alt="Vercel AI Gateway Icon"><br/>
      <a href="https://vercel.com/ai">Vercel AI Gateway</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/openrouter.svg" width="50" height="50" alt="OpenRouter Icon"><br/>
      <a href="https://openrouter.ai/">OpenRouter</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/azure-color.svg" width="50" height="50" alt="Azure OpenAI Icon"><br/>
      <a href="https://azure.microsoft.com/en-us/products/ai-services/openai-service">Azure OpenAI</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/tokenflux-color.svg" width="50" height="50" alt="TokenFlux Icon"><br/>
      <a href="https://tokenflux.ai/">TokenFlux</a>
    </td>
  </tr>
  <tr align="center">
    <td>
      <img src="./src/renderer/src/assets/llm-icons/burncloud-color.svg" width="50" height="50" alt="BurnCloud Icon"><br/>
      <a href="https://www.burncloud.com/">BurnCloud</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/openai.svg" width="50" height="50" alt="OpenAI Responses Icon"><br/>
      <a href="https://openai.com/">OpenAI Responses</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/cherryin-color.png" width="50" height="50" alt="CherryIn Icon"><br/>
      <a href="https://open.cherryin.ai/console">CherryIn</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/modelscope-color.svg" width="50" height="50" alt="ModelScope Icon"><br/>
      <a href="https://modelscope.cn/">ModelScope</a>
    </td>
  </tr>
  <tr align="center">
    <td>
      <img src="./src/renderer/src/assets/llm-icons/aws-bedrock.svg" width="50" height="50" alt="AWS Bedrock Icon"><br/>
      <a href="https://aws.amazon.com/bedrock/">AWS Bedrock</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/voiceai.svg" width="50" height="50" alt="Voice.ai Icon"><br/>
      <a href="https://voice.ai/">Voice.ai</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/vertexai-color.svg" width="50" height="50" alt="Vertex AI Icon"><br/>
      <a href="https://cloud.google.com/vertex-ai">Vertex AI</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/githubcopilot.svg" width="50" height="50" alt="GitHub Copilot Icon"><br/>
      <a href="https://github.com/features/copilot">GitHub Copilot</a>
    </td>
  </tr>
  <tr align="center">
    <td>
      <img src="./src/renderer/src/assets/llm-icons/xiaomi.png" width="50" height="50" alt="Xiaomi Icon"><br/>
      <a href="https://platform.xiaomimimo.com/#/docs/quick-start/first-api-call">Xiaomi</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/o3-fan.png" width="50" height="50" alt="o3.fan Icon"><br/>
      <a href="https://o3.fan">o3.fan</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/novitaai.svg" width="50" height="50" alt="Novita AI Icon"><br/>
      <a href="https://novita.ai/">Novita AI</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/astraflow.png" width="50" height="50" alt="Astraflow Icon"><br/>
      <a href="https://astraflow.ucloud.cn/">Astraflow</a>
    </td>
  </tr>
  <tr align="center">
    <td>
      <img src="./src/renderer/src/assets/llm-icons/anthropic.svg" width="50" height="50" alt="Anthropic Icon"><br/>
      <a href="https://www.anthropic.com/">Anthropic</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/siliconcloud-color.svg" width="50" height="50" alt="SiliconFlow Icon"><br/>
      <a href="https://www.siliconflow.cn/">SiliconFlow</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/orcarouter.svg" width="50" height="50" alt="OrcaRouter Icon"><br/>
      <a href="https://www.orcarouter.ai/">OrcaRouter</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/synthorai.svg" width="50" height="50" alt="Synthorai Icon"><br/>
      <a href="https://synthorai.io/">Synthorai</a>
    </td>
  </tr>
  <tr align="center">
    <td>
      <img src="./src/renderer/src/assets/llm-icons/requesty.png" width="50" height="50" alt="Requesty Icon"><br/>
      <a href="https://www.requesty.ai/">Requesty</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/opper.svg" width="50" height="50" alt="Opper Icon"><br/>
      <a href="https://opper.ai/">Opper</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/aistupidlevel.svg" width="50" height="50" alt="AI Stupid Level Icon"><br/>
      <a href="https://aistupidlevel.info/">AI Stupid Level</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/runcrate.svg" width="50" height="50" alt="Runcrate Icon"><br/>
      <a href="https://www.runcrate.ai/?utm_source=deepchat">Runcrate</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/cloudgpu.svg" width="50" height="50" alt="CloudGPU Icon"><br/>
      <a href="https://cloudgpu.app/?utm_source=deepchat">CloudGPU</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/cheapaimodel.svg" width="50" height="50" alt="cheapaimodel Icon"><br/>
      <a href="https://cheapaimodel.ai/?utm_source=deepchat">cheapaimodel</a>
    </td>
  </tr>
  <tr align="center">
    <td>
      <img src="./src/renderer/src/assets/llm-icons/obscurify.svg" width="50" height="50" alt="Obscurify.ai Icon"><br/>
      <a href="https://obscurify.ai/?utm_source=deepchat">Obscurify.ai</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/wally-color.svg" width="50" height="50" alt="Wally Icon"><br/>
      <a href="https://www.runwally.com/">Wally</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/trustedrouter.svg" width="50" height="50" alt="TrustedRouter Icon"><br/>
      <a href="https://trustedrouter.com/">TrustedRouter</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/standardcompute.svg" width="50" height="50" alt="Standard Compute Icon"><br/>
      <a href="https://standardcompute.com/">Standard Compute</a>
    </td>
  </tr>
  <tr align="center">
    <td>
      <img src="./src/renderer/src/assets/llm-icons/martllm.svg" width="50" height="50" alt="MartLLM Icon"><br/>
      <a href="https://martllm.com/?ref=agent:deepchat">MartLLM</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/openllm.svg" width="50" height="50" alt="OpenLLM Icon"><br/>
      <a href="https://www.openllm.sh/">OpenLLM</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/wiro.svg" width="50" height="50" alt="Wiro AI Icon"><br/>
      <a href="https://wiro.ai/">Wiro AI</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/worldrouter.svg" width="50" height="50" alt="WorldRouter Icon"><br/>
      <a href="https://www.worldrouter.ai/">WorldRouter</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/aigrow.svg" width="50" height="50" alt="AIGROW Icon"><br/>
      <a href="https://aigrow.gg/ai-api">AIGROW</a>
    </td>
  </tr>
  <tr align="center">
    <td>
      <img src="./src/renderer/src/assets/llm-icons/onomeo.svg" width="50" height="50" alt="onomeo Icon"><br/>
      <a href="https://onomeo.com/?utm_source=deepchat">onomeo</a>
    </td>
  </tr>
  <tr align="center">
    <td>
      <img src="./src/renderer/src/assets/llm-icons/teamorouter.svg" width="50" height="50" alt="TeamoRouter Icon"><br/>
      <a href="https://teamorouter.com/?utm_source=deepchat">TeamoRouter</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/straitly.svg" width="50" height="50" alt="Straitly Icon"><br/>
      <a href="https://straitly.ai/">Straitly</a>
    </td>
  </tr>
  <tr align="center">
    <td>
      <img src="./src/renderer/src/assets/llm-icons/rapid-mlx.svg" width="50" height="50" alt="Rapid-MLX Icon"><br/>
      <a href="https://rapidmlx.com">Rapid-MLX</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/dory2-metal.svg" width="50" height="50" alt="dory2-metal Icon"><br/>
      <a href="https://github.com/maralski/dory2-metal">dory2-metal</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/trace-engine.svg" width="50" height="50" alt="Trace Engine Icon"><br/>
      <a href="https://yourtraceapp.com/engine">Trace Engine</a>
    </td>
  </tr>

  <tr align="center">
    <td>
      <img src="./src/renderer/src/assets/llm-icons/llmtr.svg" width="50" height="50" alt="LLMTR Icon"><br/>
      <a href="https://llmtr.com/?utm_source=deepchat">LLMTR</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/jembatanai.svg" width="50" height="50" alt="JembatanAI Icon"><br/>
      <a href="https://jembatanai.com/en/">JembatanAI</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/synap.svg" width="50" height="50" alt="Synap Icon"><br/>
      <a href="https://synap402.com/">Synap</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/morse.svg" width="50" height="50" alt="Morse Icon"><br/>
      <a href="https://trymorse.ai/inference">Morse</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/atlara.svg" width="50" height="50" alt="Atlara Icon"><br/>
      <a href="https://atlara.ai">Atlara</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/assetfeed.svg" width="50" height="50" alt="AssetFeed Icon"><br/>
      <a href="https://assetfeed.com">AssetFeed</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/cysuo.svg" width="50" height="50" alt="Cysuo Icon"><br/>
      <a href="https://cysuo.com">Cysuo</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/lazu.svg" width="50" height="50" alt="Lazu Icon"><br/>
      <a href="https://lazu.ai">Lazu</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/genmagic.svg" width="50" height="50" alt="GenMagic Icon"><br/>
      <a href="https://genmagic.co">GenMagic</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/uncensoredlabs.svg" width="50" height="50" alt="UncensoredLabs Icon"><br/>
      <a href="https://uncensoredlabs.dev">UncensoredLabs</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/infer.svg" width="50" height="50" alt="Infer Icon"><br/>
      <a href="https://infer.flow7.org">Infer</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/apistore.svg" width="50" height="50" alt="API Store Icon"><br/>
      <a href="https://apistore.cloud/">API Store</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/impact-relay.svg" width="50" height="50" alt="Impact Relay Icon"><br/>
      <a href="https://impact-relay.com">Impact Relay</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/brocoding.svg" width="50" height="50" alt="Brocoding Icon"><br/>
      <a href="https://brocod.ing">Brocoding</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/ruapi.png" width="50" height="50" alt="RuAPI Icon"><br/>
      <a href="https://www.ruapi.ai/?lng=en&amp;utm_source=deepchat">RuAPI</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/airub.svg" width="50" height="50" alt="airub Icon"><br/>
      <a href="https://airub.ru">airub</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/xiuai.svg" width="50" height="50" alt="XiuAI Icon"><br/>
      <a href="https://xiu.ai/zh">XiuAI</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/fluence.svg" width="50" height="50" alt="Fluence Icon"><br/>
      <a href="https://inference.fluence.cloud">Fluence</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/heabsy.svg" width="50" height="50" alt="Heabsy Icon"><br/>
      <a href="https://heabsy.com">Heabsy</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/hopscotch.svg" width="50" height="50" alt="Hopscotch Icon"><br/>
      <a href="https://hopscotchlabs.ai">Hopscotch</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/amuxai.svg" width="50" height="50" alt="Amux AI Icon"><br/>
      <a href="https://amux.ai">Amux AI</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/topxai.svg" width="50" height="50" alt="TopxAI Icon"><br/>
      <a href="https://api.topxai.xyz">TopxAI</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/lunomi.svg" width="50" height="50" alt="Lunomi Icon"><br/>
      <a href="https://lunomi.io">Lunomi</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/inferencenet.svg" width="50" height="50" alt="Inference.net Icon"><br/>
      <a href="https://inference.net">Inference.net</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/bf16.svg" width="50" height="50" alt="bf16.ai Icon"><br/>
      <a href="https://bf16.ai">bf16.ai</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/kunavo.svg" width="50" height="50" alt="Kunavo Icon"><br/>
      <a href="https://kunavo.com">Kunavo</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/hopbase.svg" width="50" height="50" alt="HopBase Icon"><br/>
      <a href="https://hop-base.com">HopBase</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/scrokroad.svg" width="50" height="50" alt="Scrokroad Icon"><br/>
      <a href="https://scrokroad.com">Scrokroad</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/bullmodel.svg" width="50" height="50" alt="BullModel Icon"><br/>
      <a href="https://www.bullmodel.com">BullModel</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/beatapi.svg" width="50" height="50" alt="BeatAPI Icon"><br/>
      <a href="https://beatapi.io">BeatAPI</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/gutsverse.svg" width="50" height="50" alt="Guts Verse Icon"><br/>
      <a href="https://gutsverse.com">Guts Verse</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/ainestra.svg" width="50" height="50" alt="Ainestra Cloud Icon"><br/>
      <a href="https://ainestracloud.com">Ainestra Cloud</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/xindu.svg" width="50" height="50" alt="Xindu Icon"><br/>
      <a href="https://xindu.xyz">Xindu</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/scenepond.svg" width="50" height="50" alt="Scenepond Icon"><br/>
      <a href="https://open.scenepond.ai">Scenepond</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/droprouter.svg" width="50" height="50" alt="DropRouter Icon"><br/>
      <a href="https://droprouter.com">DropRouter</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/voight.svg" width="50" height="50" alt="Voight Icon"><br/>
      <a href="https://voight.xyz">Voight</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/haryai.svg" width="50" height="50" alt="HaryAI Icon"><br/>
      <a href="https://haryai.com/en">HaryAI</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/sidehop.svg" width="50" height="50" alt="Sidehop Icon"><br/>
      <a href="https://sidehop.com">Sidehop</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/spicyapi.svg" width="50" height="50" alt="SpicyAPI Icon"><br/>
      <a href="https://spicyapi.ai">SpicyAPI</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/oaklm.svg" width="50" height="50" alt="OakLM Icon"><br/>
      <a href="https://oaklm.com">OakLM</a>
    </td>
  </tr>
  <tr>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/llmhub.svg" width="50" height="50" alt="LLM Hub Icon"><br/>
      <a href="https://www.llmhub.com.cn/">LLM Hub</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/nodecode.svg" width="50" height="50" alt="Nodecode Icon"><br/>
      <a href="https://nodecode.ai/cyber">Nodecode</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/aiapi-network.svg" width="50" height="50" alt="AI API (aiapi.network) Icon"><br/>
      <a href="https://aiapi.network">AI API (aiapi.network)</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/tokendance.svg" width="50" height="50" alt="TokenDance Icon"><br/>
      <a href="https://tokendance.space/">TokenDance</a>
    </td>
    <td>
      <img src="./src/renderer/src/assets/llm-icons/quicksilverpro.svg" width="50" height="50" alt="QuickSilver Pro Icon"><br/>
      <a href="https://quicksilverpro.io">QuickSilver Pro</a>
    </td>
  </tr>

</table>

### 兼容任何OpenAI/Gemini/Anthropic API格式的模型提供商

除了上方的内置提供商，任何兼容 OpenAI、Gemini 或 Anthropic API 格式的服务都可以作为自定义提供商接入。

## 🔍 使用场景

DeepChat适用于多种AI应用场景：

- **日常助手**：回答问题、提供建议、辅助写作和创作
- **开发辅助**：代码生成、调试、技术问题解答
- **学习工具**：概念解释、知识探索、学习辅导
- **内容创作**：文案撰写、创意激发、内容优化
- **数据分析**：数据解读、图表生成、报告撰写

## 💻 开发指南

请阅读[贡献指南](./CONTRIBUTING.zh.md)

Windows和Linux通过GitHub Action打包。
对于Mac相关的签名和打包，请参考[Mac发布指南](https://github.com/ThinkInAIXYZ/deepchat/wiki/Mac-Release-Guide)。

### 安装依赖

```bash
$ pnpm install
$ pnpm run installRuntime
# 如果出现错误：No module named 'distutils'
$ pip install setuptools
```

* For Windows: 为允许非管理员用户创建符号链接和硬链接，请在设置中开启``开发者模式``或使用管理员账号，否则 ``pnpm`` 操作将失败。

### 开始开发

```bash
$ pnpm run dev
```

开发需要仓库固定的 Rust 工具链（Windows 还需 Visual Studio C++ Build Tools）。
`pnpm dev` 会先准备固定运行时和原生宿主，再启动 Electron。首次需要网络并构建宿主；之后复用已验证的本地资源，直到运行时源码或版本锁发生变化。正式安装包内置这些运行时，用户无需安装 Rust。

### 构建

```bash
# Windows
$ pnpm run build:win

# macOS
$ pnpm run build:mac

# Linux
$ pnpm run build:linux

# 指定架构打包
$ pnpm run build:win:x64
$ pnpm run build:win:arm64
$ pnpm run build:mac:x64
$ pnpm run build:mac:arm64
$ pnpm run build:linux:x64
$ pnpm run build:linux:arm64
```

贡献者设置和验证流程请参阅[贡献指南](./CONTRIBUTING.zh.md)。

## 👥 社区与贡献

DeepChat是一个活跃的开源社区项目，我们欢迎各种形式的贡献：

- 🐛 [报告问题](https://github.com/ThinkInAIXYZ/deepchat/issues)
- 💡 [提交功能建议](https://github.com/ThinkInAIXYZ/deepchat/issues)
- 🔧 [提交代码改进](https://github.com/ThinkInAIXYZ/deepchat/pulls)
- 📚 [完善文档](https://github.com/ThinkInAIXYZ/deepchat/wiki)
- 🌍 [帮助翻译](https://github.com/ThinkInAIXYZ/deepchat/tree/main/src/renderer/src/i18n)

查看[贡献指南](./CONTRIBUTING.zh.md)了解更多参与项目的方式。

## ⭐ Star历史

[![Star History Chart](https://star-history.dera.page/svg?repos=ThinkInAIXYZ/deepchat&type=Timeline)](https://star-history.dera.page/#ThinkInAIXYZ/deepchat&Timeline)

## 👨‍💻 贡献者

感谢您考虑为deepchat做出贡献！贡献指南可以在[贡献指南](./CONTRIBUTING.zh.md)中找到。

<a href="https://openomy.com/thinkinaixyz/deepchat" target="_blank" style="display: block; width: 100%;" align="center">
  <img src="https://openomy.com/svg?repo=thinkinaixyz/deepchat&chart=bubble&latestMonth=3" target="_blank" alt="Contribution Leaderboard" style="display: block; width: 100%;" />
</a>

## 🙏🏻 致谢

本项目的构建得益于这些优秀的开源库和项目：

- [Vue](https://vuejs.org/)
- [Electron](https://www.electronjs.org/)
- [Electron-Vite](https://electron-vite.org/)
- [oxlint](https://github.com/oxc-project/oxc)
- [Bub](https://github.com/bubbuild/bub)，其 tape model 启发了 DeepChat 的 session tape 设计。如果你对底层 tape 架构感兴趣，推荐访问 [tape.systems](https://tape.systems/)。

## 📃 许可证

[LICENSE](./LICENSE)
