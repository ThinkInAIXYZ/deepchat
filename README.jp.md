<p align='center'>
<img src='./build/icon.png' width="150" height="150" alt="DeepChat AI アシスタントアイコン" />
</p>

<h1 align="center">DeepChat - オープンソースのローカルファーストAgentデスクトップクライアント</h1>

<p align="center">DeepChatは、豊富なAgent機能を備えたオープンソースのローカルファーストAgentデスクトップクライアントです。Tape.systemsの哲学に基づいて設計され、MCP、Skills、ACP、メッセージアプリ向けのリモートコントロールをサポートします。</p>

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

## 📑 目次

- [📑 目次](#-目次)
- [🚀 プロジェクト紹介](#-プロジェクト紹介)
- [💡 なぜDeepChatを選ぶのか](#-なぜdeepchatを選ぶのか)
- [📦 クイックスタート](#-クイックスタート)
  - [ダウンロードとインストール](#ダウンロードとインストール)
  - [モデルの設定](#モデルの設定)
  - [会話を開始](#会話を開始)
- [🔥 主な機能](#-主な機能)
- [📼 Tape と Trace](#-tape-と-trace)
- [🧠 Skills サポート](#-skills-サポート)
- [🧩 ACP 連携（Agent Client Protocol）](#-acp-連携agent-client-protocol)
- [📡 リモートコントロール](#-リモートコントロール)
- [🤖 サポートされているモデルプロバイダー](#-サポートされているモデルプロバイダー)
  - [カスタムプロバイダー](#カスタムプロバイダー)
- [🔍 ユースケース](#-ユースケース)
- [💻 開発ガイド](#-開発ガイド)
  - [前提条件](#前提条件)
  - [開発を開始](#開発を開始)
  - [検証とパッケージング](#検証とパッケージング)
- [👥 コミュニティと貢献](#-コミュニティと貢献)
- [⭐ スター履歴](#-スター履歴)
- [👨‍💻 貢献者](#-貢献者)
- [📃 ライセンス](#-ライセンス)

## 🚀 プロジェクト紹介

DeepChatは、モデル・ツール・Skills・エージェントランタイム・Tape・長時間セッションを1つのデスクトップアプリに統合する、強力なオープンソースのローカルファーストAgentデスクトップクライアントです。OpenAI、Gemini、AnthropicなどのクラウドAPIや、ローカルにデプロイされたOllamaモデルを使用する場合でも、DeepChatはスムーズなユーザー体験を提供します。

DeepChatのセッションとAgentプロセスはTape.systemsの哲学に基づいています。プロセスを残すことで、コンテキスト、ツール呼び出し、リクエスト、結果を復元・追跡・検査できます。さらに、優れたMCPサポート、インストール可能なSkills、ACP Agent連携、Telegram、Feishu/Lark、QQBot、Discord、WeChat iLinkなどのIMツールからのリモートコントロールを提供します。

<table align="center">
  <tr>
    <td align="center" style="padding: 10px;">
      <img src='./assets/screenshots/main-light.png' alt="DeepChat ライトモードのメイン画面" width="400"/>
      <br/>
    </td>
    <td align="center" style="padding: 10px;">
      <img src='./assets/screenshots/main-dark.png' alt="DeepChat ダークモードのメイン画面" width="400"/>
      <br/>
    </td>
  </tr>
</table>

## 💡 なぜDeepChatを選ぶのか

他のAIツールと比較して、DeepChatは以下のようなユニークな利点を提供します：

- **ローカルファーストAgentデスクトップクライアント**: DeepChat Agent、ACP Agent、リモート対応Botを1つのローカルアプリで実行できます
- **Tape.systemsの哲学**: 復元可能なセッション履歴を保持し、リクエストコンテキストとtoken予算を検査できます
- **持ち運べるSkills**: 会話ごとにSkillsをインストール、インポート、エクスポート、有効化し、コードレビュー、文書、フロントエンド、Office/PDFなどに対応できます
- **ネイティブACP連携**: ACP互換のコーディング/タスクエージェントを「モデル」と同じ入口から使用できます
- **優れたMCPサポート**: Resources、Prompts、Tools、複数Transport、inMemoryサービス、ワンクリックインストールに対応します
- **リモート対応ワークフロー**: Telegram、Feishu/Lark、QQBot、Discord、WeChat iLink からDeepChatセッションを操作できます
- **統一されたマルチモデル管理**: 主要なクラウドLLMとローカルOllamaモデルを1つのアプリで扱えます
- **プライバシー重視**: ローカルデータストレージとネットワークプロキシのサポートにより、情報漏洩のリスクを軽減します
- **ビジネスフレンドリー**: Apache License 2.0の下でオープンソース化され、商用・個人利用の両方に適しています

## 📦 クイックスタート

### ダウンロードとインストール

以下のいずれかの方法で DeepChat をインストールできます：

**方法1：GitHub Releases**

[GitHub Releases](https://github.com/ThinkInAIXYZ/deepchat/releases)ページからお使いのシステム用の最新バージョンをダウンロードしてください：

- Windows: `.exe`インストールファイル
- macOS 14+: `.dmg`インストールファイル
- Linux: `.AppImage`または`.deb`インストールファイル

**方法2：公式ウェブサイト**

[公式ウェブサイト](https://deepchatai.cn/#/download)からダウンロードできます。

**方法3：Homebrew（macOS のみ）**

macOS ユーザーは Homebrew を使用してインストールできます：

```bash
brew install --cask deepchat
```

### モデルの設定

1. DeepChatアプリケーションを起動
2. 設定アイコンをクリック
3. "モデルプロバイダー"タブを選択
4. APIキーを追加するか、ローカルOllamaを設定

### 会話を開始

1. "+"ボタンをクリックして新しい会話を作成
2. 使用したいモデルを選択
3. AIアシスタントとの対話を開始

## 🔥 主な機能

- 🤖 **ローカルファーストAgentデスクトップクライアント**
  - DeepChat、ACP、リモート対応エージェントを1つのモデル選択に近い入口から選択
  - プロジェクトフォルダー、権限モード、ツール出力、復元可能なコンテキストを備えた長時間セッションに対応
- 📼 **Tape と Trace**
  - Session Tapeが構造化された作業履歴を記録し、復元、再開、将来のAgent memoryフローを支えます
  - Traceプレビューでリクエスト番号、プロバイダー/モデル情報、Tape view manifest、含まれるエントリー、token予算を確認できます
- 🧠 **Skills**
  - フォルダー、ZIPファイル、URLからSkillsをインストール可能
  - 会話ごとにSkillsを有効化し、タスク専用の手順、参考資料、任意のスクリプトを読み込み可能
  - Claude Code、Codex、Cursor、Windsurf、GitHub Copilotなどの互換ツールとインポート/エクスポート可能
- 🤝 **ACP（Agent Client Protocol）エージェント連携**
  - ACP互換エージェント（内蔵/カスタムコマンド）を「モデル」として選択可能
  - エージェントが提供する場合、ACP Workspace UI で構造化プラン、ツール呼び出し、ターミナル出力を表示
- 📡 **リモートコントロール**
  - Telegram、Feishu/Lark、QQBot、Discord、WeChat iLink からDeepChatセッションを操作可能
  - リモートエンドポイントをセッションに紐づけ、モデル切り替え、保留中の操作対応、生成停止、デスクトップ表示を実行可能
- 🌐 **複数のクラウドLLMプロバイダーサポート**: DeepSeek、OpenAI、Moonshot/Kimi、Grok、Gemini、Anthropicなど
- 🏠 **ローカルモデルデプロイメントサポート**:
  - 包括的な管理機能を備えた統合Ollama
  - コマンドライン操作なしでOllamaモデルのダウンロード、デプロイメント、実行を制御・管理
- 🚀 **豊富で使いやすいチャット機能**
  - ネイティブ構文ハイライト付きコードブロックを含む完全なMarkdownレンダリング
  - マルチウィンドウ + マルチタブアーキテクチャで、あらゆる次元でマルチセッション並列動作をサポート。ブラウザのように大規模モデルを使用し、ノンブロッキング体験により優れた効率を実現
  - 多様な結果表示のためのアーティファクトレンダリングをサポート
  - メッセージは複数のバリエーションを生成するためのリトライをサポート。会話は自由にフォーク可能で、常に適切な思考の流れを確保
  - 画像、Mermaidダイアグラム、その他のマルチモーダルコンテンツのレンダリングをサポート。GPT-4o、Gemini、Grokのテキストから画像生成機能をサポート
  - 検索結果などの外部情報ソースをコンテンツ内でハイライト表示
- 🔍 **強力な検索強化機能**
  - Bocha Search、Brave Searchなどの主要な検索APIを統合し、モデルが検索のタイミングを賢く判断
  - ユーザーのウェブブラウジングをシミュレートすることで、Google、Bing、Baidu、Sogou公式アカウント検索などの主要検索エンジンをサポート
  - あらゆる検索エンジンの読み取りをサポート。検索アシスタントモデルを設定するだけで、内部ネットワーク、APIなしのエンジン、垂直ドメイン検索エンジンなど、様々な情報ソースをモデルに接続可能
- 🔧 **優れたMCP（Model Context Protocol）サポート**
  - Resources / Prompts / Tools の三大コア機能をサポート
  - StreamableHTTP、SSE、StdioなどのTransportに対応
  - npx/node系サービス向けの公式Node.jsツールチェーンを、必要なときに設定からインストール可能
  - コード実行、Web情報取得、ファイル操作などのinMemoryサービスに対応
  - ツール呼び出し、パラメータ、戻り値を見やすくデバッグ可能
  - DeepLinkによるMCPサービスのワンクリックインストールに対応
- 💻 **マルチプラットフォームサポート**: Windows、macOS、Linux
- 🎨 **美しく使いやすいインターフェース**、ユーザー志向の設計、丁寧なライト/ダークモードテーマ
- 🔗 **豊富なDeepLinkサポート**: リンクを通じて会話を開始し、他のアプリケーションとシームレスに統合。MCPサービスのワンクリックインストールにも対応
- 🚑 **セキュリティ重視の設計**: チャットデータと設定データに暗号化インターフェースとコード難読化機能を備える
- 🛡️ **プライバシー保護**: スクリーン投影の非表示、ネットワークプロキシなどのプライバシー保護方法をサポートし、情報漏洩のリスクを軽減
- 💰 **ビジネスフレンドリー**:
  - オープンソースを採用し、Apache License 2.0ライセンスに基づく、企業利用も安心
  - 企業統合では最小限の設定コード変更のみで予約された暗号化難読化セキュリティ機能を使用可能
  - コード構造が明確で、モデルプロバイダーもMCPサービスも高度に分離されており、最小コストで自由にカスタマイズ可能
  - NSH ネイティブデスクトップシェル、プロセス内 Rust コア、組み込み Dim エージェントハーネスによりデータ処理と UI を明確に分離し、ブラウザエンジンや Node.js ランタイムを同梱しない高速で軽快なネイティブパフォーマンスを実現

## 📼 Tape と Trace

DeepChatのSession TapeはTape.systemsの哲学を継承し、エージェント作業を復元可能かつ検査可能にします。Traceプレビューでは、リクエスト番号、プロバイダー/モデル情報、Tape view manifest、含まれる/除外されるコンテキストエントリー、token予算を確認でき、長時間セッションのデバッグと再開が容易になります。

## 🧠 Skills サポート

DeepChat Skills は標準の Agent Skills 仕様と互換性のある設計です。Skillにはタスク手順、参考資料、アセット、任意のスクリプトを含めることができ、有効化するとDeepChatがその分野の専門アシスタントのように振る舞えます。

Skillsはフォルダー、ZIPファイル、URLからインストールできます。Claude Code、Codex、Cursor、Windsurf、GitHub Copilot、Kiro、Antigravity、OpenCode、Goose、Kilo Code などの互換ツールとのインポート/エクスポートにも対応します。

組み込みSkillsは、アルゴリズムアート、コードレビュー、DeepChat CLI、DeepChat設定、ドキュメント共同作成、DOCX、フロントエンド設計、git commitメッセージ、インフォグラフィック構文、MCP構築、メモリ管理、PDF、PPTX、Skill作成、XLSXワークフローをカバーします。

クイックスタート：

1. **設定 → Skills** を開く
2. Skillをインストールまたはインポートする
3. 必要な会話でそのSkillを有効化する

## 🧩 ACP 連携（Agent Client Protocol）

DeepChatは [Agent Client Protocol（ACP）](https://agentclientprotocol.com) を内蔵しており、外部のエージェントランタイムをDeepChatにネイティブに統合できます。有効化すると、ACPエージェントはモデルセレクターに「モデル」として表示され、DeepChat内でコーディング/タスク系エージェントをWorkspace UIと一緒に利用できます。

クイックスタート：

1. **設定 → ACPエージェント** でACPを有効化
2. 内蔵ACPエージェントを有効化するか、ACP互換コマンドを追加
3. モデルセレクターでACPエージェントを選択してセッションを開始

ACP互換のエージェント/クライアント一覧：https://agentclientprotocol.com/overview/clients

## 📡 リモートコントロール

DeepChatはメッセージアプリからリモート操作できるため、デスクトップから離れていても同じセッションを継続できます。設定は **設定 → Remote** から行います。

対応チャンネルは Telegram、Feishu/Lark、QQBot、Discord、WeChat iLink です。リモートエンドポイントは1つのDeepChatセッションに紐づけられ、リモートチャットから新規セッション作成、最近のセッション一覧と切り替え、生成停止、現在のセッションをデスクトップで開く、保留中の質問や権限リクエストへの回答、モデル切り替え、実行状態の確認ができます。

主なコマンドは `/start`、`/help`、`/pair`、`/new`、`/sessions`、`/use`、`/stop`、`/open`、`/pending`、`/model`、`/status` です。

## 🤖 サポートされているモデルプロバイダー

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

**その他のプロバイダー**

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

### カスタムプロバイダー

OpenAI、Gemini、Anthropic のいずれかの API 形式に対応するサービスも追加できます。

## 🔍 ユースケース

DeepChatは様々なAIアプリケーションシナリオに適しています：

- **日常アシスタント**: 質問への回答、提案の提供、文章作成の支援
- **開発支援**: コード生成、デバッグ、技術的問題の解決
- **学習ツール**: 概念の説明、知識の探求、学習ガイダンス
- **コンテンツ作成**: コピーライティング、クリエイティブなインスピレーション、コンテンツの最適化
- **データ分析**: データの解釈、チャート生成、レポート作成

## 💻 開発ガイド

[貢献ガイドライン](./CONTRIBUTING.md)をお読みください。

WindowsとLinuxはGitHub Actionによってパッケージングされます。
Mac関連の署名とパッケージングについては、[Mac リリースガイド](https://github.com/ThinkInAIXYZ/deepchat/wiki/Mac-Release-Guide)を参照してください。

### 前提条件

開発には [Rust](https://www.rust-lang.org/)、[NSH CLI](https://nsh.dev/)、[Biome](https://biomejs.dev/) が必要です（推奨バージョンは `mise.toml` で固定されており、`cargo xtask` は必要に応じてピン留めされた Biome を自動取得します）。Windows では Visual Studio C++ Build Tools、Linux では GTK4 / WebKitGTK 6 / libsecret 開発ライブラリも必要です。Node.js や JavaScript パッケージマネージャーは不要です。

### 開発を開始

```bash
nsh run apps/desktop-nsh
```

NSH デスクトップ UI（`apps/desktop-nsh`）とプロセス内 Rust コア（`native/deepchat-core`）、組み込み Dim エージェントハーネス（`native/dim/`）を直接起動します。配布アプリにはネイティブランタイムとネイティブ `deepchat` CLI（`native/deepchat-cli`）が同梱され、エンドユーザーに Rust や Node.js は不要です。

### 検証とパッケージング

クロスプラットフォームのビルド・検証タスクは `cargo xtask <cmd>`（または macOS/Linux の `./scripts/x <cmd>`、Windows の `scripts\x.cmd <cmd>` / `scripts\x.ps1 <cmd>`）で統一されています：

```bash
# フル検証ゲート（境界チェック、ロケール、アイコン、フォーマット、Lint、nsh check、テスト）
cargo xtask ci

# 現在のプラットフォーム向けにパッケージング
cargo xtask package

# プラットフォームとアーキテクチャを指定
cargo xtask package --target macos --arch arm64
cargo xtask package --target windows --arch x64
cargo xtask package --target linux --arch x64 --format appimage
```

コントリビューター向けのセットアップと検証については[コントリビューションガイド](./CONTRIBUTING.md)を参照してください。

## 👥 コミュニティと貢献

DeepChatはアクティブなオープンソースコミュニティプロジェクトであり、様々な形での貢献を歓迎します：

- 🐛 [問題を報告する](https://github.com/ThinkInAIXYZ/deepchat/issues)
- 💡 [機能の提案を提出する](https://github.com/ThinkInAIXYZ/deepchat/issues)
- 🔧 [コードの改善を提出する](https://github.com/ThinkInAIXYZ/deepchat/pulls)
- 📚 [ドキュメントを改善する](https://github.com/ThinkInAIXYZ/deepchat/wiki)
- 🌍 [翻訳を手伝う](https://github.com/ThinkInAIXYZ/deepchat/tree/main/apps/desktop-nsh/i18n)

プロジェクトへの参加方法について詳しく知るには、[貢献ガイドライン](./CONTRIBUTING.md)をご確認ください。

## ⭐ スター履歴

[![Star History Chart](https://star-history.dera.page/svg?repos=ThinkInAIXYZ/deepchat&type=Timeline)](https://star-history.dera.page/#ThinkInAIXYZ/deepchat&Timeline)

## 👨‍💻 貢献者

deepchatへの貢献をご検討いただきありがとうございます！貢献ガイドは[貢献ガイドライン](./CONTRIBUTING.md)でご確認いただけます。

<a href="https://openomy.com/thinkinaixyz/deepchat" target="_blank" style="display: block; width: 100%;" align="center">
  <img src="https://openomy.com/svg?repo=thinkinaixyz/deepchat&chart=bubble&latestMonth=3" target="_blank" alt="Contribution Leaderboard" style="display: block; width: 100%;" />
</a>

## 🙏🏻 謝辞

このプロジェクトは、以下の素晴らしいライブラリとプロジェクトの支援により構築されています：

- [NSH](https://nsh.dev/)
- [Rust](https://www.rust-lang.org/)
- [Dim](https://github.com/arcships/dim)
- [Biome](https://biomejs.dev/)
- [Bub](https://github.com/bubbuild/bub)。その tape model は DeepChat の session tape 設計に着想を与えました。基盤となる tape アーキテクチャに関心がある方は [tape.systems](https://tape.systems/) をご覧ください。

## 📃 ライセンス

[LICENSE](./LICENSE)
