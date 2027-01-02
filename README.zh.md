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
  - [自定义提供商](#自定义提供商)
- [🔍 使用场景](#-使用场景)
- [💻 开发指南](#-开发指南)
  - [环境准备](#环境准备)
  - [开始开发](#开始开发)
  - [检查与打包](#检查与打包)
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
  - 完整的 Markdown 渲染与原生语法高亮代码块展示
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
  - 架构清晰，基于 NSH 原生桌面壳、进程内 Rust 核心与内置 Dim 代理引擎分离数据交互与界面行为，无需捆绑浏览器内核或 Node.js 运行时，启动迅速、性能优异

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
  <tr align="center" valign="top">
    <td width="320"><div><img src="./apps/desktop-nsh/assets/llm-icons/openai.svg#gh-light-mode-only" width="36" height="36" alt="OpenAI"></div><a href="https://openai.com/">OpenAI</a></td>
    <td width="320"><div><img src="./apps/desktop-nsh/assets/llm-icons/gemini-color.svg#gh-light-mode-only" width="36" height="36" alt="Gemini"></div><a href="https://gemini.google.com/">Gemini</a></td>
    <td width="320"><div><img src="./apps/desktop-nsh/assets/llm-icons/claude-color.svg#gh-light-mode-only" width="36" height="36" alt="Anthropic"></div><a href="https://www.anthropic.com/">Anthropic</a></td>
  </tr>
  <tr align="center" valign="top">
    <td><div><img src="./apps/desktop-nsh/assets/llm-icons/grok.svg#gh-light-mode-only" width="36" height="36" alt="Grok"></div><a href="https://x.ai/">Grok</a></td>
    <td><div><img src="./apps/desktop-nsh/assets/llm-icons/moonshot.svg#gh-light-mode-only" width="36" height="36" alt="Moonshot"></div><a href="https://moonshot.ai/">Moonshot</a></td>
    <td><div><img src="./apps/desktop-nsh/assets/llm-icons/deepseek-color.svg#gh-light-mode-only" width="36" height="36" alt="DeepSeek"></div><a href="https://deepseek.com/">DeepSeek</a></td>
  </tr>
  <tr align="center" valign="top">
    <td><div><img src="./apps/desktop-nsh/assets/llm-icons/ollama.svg#gh-light-mode-only" width="36" height="36" alt="Ollama"></div><a href="https://ollama.com/">Ollama</a></td>
    <td><div><img src="./apps/desktop-nsh/assets/llm-icons/lmstudio.svg#gh-light-mode-only" width="36" height="36" alt="LM Studio"></div><a href="https://lmstudio.ai/docs/app">LM Studio</a></td>
    <td><div><img src="./apps/desktop-nsh/assets/llm-icons/rapid-mlx.svg#gh-light-mode-only" width="36" height="36" alt="Rapid-MLX"></div><a href="https://rapidmlx.com">Rapid-MLX</a></td>
  </tr>
</table>

**更多提供商**

<details>
<summary><strong>0–G</strong> &ensp; AWS Bedrock · Doubao · Groq</summary>

<table>
  <tr>
    <td width="480"><img src="./apps/desktop-nsh/assets/llm-icons/302ai.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="302.AI"> <a href="https://302ai.cn/">302.AI</a></td>
    <td width="480"><img src="./apps/desktop-nsh/assets/llm-icons/aiapi-network.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="AI API (aiapi.network)"> <a href="https://aiapi.network">AI API (aiapi.network)</a></td>
  </tr>
  <tr>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/aistupidlevel.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="AI Stupid Level"> <a href="https://aistupidlevel.info/">AI Stupid Level</a></td>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/aigrow.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="AIGROW"> <a href="https://aigrow.gg/ai-api">AIGROW</a></td>
  </tr>
  <tr>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/aihubmix.png#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="AIHubMix"> <a href="https://aihubmix.com/">AIHubMix</a></td>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/ainestra.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="Ainestra Cloud"> <a href="https://ainestracloud.com">Ainestra Cloud</a></td>
  </tr>
  <tr>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/airub.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="airub"> <a href="https://airub.ru">airub</a></td>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/amuxai.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="Amux AI"> <a href="https://amux.ai">Amux AI</a></td>
  </tr>
  <tr>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/apistore.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="API Store"> <a href="https://apistore.cloud/">API Store</a></td>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/assetfeed.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="AssetFeed"> <a href="https://assetfeed.com">AssetFeed</a></td>
  </tr>
  <tr>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/astraflow.png#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="Astraflow"> <a href="https://astraflow.ucloud.cn/">Astraflow</a></td>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/atlara.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="Atlara"> <a href="https://atlara.ai">Atlara</a></td>
  </tr>
  <tr>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/aws-bedrock.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="AWS Bedrock"> <a href="https://aws.amazon.com/bedrock/">AWS Bedrock</a></td>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/azure-color.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="Azure OpenAI"> <a href="https://azure.microsoft.com/en-us/products/ai-services/openai-service">Azure OpenAI</a></td>
  </tr>
  <tr>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/beatapi.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="BeatAPI"> <a href="https://beatapi.io">BeatAPI</a></td>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/bf16.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="bf16.ai"> <a href="https://bf16.ai">bf16.ai</a></td>
  </tr>
  <tr>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/brocoding.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="Brocoding"> <a href="https://brocod.ing">Brocoding</a></td>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/bullmodel.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="BullModel"> <a href="https://www.bullmodel.com">BullModel</a></td>
  </tr>
  <tr>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/burncloud-color.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="BurnCloud"> <a href="https://www.burncloud.com/">BurnCloud</a></td>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/cheapaimodel.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="cheapaimodel"> <a href="https://cheapaimodel.ai/?utm_source=deepchat">cheapaimodel</a></td>
  </tr>
  <tr>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/cherryin-color.png#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="CherryIn"> <a href="https://open.cherryin.ai/console">CherryIn</a></td>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/cloudgpu.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="CloudGPU"> <a href="https://cloudgpu.app/?utm_source=deepchat">CloudGPU</a></td>
  </tr>
  <tr>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/cysuo.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="Cysuo"> <a href="https://cysuo.com">Cysuo</a></td>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/alibabacloud-color.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="DashScope"> <a href="https://www.aliyun.com/product/bailian">DashScope</a></td>
  </tr>
  <tr>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/dory2-metal.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="dory2-metal"> <a href="https://github.com/maralski/dory2-metal">dory2-metal</a></td>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/doubao-color.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="Doubao"> <a href="https://console.volcengine.com/ark/">Doubao</a></td>
  </tr>
  <tr>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/droprouter.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="DropRouter"> <a href="https://droprouter.com">DropRouter</a></td>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/fireworks-color.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="Fireworks"> <a href="https://fireworks.ai/">Fireworks</a></td>
  </tr>
  <tr>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/fluence.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="Fluence"> <a href="https://inference.fluence.cloud">Fluence</a></td>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/genmagic.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="GenMagic"> <a href="https://genmagic.co">GenMagic</a></td>
  </tr>
  <tr>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/github.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="GitHub Copilot"> <a href="https://github.com/features/copilot">GitHub Copilot</a></td>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/github.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="GitHub Models"> <a href="https://github.com/marketplace/models">GitHub Models</a></td>
  </tr>
  <tr>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/groq.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="Groq"> <a href="https://groq.com/">Groq</a></td>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/gutsverse.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="Guts Verse"> <a href="https://gutsverse.com">Guts Verse</a></td>
  </tr>
</table>

</details>

<details>
<summary><strong>H–Q</strong> &ensp; LiteLLM · OpenRouter · Poe</summary>

<table>
  <tr>
    <td width="480"><img src="./apps/desktop-nsh/assets/llm-icons/haryai.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="HaryAI"> <a href="https://haryai.com/en">HaryAI</a></td>
    <td width="480"><img src="./apps/desktop-nsh/assets/llm-icons/heabsy.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="Heabsy"> <a href="https://heabsy.com">Heabsy</a></td>
  </tr>
  <tr>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/hopbase.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="HopBase"> <a href="https://hop-base.com">HopBase</a></td>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/hopscotch.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="Hopscotch"> <a href="https://hopscotchlabs.ai">Hopscotch</a></td>
  </tr>
  <tr>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/hunyuan-color.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="Hunyuan"> <a href="https://cloud.tencent.com/product/hunyuan">Hunyuan</a></td>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/impact-relay.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="Impact Relay"> <a href="https://impact-relay.com">Impact Relay</a></td>
  </tr>
  <tr>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/infer.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="Infer"> <a href="https://infer.flow7.org">Infer</a></td>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/inferencenet.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="Inference.net"> <a href="https://inference.net">Inference.net</a></td>
  </tr>
  <tr>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/jembatanai.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="JembatanAI"> <a href="https://jembatanai.com/en/">JembatanAI</a></td>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/jiekou-color.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="JieKou.AI"> <a href="https://jiekou.ai?utm_source=github_deepchat">JieKou.AI</a></td>
  </tr>
  <tr>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/kunavo.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="Kunavo"> <a href="https://kunavo.com">Kunavo</a></td>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/lazu.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="Lazu"> <a href="https://lazu.ai">Lazu</a></td>
  </tr>
  <tr>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/litellm.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="LiteLLM"> <a href="https://www.litellm.ai/">LiteLLM</a></td>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/llmhub.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="LLM Hub"> <a href="https://www.llmhub.com.cn/">LLM Hub</a></td>
  </tr>
  <tr>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/llmtr.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="LLMTR"> <a href="https://llmtr.com/?utm_source=deepchat">LLMTR</a></td>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/lunomi.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="Lunomi"> <a href="https://lunomi.io">Lunomi</a></td>
  </tr>
  <tr>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/lxmone.svg" width="20" height="20" align="absmiddle" alt="lxmone.xyz"> <a href="https://lxmone.xyz">lxmone.xyz</a></td>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/martllm.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="MartLLM"> <a href="https://martllm.com/?ref=agent:deepchat">MartLLM</a></td>
  </tr>
  <tr>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/hips.svg" width="20" height="20" align="absmiddle" alt="HIPS"> <a href="https://hips.com">HIPS</a></td>
    <td></td>
  </tr>
  <tr>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/minimax-color.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="MiniMax"> <a href="https://platform.minimaxi.com/">MiniMax</a></td>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/modelscope-color.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="ModelScope"> <a href="https://modelscope.cn/">ModelScope</a></td>
  </tr>
  <tr>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/morse.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="Morse"> <a href="https://trymorse.ai/inference">Morse</a></td>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/newapi.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="New API"> <a href="https://www.newapi.ai/">New API</a></td>
  </tr>
  <tr>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/nodecode.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="Nodecode"> <a href="https://nodecode.ai/cyber">Nodecode</a></td>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/novitaai.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="Novita AI"> <a href="https://novita.ai/">Novita AI</a></td>
  </tr>
  <tr>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/o3-fan.png#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="o3.fan"> <a href="https://o3.fan">o3.fan</a></td>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/oaklm.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="OakLM"> <a href="https://oaklm.com">OakLM</a></td>
  </tr>
  <tr>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/obscurify.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="Obscurify.ai"> <a href="https://obscurify.ai/?utm_source=deepchat">Obscurify.ai</a></td>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/openai.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="OpenAI Responses"> <a href="https://openai.com/">OpenAI Responses</a></td>
  </tr>
  <tr>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/openllm.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="OpenLLM"> <a href="https://www.openllm.sh/">OpenLLM</a></td>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/openrouter.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="OpenRouter"> <a href="https://openrouter.ai/">OpenRouter</a></td>
  </tr>
  <tr>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/opper.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="Opper"> <a href="https://opper.ai/">Opper</a></td>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/orcarouter.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="OrcaRouter"> <a href="https://www.orcarouter.ai/">OrcaRouter</a></td>
  </tr>
  <tr>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/poe-color.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="Poe"> <a href="https://poe.com/">Poe</a></td>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/ppio-color.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="PPIO"> <a href="https://ppinfra.com/">PPIO</a></td>
  </tr>
  <tr>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/qiniu.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="Qiniu"> <a href="https://www.qiniu.com">Qiniu</a></td>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/quicksilverpro.svg" width="20" height="20" align="absmiddle" alt="QuickSilver Pro"> <a href="https://quicksilverpro.io">QuickSilver Pro</a></td>
  </tr>
</table>

</details>

<details>
<summary><strong>R–Z</strong> &ensp; SiliconFlow · Vertex AI · Zhipu</summary>

<table>
    <tr>
    <td width="480"><img src="./apps/desktop-nsh/assets/llm-icons/requesty.png#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="Requesty"> <a href="https://www.requesty.ai/">Requesty</a></td>
    <td width="480"><img src="./apps/desktop-nsh/assets/llm-icons/ruapi.png#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="RuAPI"> <a href="https://www.ruapi.ai/?lng=en&amp;utm_source=deepchat">RuAPI</a></td>
  </tr>
  <tr>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/runcrate.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="Runcrate"> <a href="https://www.runcrate.ai/?utm_source=deepchat">Runcrate</a></td>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/scenepond.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="Scenepond"> <a href="https://open.scenepond.ai">Scenepond</a></td>
  </tr>
  <tr>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/scrokroad.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="Scrokroad"> <a href="https://scrokroad.com">Scrokroad</a></td>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/sidehop.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="Sidehop"> <a href="https://sidehop.com">Sidehop</a></td>
  </tr>
  <tr>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/siliconcloud-color.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="SiliconFlow"> <a href="https://www.siliconflow.cn/">SiliconFlow</a></td>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/spicyapi.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="SpicyAPI"> <a href="https://spicyapi.ai">SpicyAPI</a></td>
  </tr>
  <tr>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/standardcompute.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="Standard Compute"> <a href="https://standardcompute.com/">Standard Compute</a></td>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/stochedge.svg" width="20" height="20" align="absmiddle" alt="StochEdge"> <a href="https://www.stochedge.com">StochEdge</a></td>
  </tr>
  <tr>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/straitly.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="Straitly"> <a href="https://straitly.ai/">Straitly</a></td>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/synap.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="Synap"> <a href="https://synap402.com/">Synap</a></td>
  </tr>
  <tr>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/synthorai.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="Synthorai"> <a href="https://synthorai.io/">Synthorai</a></td>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/teamorouter.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="TeamoRouter"> <a href="https://teamorouter.com/?utm_source=deepchat">TeamoRouter</a></td>
  </tr>
  <tr>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/together-color.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="Together"> <a href="https://www.together.ai/">Together</a></td>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/tokendance.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="TokenDance"> <a href="https://tokendance.space/">TokenDance</a></td>
  </tr>
  <tr>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/tokenflux-color.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="TokenFlux"> <a href="https://tokenflux.ai/">TokenFlux</a></td>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/topxai.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="TopxAI"> <a href="https://api.topxai.xyz">TopxAI</a></td>
  </tr>
  <tr>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/trace-engine.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="Trace Engine"> <a href="https://yourtraceapp.com/engine">Trace Engine</a></td>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/trustedrouter.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="TrustedRouter"> <a href="https://trustedrouter.com/">TrustedRouter</a></td>
  </tr>
  <tr>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/uncensoredlabs.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="UncensoredLabs"> <a href="https://uncensoredlabs.dev">UncensoredLabs</a></td>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/vercel.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="Vercel AI Gateway"> <a href="https://vercel.com/ai">Vercel AI Gateway</a></td>
  </tr>
  <tr>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/vertexai-color.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="Vertex AI"> <a href="https://cloud.google.com/vertex-ai">Vertex AI</a></td>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/voiceai.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="Voice.ai"> <a href="https://voice.ai/">Voice.ai</a></td>
  </tr>
  <tr>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/voight.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="Voight"> <a href="https://voight.xyz">Voight</a></td>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/wally-color.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="Wally"> <a href="https://www.runwally.com/">Wally</a></td>
  </tr>
  <tr>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/wiro.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="Wiro AI"> <a href="https://wiro.ai/">Wiro AI</a></td>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/worldrouter.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="WorldRouter"> <a href="https://www.worldrouter.ai/">WorldRouter</a></td>
  </tr>
  <tr>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/xiaomi.png#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="Xiaomi"> <a href="https://platform.xiaomimimo.com/#/docs/quick-start/first-api-call">Xiaomi</a></td>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/xindu.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="Xindu"> <a href="https://xindu.xyz">Xindu</a></td>
  </tr>
  <tr>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/xiuai.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="XiuAI"> <a href="https://xiu.ai/zh">XiuAI</a></td>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/zenmux-color.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="ZenMux"> <a href="https://zenmux.ai/">ZenMux</a></td>
  </tr>
  <tr>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/zhipu-color.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="Zhipu"> <a href="https://open.bigmodel.cn/">Zhipu</a></td>
    <td></td>
  </tr>
</table>

</details>

### 自定义提供商

你还可以接入任何兼容 OpenAI、Gemini 或 Anthropic API 格式的服务。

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

### 环境准备

本地开发需要安装 [Rust](https://www.rust-lang.org/)、[NSH CLI](https://nsh.dev/) 与 [Biome](https://biomejs.dev/)（`mise.toml` 固定了已验证版本；`cargo xtask` 也可按需下载校验后的 Biome）。Windows 另需 Visual Studio C++ Build Tools；Linux 需 GTK4 / WebKitGTK 6 / libsecret 开发库。开发与构建均无需 Node.js 或 JavaScript 包管理器。

### 开始开发

```bash
nsh run apps/desktop-nsh
```

该命令直接启动 NSH 原生界面（`apps/desktop-nsh`）、进程内 Rust 核心（`native/deepchat-core`）及内置 Dim 代理引擎（`native/dim/`）。正式安装包内置原生运行时与原生 `deepchat` CLI（`native/deepchat-cli`），普通用户无需安装 Rust 或 Node.js。

### 检查与打包

跨平台工程任务统一通过 `cargo xtask <cmd>` 执行（亦可使用 `./scripts/x <cmd>`，Windows 下可使用 `scripts\x.cmd <cmd>` 或 `scripts\x.ps1 <cmd>`）：

```bash
# 运行完整验证门禁（依赖边界、文案、图标、格式化、静态检查、nsh check 与测试）
cargo xtask ci

# 为当前平台打包
cargo xtask package

# 指定平台与架构打包
cargo xtask package --target macos --arch arm64
cargo xtask package --target windows --arch x64
cargo xtask package --target linux --arch x64 --format appimage
```

贡献者设置和验证流程请参阅[贡献指南](./CONTRIBUTING.zh.md)。

## 👥 社区与贡献

DeepChat是一个活跃的开源社区项目，我们欢迎各种形式的贡献：

- 🐛 [报告问题](https://github.com/ThinkInAIXYZ/deepchat/issues)
- 💡 [提交功能建议](https://github.com/ThinkInAIXYZ/deepchat/issues)
- 🔧 [提交代码改进](https://github.com/ThinkInAIXYZ/deepchat/pulls)
- 📚 [完善文档](https://github.com/ThinkInAIXYZ/deepchat/wiki)
- 🌍 [帮助翻译](https://github.com/ThinkInAIXYZ/deepchat/tree/main/apps/desktop-nsh/i18n)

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

- [NSH](https://nsh.dev/)
- [Rust](https://www.rust-lang.org/)
- [Dim](https://github.com/arcships/dim)
- [Biome](https://biomejs.dev/)
- [Bub](https://github.com/bubbuild/bub)，其 tape model 启发了 DeepChat 的 session tape 设计。如果你对底层 tape 架构感兴趣，推荐访问 [tape.systems](https://tape.systems/)。

## 📃 许可证

[LICENSE](./LICENSE)
