# Settings pages

These screenshots show the English settings window at 1280 × 900 in light mode. Each link opens the original image. Data comes from a fresh local profile. The MCP Market shows the error displayed when its catalog cannot be reached.

## Navigation and appearance

![Navigation and appearance](overview-navigation.webp)

- [Settings Overview](overview.webp)
- [Settings search results](overview-search.webp)
- [Sidebar search · Providers](sidebar-search.webp)
- [Common Settings](general.webp)
- [Display](appearance.webp)
- [Shortcuts](shortcuts.webp)
- [Usage dashboard](usage-dashboard.webp)

## Model providers

![Model providers](overview-providers.webp)

- [Providers](providers.webp)
- [Add a custom provider](provider-add.webp)
- [Provider · AWS Bedrock](provider-aws-bedrock.webp)
- [Provider catalog](provider-catalog.webp)
- [Provider · Ollama](provider-ollama.webp)
- [Provider · Google Vertex AI](provider-vertex.webp)

## Environments and agents

![Environments and agents](overview-agents.webp)

- [Environments](environments.webp) (local machine path masked)
- [Archived environments](environments-archived.webp)
- [DeepChat Agents](deepchat-agents.webp)
- [Create a DeepChat agent](agent-create.webp)
- [ACP Agents](acp.webp)
- [ACP · Manual agent](acp-manual-agent.webp) — ACP is enabled. The saved manual agent is disabled.
- [Edit a manual ACP agent](acp-manual-editor.webp) — The saved agent uses the local no-op command `/usr/bin/true`.
- [ACP · Shared MCP servers](acp-shared-mcp.webp) — The disabled `project-notes` stdio server is selected for sharing.
- [ACP · Registry catalog](acp-registry.webp) — The catalog comes from the registry snapshot bundled with this build.

## Tools and automations

![Tools and automations](overview-tools.webp)

- [MCP Settings](mcp.webp)
- [MCP Market · Offline](mcp-market.webp)
- [OCR (Text Recognition)](ocr.webp)
- [Toolchains](toolchains.webp) (local machine path masked)
- [Hooks](hooks.webp)
- [Scheduled](scheduled-tasks.webp)
- [Create a scheduled task](schedule-editor.webp)
- [Plugins](plugins.webp)
- [Saved scheduled task](schedule-detail.webp) — A saved weekly task with scheduling turned off.

## Remote channels

![Remote channels](overview-remote.webp)

- [Remote · Telegram](remote.webp)
- [Remote · Discord](remote-discord.webp)
- [Remote · Feishu](remote-feishu.webp)
- [Remote · QQ Bot](remote-qqbot.webp)
- [Remote · Weixin iLink](remote-weixin-ilink.webp)

## Knowledge and memory

![Knowledge and memory](overview-knowledge.webp)

- [Knowledge Base](knowledge-base.webp)
- [Prompts](prompts.webp)
- [Memory](memory.webp)
- [Memory configuration](memory-configuration.webp)
- [Memory · Diagnostics](memory-diagnostics.webp)
- [Memory · Directives](memory-directives.webp)
- [Memory · Persona](memory-persona.webp) — Persona evolution is enabled for the local Field Notes agent. Its version history is empty.
- [Built-in knowledge base · Files](knowledge-files.webp) — An empty local database opened with the bundled DuckDB vector extension. No embeddings were requested.

## Data and application

![Data and application](overview-system.webp)

- [Data](data.webp) (local machine path masked)
- [Data sync · S3-compatible storage](sync-custom.webp)
- [Data sync · Cloudflare R2](sync-r2.webp)
- [Data sync · Tunnel sync](sync-tunnel.webp)
- [About](about.webp)

## Route coverage

The settings router registers 21 routes in this macOS release build. `/dashboard` redirects to the usage section of Overview. The gallery shows its scrolled dashboard view. `/debug` is registered in development builds. The conditional screens above use local fixtures. The installed-agent detail page requires a registry agent installation. This profile contains only a manual ACP agent.

The remote channels and data-sync forms use empty credentials. The screenshots show the configuration controls before a connection or transfer is started.
