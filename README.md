<p align='center'>
<img src='./build/icon.png' width="150" height="150" alt="DeepChat AI Assistant Icon" />
</p>

<h1 align="center">DeepChat - Open-Source Local-First AI Agent Desktop Client</h1>

<p align="center">DeepChat is an open-source, local-first AI agent desktop client with rich agent capabilities, designed around the Tape.systems philosophy, with support for MCP, Skills, ACP, and remote control integrations for messaging apps.</p>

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

## 📑 Table of Contents

- [📑 Table of Contents](#-table-of-contents)
- [🚀 Project Introduction](#-project-introduction)
- [💡 Why Choose DeepChat](#-why-choose-deepchat)
- [📦 Quick Start](#-quick-start)
  - [Download and Install](#download-and-install)
  - [Configure Models](#configure-models)
  - [Start Conversations](#start-conversations)
- [🔥 Main Features](#-main-features)
- [📼 Tape & Trace](#-tape--trace)
- [🧠 Skills Support](#-skills-support)
- [🧩 ACP Integration (Agent Client Protocol)](#-acp-integration-agent-client-protocol)
- [📡 Remote Control](#-remote-control)
- [🤖 Supported Model Providers](#-supported-model-providers)
  - [Custom providers](#custom-providers)
- [🔍 Use Cases](#-use-cases)
- [💻 Development Guide](#-development-guide)
  - [Prerequisites](#prerequisites)
  - [Start Development](#start-development)
  - [Checks \& Packaging](#checks--packaging)
- [👥 Community \& Contribution](#-community--contribution)
- [⭐ Star History](#-star-history)
- [👨‍💻 Contributors](#-contributors)
- [📃 License](#-license)

## 🚀 Project Introduction

DeepChat is a powerful open-source, local-first AI agent desktop client that brings together models, tools, Skills, agent runtimes, Tape, and long-running sessions in one desktop app. Whether you're using cloud APIs like OpenAI, Gemini, Anthropic, or locally deployed Ollama models, DeepChat delivers a smooth user experience.

DeepChat's sessions and agent processes follow the Tape.systems philosophy: keep the process, so context, tool calls, requests, and results stay recoverable, traceable, and inspectable. It also provides strong MCP support, installable Skills, ACP agent integration, and remote control for Telegram, Feishu/Lark, QQBot, Discord, WeChat iLink, and other messaging workflows.

<table align="center">
  <tr>
    <td align="center" style="padding: 10px;">
      <img src='./assets/screenshots/main-light.png' alt="DeepChat main interface in light mode" width="400"/>
      <br/>
    </td>
    <td align="center" style="padding: 10px;">
      <img src='./assets/screenshots/main-dark.png' alt="DeepChat main interface in dark mode" width="400"/>
      <br/>
    </td>
  </tr>
</table>

## 💡 Why Choose DeepChat

Compared to other AI tools, DeepChat offers the following unique advantages:

- **Local-First Agent Desktop Client**: Run DeepChat agents, ACP agents, and remote-ready bots in one local app
- **Tape.systems Philosophy**: Preserve recoverable session history, trace request context, and inspect token budgets when agent work gets complex
- **Skills That Travel**: Install, import, export, and enable reusable Skills per conversation for code review, documents, frontend work, Office/PDF tasks, and more
- **Native ACP Integration**: Run ACP-compatible coding and task agents as first-class entries in the model selector
- **Strong MCP Support**: Support Resources, Prompts, Tools, multiple transports, inMemory services, and one-click installation
- **Remote-Ready Workflows**: Control DeepChat sessions from Telegram, Feishu/Lark, QQBot, Discord, and WeChat iLink
- **Unified Multi-Model Management**: One application supports mainstream cloud LLMs and local Ollama models, eliminating the need to switch between multiple apps
- **Privacy-Focused**: Local data storage and network proxy support reduce the risk of information leakage
- **Business-Friendly**: Embraces open source under the Apache License 2.0, suitable for both commercial and personal use

## 📦 Quick Start

### Download and Install

You can install DeepChat using one of the following methods:

**Option 1: GitHub Releases**

Download the latest version for your system from the [GitHub Releases](https://github.com/ThinkInAIXYZ/deepchat/releases) page:

- Windows: `.exe` installation file
- macOS 14+: `.dmg` installation file
- Linux: `.AppImage` or `.deb` installation file

On Linux, bundled Light OCR on amd64 and arm64 requires glibc 2.38 and libstdc++ with `GLIBCXX_3.4.32`. S3-compatible cloud backup on amd64 also requires glibc 2.38.

**Option 2: Official Website**

Download from the [official website](https://deepchatai.cn/#/download).

**Option 3: Homebrew (macOS only)**

For macOS users, you can install DeepChat using Homebrew:

```bash
brew install --cask deepchat
```

### Configure Models

1. Launch the DeepChat application
2. Click the settings icon
3. Select the "Model Providers" tab
4. Add your API keys or configure local Ollama

### Start Conversations

1. Click the "+" button to create a new conversation
2. Select the model you want to use
3. Start communicating with your AI assistant

## 🔥 Main Features

- 🤖 **Local-First Agent Desktop Client**
  - Select DeepChat, ACP, and remote-capable agents from one model-like entry point
  - Run long-lived sessions with project folders, permission modes, tool output, and resumable context
- 📼 **Tape & Trace**
  - Session Tape records structured work history for recovery, resume, and future agent memory flows
  - Trace previews show request sequences, provider/model metadata, Tape view manifests, included entries, and token budgets
- 🧠 **Skills**
  - Install Skills from folders, ZIP files, or URLs
  - Enable Skills per conversation so DeepChat can load task-specific instructions, references, and optional scripts
  - Import and export Skills with Claude Code, Codex, Cursor, Windsurf, GitHub Copilot, and other compatible tools
- 🤝 **ACP (Agent Client Protocol) Agent Integration**
  - Run ACP-compatible agents (built-in or custom commands) as selectable “models”
  - ACP workspace UI for structured plans, tool calls, and terminal output when provided by the agent
- 📡 **Remote Control**
  - Control DeepChat sessions from Telegram, Feishu/Lark, QQBot, Discord, and WeChat iLink
  - Bind remote endpoints to sessions, switch models, answer pending interactions, stop runs, and open desktop sessions remotely
- 🌐 **Multiple Cloud LLM Provider Support**: DeepSeek, OpenAI, Moonshot/Kimi, Grok, Gemini, Anthropic, and more
- 🏠 **Local Model Deployment Support**:
  - Integrated Ollama with comprehensive management capabilities
  - Control and manage Ollama model downloads, deployments, and runs without command-line operations
- 🚀 **Rich and Easy-to-Use Chat Capabilities**
  - Complete Markdown rendering with native syntax-highlighted code blocks
  - Multi-window + multi-tab architecture supporting parallel multi-session operations across all dimensions, use large models like using a browser, non-blocking experience brings excellent efficiency
  - Supports Artifacts rendering for diverse result presentation
  - Messages support retry to generate multiple variations; conversations can be forked freely, ensuring there's always a suitable line of thought
  - Supports rendering images, Mermaid diagrams, and other multi-modal content; supports GPT-4o, Gemini, Grok text-to-image capabilities
  - Supports highlighting external information sources like search results within the content
- 🔍 **Robust Search Extension Capabilities**
  - Built-in integration with leading search APIs like Bocha Search and Brave Search, allowing the model to intelligently decide when to search
  - Supports mainstream search engines like Google, Bing, Baidu, and Sogou Official Accounts search by simulating user web browsing, enabling the LLM to read search engines like a human
  - Supports reading any search engine; simply configure a search assistant model to connect various search sources, whether internal networks, API-less engines, or vertical domain search engines, as information sources for the model
- 🔧 **Strong MCP (Model Context Protocol) Support**
  - Full support for Resources / Prompts / Tools
  - Supports StreamableHTTP, SSE, Stdio, and other transports
  - Official Node.js toolchain for npx/node-style services, installed from Settings when needed
  - inMemory services for code execution, web information retrieval, file operations, and other common utilities
  - Clear tool-call display with parameter and return-data debugging
  - DeepLink support for one-click MCP service installation
- 💻 **Multi-Platform Support**: Windows, macOS, Linux
- 🎨 **Beautiful and User-Friendly Interface**, user-oriented design, meticulously themed light and dark modes
- 🔗 **Rich DeepLink Support**: Initiate conversations via links for seamless integration with other applications, including one-click MCP service installation.
- 🚑 **Security-First Design**: Chat data and configuration data have reserved encryption interfaces and code obfuscation capabilities
- 🛡️ **Privacy Protection**: Supports screen projection hiding, network proxies, and other privacy protection methods to reduce the risk of information leakage
- 💰 **Business-Friendly**:
  - Embraces open source, based on the Apache License 2.0 protocol, enterprise use without worry
  - Enterprise integration requires only minimal configuration code changes to use reserved encrypted obfuscation security capabilities
  - Clear code structure, both model providers and MCP services are highly decoupled, can be freely customized with minimal cost
  - Clean native architecture separating UI from the in-process Rust core and embedded Dim agent harness via NSH — no bundled browser engine or Node.js runtime, delivering fast startup and responsive performance

## 📼 Tape & Trace

DeepChat's session Tape follows the Tape.systems philosophy and keeps agent work recoverable and inspectable. Trace previews expose request sequences, provider/model metadata, Tape view manifests, included or excluded entries, and token budgets, making long-running agent sessions easier to debug and resume.

## 🧠 Skills Support

DeepChat Skills are designed to be compatible with the standard Agent Skills specification. A Skill can include task instructions, reference files, assets, and optional scripts, so DeepChat can act more like a domain specialist after it is enabled.

You can install Skills from folders, ZIP files, or URLs, and import/export them with Claude Code, Codex, Cursor, Windsurf, GitHub Copilot, Kiro, Antigravity, OpenCode, Goose, Kilo Code, and other compatible tools.

Built-in Skills cover algorithmic art, code review, DeepChat CLI, DeepChat settings, document collaboration, DOCX, frontend design, git commit messages, infographic syntax, MCP building, memory management, PDF, PPTX, Skill creation, and XLSX workflows.

Quick start:

1. Open **Settings → Skills**
2. Install or import a Skill
3. Enable it in conversations that need that capability

## 🧩 ACP Integration (Agent Client Protocol)

DeepChat has built-in support for [Agent Client Protocol (ACP)](https://agentclientprotocol.com), allowing you to integrate external agent runtimes into DeepChat with a native UI. Once enabled, ACP agents appear as first-class entries in the model selector, so you can use coding agents and task agents directly inside DeepChat.

Quick start:

1. Open **Settings → ACP Agents** and enable ACP
2. Enable a built-in ACP agent or add a custom ACP-compatible command
3. Select the ACP agent in the model selector to start an agent session

To explore the ecosystem of compatible agents and clients, see: https://agentclientprotocol.com/overview/clients

## 📡 Remote Control

DeepChat can be controlled from messaging apps, so you can keep a session running even when you are away from the desktop. Configure remote channels under **Settings → Remote**.

Supported channels include Telegram, Feishu/Lark, QQBot, Discord, and WeChat iLink. Remote endpoints can bind to one DeepChat session, then create new sessions, list and switch recent sessions, stop generation, open the current session on desktop, answer pending questions or permission prompts, switch models, and check runtime status.

Common commands include `/start`, `/help`, `/pair`, `/new`, `/sessions`, `/use`, `/stop`, `/open`, `/pending`, `/model`, and `/status`.

## 🤖 Supported Model Providers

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

**More providers**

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
    <td><img src="./apps/desktop-nsh/assets/llm-icons/xiuai.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="XiuAI"> <a href="https://xiu.ai">XiuAI</a></td>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/zenmux-color.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="ZenMux"> <a href="https://zenmux.ai/">ZenMux</a></td>
  </tr>
  <tr>
    <td><img src="./apps/desktop-nsh/assets/llm-icons/zhipu-color.svg#gh-light-mode-only" width="20" height="20" align="absmiddle" alt="Zhipu"> <a href="https://open.bigmodel.cn/">Zhipu</a></td>
    <td></td>
  </tr>
</table>

</details>

### Custom providers

You can also add any service that supports the OpenAI, Gemini, or Anthropic API format.

## 🔍 Use Cases

DeepChat is suitable for various AI application scenarios:

- **Daily Assistant**: Answering questions, providing suggestions, assisting with writing and creation
- **Development Aid**: Code generation, debugging, technical problem solving
- **Learning Tool**: Concept explanation, knowledge exploration, learning guidance
- **Content Creation**: Copywriting, creative inspiration, content optimization
- **Data Analysis**: Data interpretation, chart generation, report writing

## 💻 Development Guide

Please read the [Contribution Guidelines](./CONTRIBUTING.md)

Windows and Linux are packaged by GitHub Action.
For Mac-related signing and packaging, please refer to the [Mac Release Guide](https://github.com/ThinkInAIXYZ/deepchat/wiki/Mac-Release-Guide).

### Prerequisites

Development requires [Rust](https://www.rust-lang.org/), [NSH CLI](https://nsh.dev/), and
[Biome](https://biomejs.dev/) (`mise.toml` pins known-good versions; `cargo xtask` can also
download pinned Biome on demand). Windows also needs Visual Studio C++ Build Tools; Linux needs
GTK4, WebKitGTK 6, and libsecret development headers. No Node.js or JavaScript package manager is
required.

### Start Development

```bash
nsh run apps/desktop-nsh
```

This launches the NSH desktop UI (`apps/desktop-nsh`) with the in-process Rust core
(`native/deepchat-core`) and vendored Dim agent harness (`native/dim/`). Packaged builds bundle the
native runtime and native `deepchat` CLI (`native/deepchat-cli`); end users do not need Rust or
Node.js.

### Checks & Packaging

Cross-platform automation runs via `cargo xtask <cmd>` directly (or `./scripts/x <cmd>` on
macOS/Linux and `scripts\x.cmd <cmd>` / `scripts\x.ps1 <cmd>` on Windows):

```bash
# Run the full verification gate (boundaries, locales, icons, fmt, lint, nsh check, tests)
cargo xtask ci

# Package for the current host platform
cargo xtask package

# Or target a specific platform/architecture
cargo xtask package --target macos --arch arm64
cargo xtask package --target windows --arch x64
cargo xtask package --target linux --arch x64 --format appimage
```

For contributor setup and validation, see the [Contribution Guidelines](./CONTRIBUTING.md).

## 👥 Community & Contribution

DeepChat is an active open-source community project, and we welcome various forms of contribution:

- 🐛 [Report issues](https://github.com/ThinkInAIXYZ/deepchat/issues)
- 💡 [Submit feature suggestions](https://github.com/ThinkInAIXYZ/deepchat/issues)
- 🔧 [Submit code improvements](https://github.com/ThinkInAIXYZ/deepchat/pulls)
- 📚 [Improve documentation](https://github.com/ThinkInAIXYZ/deepchat/wiki)
- 🌍 [Help with translation](https://github.com/ThinkInAIXYZ/deepchat/tree/main/apps/desktop-nsh/i18n)

Check the [Contribution Guidelines](./CONTRIBUTING.md) to learn more about ways to participate in the project.

## ⭐ Star History

[![Star History Chart](https://star-history.dera.page/svg?repos=ThinkInAIXYZ/deepchat&type=Timeline)](https://star-history.dera.page/#ThinkInAIXYZ/deepchat&Timeline)

## 👨‍💻 Contributors

Thank you for considering contributing to deepchat! The contribution guide can be found in the [Contribution Guidelines](./CONTRIBUTING.md).

<a href="https://openomy.com/thinkinaixyz/deepchat" target="_blank" style="display: block; width: 100%;" align="center">
  <img src="https://openomy.com/svg?repo=thinkinaixyz/deepchat&chart=bubble&latestMonth=3" target="_blank" alt="Contribution Leaderboard" style="display: block; width: 100%;" />
</a>

## 🙏🏻 Thanks

This project is built with the help of these awesome libraries and projects:

- [NSH](https://nsh.dev/)
- [Rust](https://www.rust-lang.org/)
- [Dim](https://github.com/arcships/dim)
- [Biome](https://biomejs.dev/)
- [Bub](https://github.com/bubbuild/bub), whose tape model inspired DeepChat's session tape design. For the underlying tape architecture, visit [tape.systems](https://tape.systems/).

## 📃 License

[LICENSE](./LICENSE)
