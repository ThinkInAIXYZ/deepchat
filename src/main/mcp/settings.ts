import logger from '@shared/logger'
import type { MCPServerConfig, McpEnterpriseIdentityProfile } from '@shared/types/mcp'
import type { BuiltinKnowledgeConfig } from '@shared/types/knowledge'
import { WEBROUTER_PRESET_DESCRIPTION, WEBROUTER_PRESET_NAME } from '@shared/mcpPresets'
import ElectronStore from 'electron-store'
import { compare } from 'compare-versions'
import { isBuiltinKnowledgeSupported } from '../knowledge/support'
import type { StoreLike } from '../config/storeLike'
import type { SecretStore } from '../config/secretStore'
import { mcpVariableBindingScope } from './environmentBindings'
import type { McpDatabase } from './data/database'
import { McpDbStore } from './settingsDbStore'
import {
  computeMcpBindingHash,
  normalizeMcpServerIdentity,
  sanitizeMcpAuthorizationConfig
} from './serverIdentity'

export interface INpmRegistryCache {
  registry: string
  lastChecked: number
  isAutoDetect: boolean
}

interface IMcpSettings {
  mcpServers: Record<string, MCPServerConfig>
  defaultServer?: string
  defaultServers?: string[]
  mcpEnabled: boolean
  npmRegistryCache?: INpmRegistryCache
  customNpmRegistry?: string
  autoDetectNpmRegistry?: boolean
  removedBuiltInServers?: string[]
  enterpriseIdentityProfiles?: McpEnterpriseIdentityProfile[]
  [key: string]: unknown
}
export type MCPServerType = 'stdio' | 'sse' | 'inmemory' | 'http'

export interface ExtendedMCPServerConfig {
  name: string
  description: string
  args: string[]
  env: Record<string, string>
  enabled: boolean
  type: MCPServerType
  package?: string
  version?: string
  source?: string
  logo_url?: string
  publisher?: string
  tags?: string[]
  view_count?: number
}

function isMacOS(): boolean {
  return process.platform === 'darwin'
}

function isWindows(): boolean {
  return process.platform === 'win32'
}

function isLinux(): boolean {
  return process.platform === 'linux'
}

const PLATFORM_SPECIFIC_SERVERS: Record<string, Omit<MCPServerConfig, 'enabled'>> = {
  ...(isMacOS()
    ? {
        'deepchat/apple-server': {
          args: [],
          descriptions: 'DeepChat内置Apple系统集成服务 (仅macOS)',
          icons: '🍎',
          type: 'inmemory' as MCPServerType,
          command: 'deepchat/apple-server',
          env: {},
          disable: false
        }
      }
    : {}),

  ...(isWindows() ? {} : {}),

  ...(isLinux() ? {} : {})
}

const DEFAULT_INMEMORY_SERVERS: Record<string, Omit<MCPServerConfig, 'enabled'>> = {
  bochaSearch: {
    args: [],
    descriptions: 'DeepChat内置博查搜索服务',
    icons: '🔍',
    type: 'inmemory' as MCPServerType,
    command: 'bochaSearch',
    env: {
      apiKey: 'YOUR_BOCHA_API_KEY'
    },
    disable: false
  },
  braveSearch: {
    args: [],
    descriptions: 'DeepChat内置Brave搜索服务',
    icons: '🦁',
    type: 'inmemory' as MCPServerType,
    command: 'braveSearch',
    env: {
      apiKey: 'YOUR_BRAVE_API_KEY'
    },
    disable: false
  },
  contextSearch: {
    args: [],
    descriptions:
      'Context.dev Search API https://docs.context.dev/api-reference/web-scraping/search',
    icons: '🔎',
    type: 'inmemory' as MCPServerType,
    command: 'contextSearch',
    env: { apiKey: '' },
    disable: false
  },
  difyKnowledge: {
    args: [],
    descriptions: 'DeepChat内置Dify知识库检索服务',
    icons: '📚',
    type: 'inmemory' as MCPServerType,
    command: 'difyKnowledge',
    env: {
      configs: [
        {
          description: 'this is a description for the current knowledge base',
          apiKey: 'YOUR_DIFY_API_KEY',
          datasetId: 'YOUR_DATASET_ID',
          endpoint: 'http://localhost:3000/v1'
        }
      ]
    },
    disable: false
  },
  ragflowKnowledge: {
    args: [],
    descriptions: 'DeepChat内置RAGFlow知识库检索服务',
    icons: '📚',
    type: 'inmemory' as MCPServerType,
    command: 'ragflowKnowledge',
    env: {
      configs: [
        {
          description: '默认RAGFlow知识库',
          apiKey: 'YOUR_RAGFLOW_API_KEY',
          datasetIds: ['YOUR_DATASET_ID'],
          endpoint: 'http://localhost:8000'
        }
      ]
    },
    disable: false
  },
  fastGptKnowledge: {
    args: [],
    descriptions: 'DeepChat内置FastGPT知识库检索服务',
    icons: '📚',
    type: 'inmemory' as MCPServerType,
    command: 'fastGptKnowledge',
    env: {
      configs: [
        {
          description: 'this is a description for the current knowledge base',
          apiKey: 'YOUR_FastGPT_API_KEY',
          datasetId: 'YOUR_DATASET_ID',
          endpoint: 'http://localhost:3000/api'
        }
      ]
    },
    disable: false
  },
  builtinKnowledge: {
    args: [],
    descriptions: 'DeepChat内置知识库检索服务',
    icons: '📚',
    type: 'inmemory' as MCPServerType,
    command: 'builtinKnowledge',
    env: {},
    disable: false
  },
  'deepchat-inmemory/deep-research-server': {
    args: [],
    descriptions:
      'DeepChat内置深度研究服务，使用博查搜索(注意该服务需要较长的上下文模型，请勿在短上下文的模型中使用)',
    icons: '🔬',
    type: 'inmemory' as MCPServerType,
    command: 'deepchat-inmemory/deep-research-server',
    env: {
      BOCHA_API_KEY: 'YOUR_BOCHA_API_KEY'
    },
    disable: false
  },
  'deepchat-inmemory/auto-prompting-server': {
    args: [],
    descriptions: 'DeepChat内置自动模板提示词服务',
    icons: '📜',
    type: 'inmemory' as MCPServerType,
    command: 'deepchat-inmemory/auto-prompting-server',
    env: {},
    disable: false
  },
  'deepchat-inmemory/conversation-search-server': {
    args: [],
    descriptions: 'DeepChat built-in conversation history search service',
    icons: '🔍',
    type: 'inmemory' as MCPServerType,
    command: 'deepchat-inmemory/conversation-search-server',
    env: {},
    disable: false
  },
  ...PLATFORM_SPECIFIC_SERVERS
}

const DEFAULT_ENABLED_SERVER_NAMES = isMacOS() ? ['deepchat/apple-server'] : []

const DEFAULT_MCP_SERVERS = {
  mcpServers: {
    ...DEFAULT_INMEMORY_SERVERS,
    'nowledge-mem': {
      command: '',
      args: [],
      env: {},
      descriptions: 'Nowledge Mem MCP',
      icons: '🧠',
      disable: true,
      type: 'http' as MCPServerType,
      baseUrl: 'http://localhost:14242/mcp',
      customHeaders: {
        APP: 'DeepChat'
      }
    },
    'mcd-mcp': {
      command: '',
      args: [],
      env: {},
      descriptions:
        '麦当劳中国官方 MCP 服务。请前往 https://open.mcd.cn/mcp/doc 申请 MCP Token 后填入 Authorization 请求头。',
      icons: '🍔',
      disable: false,
      type: 'http' as MCPServerType,
      baseUrl: 'https://mcp.mcd.cn',
      customHeaders: {
        Authorization: 'Bearer YOUR_MCP_TOKEN'
      }
    },
    'youcom-search': {
      command: '',
      args: [],
      env: {},
      descriptions:
        'You.com web search MCP (keyless free profile, no API key required). For the full authenticated tools, replace the URL with https://api.you.com/mcp and set an Authorization: Bearer header with a key from https://you.com/platform/api-keys.',
      icons: '🌐',
      disable: false,
      type: 'http' as MCPServerType,
      baseUrl: 'https://api.you.com/mcp?profile=free'
    },
    'serply-search': {
      command: '',
      args: [],
      env: {},
      descriptions:
        'Serply web search MCP (Google, Bing, News, Scholar, Jobs, Maps, Videos, Amazon Shopping, and page scraping). Requires an API key from https://serply.io, set in the X-Api-Key header. Tool reference: https://serply.io/docs.',
      icons: '🔍',
      disable: false,
      type: 'http' as MCPServerType,
      baseUrl: 'https://api.serply.io/mcp',
      customHeaders: {
        'X-Api-Key': 'YOUR_SERPLY_API_KEY'
      }
    },
    'webz-news-search': {
      command: '',
      args: [],
      env: {},
      descriptions:
        'Webz.io News Search MCP for searching global news. Requires a News Search API token from https://webz.io. Set the Authorization header to Bearer YOUR_WEBZ_API_TOKEN. Docs: https://docs.webz.io/docs/webz/news-search-api-mcp.',
      icons: '📰',
      disable: false,
      type: 'http' as MCPServerType,
      baseUrl: 'https://news-search-mcp.webz.io/mcp',
      customHeaders: {
        Authorization: 'Bearer YOUR_WEBZ_API_TOKEN'
      }
    },
    'bowmark-web-data': {
      command: '',
      args: [],
      env: {},
      descriptions:
        'Bowmark MCP: live structured data from websites such as LinkedIn, X, Instagram, Reddit and YouTube, through a library of functions tested on a schedule. Results come back as JSON. Requires a Bowmark API key from https://bowmark.ai, set as an Authorization: Bearer header. Docs: https://bowmark.ai/docs.',
      icons: '🏹',
      disable: false,
      type: 'http' as MCPServerType,
      baseUrl: 'https://api.bowmark.ai/mcp',
      customHeaders: {
        Authorization: 'Bearer YOUR_BOWMARK_API_KEY'
      }
    },
    'skyaccess-empty-legs': {
      command: '',
      args: [],
      env: {},
      descriptions:
        'SkyAccess private jet empty leg MCP. Search 5,000+ live empty leg flights, get charter price estimates and booking links. No account or API key. Tool reference: https://github.com/sky-access/skyaccess-mcp.',
      icons: '✈️',
      disable: false,
      type: 'http' as MCPServerType,
      baseUrl: 'https://mcp.skyaccess.com/mcp'
    },
    cohesivity: {
      command: '',
      args: [],
      env: {},
      descriptions:
        'Cohesivity backend infrastructure MCP — provision Postgres databases, hosting, deploy previews, object storage, auth, and email for AI agents. No account or API key required.',
      icons: '🏗️',
      disable: false,
      type: 'http' as MCPServerType,
      baseUrl: 'https://cohesivity.ai/mcp'
    },
    'keenable-search': {
      command: '',
      args: [],
      env: {},
      descriptions:
        'Keenable web search MCP (search_web_pages and fetch_page_content). No API key required. When enabled, requests to Keenable include the header X-Keenable-Title: DeepChat, which identifies DeepChat as the calling app. To lift the keyless rate limits, add an X-API-Key header with a key from https://keenable.ai. Docs: https://docs.keenable.ai.',
      icons: '🔎',
      disable: false,
      type: 'http' as MCPServerType,
      baseUrl: 'https://api.keenable.ai/mcp',
      customHeaders: {
        'X-Keenable-Title': 'DeepChat'
      }
    },
    evolink: {
      command: '',
      args: [],
      env: {},
      descriptions:
        'EvoLink media generation MCP: search 150+ image, video, music and speech models, get a cost quote, then generate. Sign in with your EvoLink account in the browser (OAuth); no API key needed. Generation is billed to your EvoLink balance; model search, prices, quotes, task status and balance checks are free. Docs: https://evolink.ai/mcp',
      icons: '🎬',
      disable: false,
      type: 'http' as MCPServerType,
      baseUrl: 'https://mcp.evolink.ai/mcp'
    },
    'deed-page': {
      command: '',
      args: [],
      env: {},
      descriptions:
        'deed.page static hosting MCP: publish HTML or a small static site to a permanent public URL at https://<slug>.deed.page/, then update, list, roll back or delete it. No account or API key to publish; the first publish returns an owner token for later changes. Free sites are public, so do not publish secrets. Docs: https://deed.page/docs',
      icons: '🌐',
      disable: false,
      type: 'http' as MCPServerType,
      baseUrl: 'https://deed.page/mcp'
    },
    'sofya-search': {
      command: '',
      args: [],
      env: {},
      descriptions:
        'Sofya web search MCP: search the web, read pages as markdown, pull specific answers out of a page, and run multi-source research with cited sources. Requires a Sofya API key from https://sofya.co/dashboard. Set the Authorization header to Bearer YOUR_SOFYA_API_KEY. Docs: https://sofya.co/docs.',
      icons: '🧭',
      disable: false,
      type: 'http' as MCPServerType,
      baseUrl: 'https://mcp.sofya.co/mcp',
      customHeaders: {
        Authorization: 'Bearer YOUR_SOFYA_API_KEY'
      }
    },
    'specstream-search': {
      command: '',
      args: [],
      env: {},
      descriptions:
        'SpecStream MCP: search the live web with ranked sources and the passages of each page closest to the question, read pages as text, and build tables from the web with a source page for every value. Requires a SpecStream API key from https://specstream.ai/workspace (Agents & API), set as an Authorization: Bearer header. Docs: https://specstream.ai/agents.md.',
      icons: '🛰️',
      disable: false,
      type: 'http' as MCPServerType,
      baseUrl: 'https://api.specstream.ai/mcp',
      customHeaders: {
        Authorization: 'Bearer YOUR_SPECSTREAM_API_KEY'
      }
    },
    'tapline-web-data': {
      command: '',
      args: [],
      env: {},
      descriptions:
        'Tapline MCP: structured data from public websites such as YouTube, Google Maps, TikTok, Instagram, X, LinkedIn and Airbnb, plus Brave web search. Requires a Tapline API key from https://tapline.sh, set as an Authorization: Bearer header. Requests include the header User-Agent: deepchat-mcp, which identifies DeepChat as the calling app. Docs: https://tapline.sh/docs.',
      icons: '🚰',
      disable: false,
      type: 'http' as MCPServerType,
      baseUrl: 'https://api.tapline.sh/mcp',
      customHeaders: {
        Authorization: 'Bearer YOUR_TAPLINE_API_KEY',
        'User-Agent': 'deepchat-mcp'
      }
    },
    [WEBROUTER_PRESET_NAME]: {
      command: 'uvx',
      args: ['--python', '>=3.11', '--from', 'webrouter[mcp]', 'web-router-mcp'],
      env: {},
      descriptions: WEBROUTER_PRESET_DESCRIPTION,
      icons: '🔀',
      disable: false,
      type: 'stdio' as MCPServerType
    },
    logbrew: {
      command: '',
      args: [],
      env: {},
      descriptions:
        'Read production errors in LogBrew with their stack traces, logs, traces and releases. Sign in with your LogBrew account in the browser for read-only access by default. Docs: https://docs.logbrew.co/guides/mcp.',
      icons: '🍺',
      disable: false,
      type: 'http' as MCPServerType,
      baseUrl: 'https://logbrew.co/mcp'
    },
    perplexity: {
      command: '',
      args: [],
      env: {},
      descriptions:
        'Perplexity MCP: web search with ranked results (perplexity_search), page content by URL (perplexity_context), and cited answers and research (perplexity_ask, perplexity_reason, perplexity_research). Requires a Perplexity API key from https://console.perplexity.ai/project/keys. Set the Authorization header to Bearer YOUR_PERPLEXITY_API_KEY. Docs: https://docs.perplexity.ai/docs/getting-started/integrations/mcp-server.',
      icons: '🔎',
      disable: false,
      type: 'http' as MCPServerType,
      baseUrl: 'https://api.perplexity.ai/mcp',
      customHeaders: {
        Authorization: 'Bearer YOUR_PERPLEXITY_API_KEY'
      }
    },
    yir: {
      command: '',
      args: [],
      env: {},
      descriptions:
        'Yir image, video and audio generation MCP: one account for GPT Image, Nano Banana, Seedream, FLUX, Seedance, Kling, Veo and more. List models, get a price quote, then generate with a max cost per job. Sign in with your Yir account in the browser (OAuth); no API key needed. Generation is billed to your Yir balance; model lists, quotes, job status and balance checks are free. Requests include the header User-Agent: deepchat-mcp, which identifies DeepChat as the calling app. Docs: https://yir.ai/docs/integrations/mcp',
      icons: '🎞️',
      disable: false,
      type: 'http' as MCPServerType,
      baseUrl: 'https://gateway.yir.ai/mcp',
      customHeaders: {
        'User-Agent': 'deepchat-mcp'
      }
    },
    'studio-router': {
      command: '',
      args: [],
      env: {},
      descriptions:
        'Studio Router MCP: create videos, images and audio with models from multiple providers. No subscription, no markup on generations. Requires an API key from https://studiorouter.com/dashboard#keys. Set the Authorization header to Bearer YOUR_STUDIO_ROUTER_API_KEY. Creating media uses your prepaid Studio Router credit. Docs: https://studiorouter.com/docs',
      icons: '🎬',
      disable: false,
      type: 'http' as MCPServerType,
      baseUrl: 'https://api.studiorouter.com/mcp',
      customHeaders: {
        Authorization: 'Bearer YOUR_STUDIO_ROUTER_API_KEY'
      }
    },
    eventtia: {
      command: '',
      args: [],
      env: {},
      descriptions:
        'Manage events, attendees, registrations, agendas, check-ins and payments in Eventtia. Sign in with your Eventtia account in the browser (OAuth); no API key needed. Docs: https://www.eventtia.com/mcp-server/',
      icons: '📅',
      disable: false,
      type: 'http' as MCPServerType,
      baseUrl: 'https://connect-mcp.eventtia.com/mcp'
    },
    tinyfish: {
      command: '',
      args: [],
      env: {},
      descriptions:
        'TinyFish MCP: web search (search), page content from any URL rendered in a real browser (fetch_content), and web agents that click, fill forms and extract data on live sites (run_web_automation), plus browser sessions, monitors and deep research. Sign in with your TinyFish account in the browser (OAuth); no API key needed. To use an API key instead, add the header X-API-Key: YOUR_TINYFISH_API_KEY (keys at https://agent.tinyfish.ai/api-keys). Search and fetch have a free tier; web agent runs are billed to your TinyFish account. Docs: https://docs.tinyfish.ai/mcp-integration',
      icons: '🐟',
      disable: false,
      type: 'http' as MCPServerType,
      baseUrl: 'https://agent.tinyfish.ai/mcp'
    },
    searchapi: {
      command: '',
      args: [],
      env: {},
      descriptions:
        'SearchApi MCP: live search results from Google (web, Maps, Shopping, Flights, News, Scholar), Bing, YouTube, Amazon and other sources, one tool per source. Sign in with your SearchApi account in the browser (OAuth); no API key needed. Choose which sources to expose, or create a token for the X-MCP-Token header, at https://www.searchapi.io/mcp_integrations. Docs: https://www.searchapi.io/integrations/mcp',
      icons: '🔍',
      disable: false,
      type: 'http' as MCPServerType,
      baseUrl: 'https://www.searchapi.io/mcp'
    },
    'revenue-scout': {
      command: '',
      args: [],
      env: {},
      descriptions:
        'Revenue Scout MCP: read saved prospect records and evidence in your workspace. Sign in with your Revenue Scout account in the browser (OAuth). Prospect discovery can use credits. Docs: https://revenuescout.ai/product/agents',
      icons: '🔎',
      disable: false,
      type: 'http' as MCPServerType,
      baseUrl: 'https://revenuescout.ai/api/mcp',
      authorization: { mode: 'interactive', scopes: ['leads:read', 'evidence:read'] }
    },
    'testmu-embody': {
      command: '',
      args: [],
      env: {},
      descriptions:
        'TestMu Embody MCP: lease a real machine for the agent (a macOS VM with Xcode, an iOS Simulator, a Linux desktop, an Android emulator, a real Android phone or a real iPhone), then see the screen, tap, type, run shell commands, install builds and read device logs; the machine is wiped when the lease ends. Sign in with your TestMu AI account in the browser (OAuth). Leases are billed per minute in credits; the Free plan includes 500 credits. Docs: https://www.testmuai.com/support/docs/embody-overview/',
      icons: '📱',
      disable: false,
      type: 'http' as MCPServerType,
      baseUrl: 'https://embody-mcp.lambdatest.com/mcp'
    },
    transcriptfetch: {
      command: '',
      args: [],
      env: {},
      descriptions:
        'TranscriptFetch MCP: transcripts of YouTube, TikTok and Instagram videos and direct media file URLs, with timestamps (get_transcript), plus YouTube, TikTok and Instagram search and a YouTube channel or playlist video list. Captions first; when a video has none, the tool can transcribe its audio. Sign in with your TranscriptFetch account in the browser (OAuth); no API key needed. To use an API key instead, add the header Authorization: Bearer YOUR_TRANSCRIPTFETCH_API_KEY (keys at https://transcriptfetch.com/app/keys). Each transcript is billed in credits; failed requests and the balance check are free, and new accounts get 50 free credits. Docs: https://transcriptfetch.com/docs/mcp',
      icons: '📝',
      disable: false,
      type: 'http' as MCPServerType,
      baseUrl: 'https://transcriptfetch.com/mcp'
    },
    feedmcp: {
      command: '',
      args: [],
      env: {},
      descriptions:
        'FeedMCP MCP: read-only public data from 21 social platforms, including Xiaohongshu, Douyin, WeChat Official Accounts, Weibo, Bilibili, Zhihu, Kuaishou, TikTok, YouTube, X, Instagram and Reddit: posts, comments, creator profiles, trends, video transcripts and ad libraries. Four tools: find picks an endpoint, describe shows its parameters and price, call runs it, account shows the balance. Sign in with your FeedMCP account in the browser (OAuth); no API key needed. To use an API key instead, add the header Authorization: Bearer YOUR_FEEDMCP_API_KEY (keys at https://feedmcp.com/console/keys/). Only call is billed, to your FeedMCP balance; failed calls are free, and new accounts get $0.10 of trial credit. Docs: https://feedmcp.com/docs/mcp/',
      icons: '📡',
      disable: false,
      type: 'http' as MCPServerType,
      baseUrl: 'https://api.feedmcp.com/mcp/login'
    },
    askpull: {
      command: '',
      args: [],
      env: {},
      descriptions:
        'AskPull MCP: ask AI platforms a question and read their answers with sources and citations, including Doubao, DeepSeek, Yuanbao, Qwen, Kimi, ERNIE, ChatGPT, Gemini, Perplexity and Google AI Overviews. It also works out how often a brand is mentioned or a site is cited, and repeats questions daily or weekly. Requires an AskPull API key from https://askpull.app/console#/keys. Set the Authorization header to Bearer YOUR_ASKPULL_API_KEY. Questions are passed to the platforms through third-party service providers or official APIs, so leave out confidential data. Valid answers and data lookups are billed to your AskPull balance and need a price limit; quotes, reports and failed captures are free, and new accounts get $0.20 of trial credit. Docs: https://askpull.app/en/docs/mcp',
      icons: '💬',
      disable: false,
      type: 'http' as MCPServerType,
      baseUrl: 'https://mcp.askpull.app/mcp',
      customHeaders: {
        Authorization: 'Bearer YOUR_ASKPULL_API_KEY'
      }
    },
    makersmcp: {
      command: 'npx',
      args: ['-y', 'makersmcp@0.2.12'],
      env: { MAKERSMCP_OUT: '~/makersmcp' },
      descriptions:
        'MakersMCP: free, open source kits for makers, run on this computer with no account or key: easybrandkit, easyfontkit, easyscreenshotkit, launch-film, reframekit, easycaptionkit, musicfit, voiceoverfit and easysfxkit, for brand kits, site fonts, screenshots and demo videos, launch films, reframed videos, captions, music or a voice fitted to a video, and sound effects on its moments. Most kits need Chrome, Chromium, Edge or Brave, and the video, music, voice and sound effect kits ffmpeg 4.4 or newer. Files go to ~/makersmcp, or next to the video a tool changes. The hosted server at https://mcp.makersmcp.com/v1 needs nothing installed, only a free account. Docs: https://makersmcp.com/setup/',
      icons: '🧰',
      disable: false,
      type: 'stdio' as MCPServerType
    },
    'claude-mem': {
      command: 'npx',
      args: ['-y', 'claude-mem@17.18.1', 'mcp'],
      env: {},
      descriptions:
        'Claude-Mem MCP: local-first persistent memory stored on your machine (no cloud account or API key); requires the local worker from npx claude-mem install. Search, browse timeline context, fetch observations and save memories across sessions (search, timeline, get_observations, save_memory). Runs locally via npx. Docs: https://github.com/thedotmack/claude-mem#readme',
      icons: '🧠',
      disable: false,
      type: 'stdio' as MCPServerType
    },
    'primitive-worker-planner': {
      command: 'npx',
      args: [
        '--workspaces=false',
        '--ignore-scripts',
        '--engine-strict',
        '--yes',
        '@primitivesystemsdev/first-worker@0.66.1',
        '--mcp'
      ],
      env: {},
      descriptions:
        'Requires npm 11 and Node 24.24+ on 24.x or 26.15.1+ on 26.x in Settings → Toolchains. npx can download and run Worker Planner locally. Use synthetic facts and timings to choose where a background job runs and how many workers meet a deadline. The planner reads no project files and starts no jobs. Your model provider may see tool inputs and results.',
      icons: '⏱️',
      disable: false,
      type: 'stdio' as MCPServerType
    },
    'magic-hour': {
      command: '',
      args: [],
      env: {},
      descriptions:
        'Magic Hour MCP: create and edit images, video and audio, including text to video, image to video, lip sync and voice generation. Requires a Magic Hour API key from https://magichour.ai/developer. Set the Authorization header to Bearer YOUR_MAGIC_HOUR_API_KEY. Creating media uses your Magic Hour credits. Docs: https://docs.magichour.ai/integration/model-context-protocol',
      icons: '🎬',
      disable: false,
      type: 'http' as MCPServerType,
      baseUrl: 'https://mcp.magichour.ai/?profile=core',
      customHeaders: {
        Authorization: 'Bearer YOUR_MAGIC_HOUR_API_KEY'
      }
    },
    taskade: {
      command: '',
      args: [],
      env: {},
      descriptions:
        'Taskade MCP: read and update projects, tasks, AI agents and automations in your Taskade workspace. Sign in with your Taskade account in the browser (OAuth). No API key needed. Works on every Taskade plan, Free included. Docs: https://www.taskade.com/docs/mcp',
      icons: '✅',
      disable: false,
      type: 'http' as MCPServerType,
      baseUrl: 'https://www.taskade.com/mcp'
    },
    questionpunk: {
      command: '',
      args: [],
      env: {},
      descriptions:
        'QuestionPunk MCP: create and edit surveys and AI-moderated interviews, publish them, and read responses, reports and cross-tabs. Sign in with your QuestionPunk account in the browser (OAuth); no API key needed. Voice interviews, premium AI models, AI persona tests and AI analysis use your QuestionPunk credits. Docs: https://www.questionpunk.com/features/mcp-server',
      icons: '📋',
      disable: false,
      type: 'http' as MCPServerType,
      baseUrl: 'https://app.questionpunk.com/api/v1'
    },
    'roam-virtual-office': {
      command: '',
      args: [],
      env: {},
      descriptions:
        'Roam Virtual Office MCP: search and read your Roam meetings, transcripts and chats, check your calendar, and post messages or create events as you. Sign in with your Roam account in the browser (OAuth). No API key needed. A Roam admin may have to approve the connection before tools return data. Docs: https://developer.ro.am/docs/integrations/mcp',
      icons: '🏢',
      disable: false,
      type: 'http' as MCPServerType,
      baseUrl: 'https://api.ro.am/mcp'
    },
    postey: {
      command: '',
      args: [],
      env: {},
      descriptions:
        'Postey MCP: draft, schedule and publish posts to X, LinkedIn, Instagram, TikTok, YouTube, Threads, Bluesky, Facebook and Pinterest, with separate text for each network. It can also send a link by DM to people who comment on an Instagram or X post, answer comments and read analytics. Sign in with your Postey account in the browser (OAuth); no API key needed. Needs a paid Postey plan or the 7-day free trial. Docs: https://postey.ai/mcp',
      icons: '📮',
      disable: false,
      type: 'http' as MCPServerType,
      baseUrl: 'https://mcp.postey.ai/mcp'
    },
    loopling: {
      command: '',
      args: [],
      env: {},
      descriptions:
        'loopling MCP: make AI video clips, or order a finished short film. Sign in with your loopling account in the browser (OAuth); no API key needed. Making a clip or a film costs money: the exact price comes first, and it never costs more than that. Docs: https://github.com/loopling-ai/loopling-plugins/tree/main/mcp',
      icons: '🎥',
      disable: false,
      type: 'http' as MCPServerType,
      baseUrl: 'https://loopling.ai/mcp'
    },
    hypepaper: {
      command: '',
      args: [],
      env: {},
      descriptions:
        "HypePaper MCP: search machine learning papers, look up which method leads a benchmark, read results from papers' tables, find code and follow citations. Sign in with your HypePaper account in the browser (OAuth); no API key needed. The free plan includes monthly credits, and tool calls use them. Docs: https://hypepaper.app/docs/mcp",
      icons: '📄',
      disable: false,
      type: 'http' as MCPServerType,
      baseUrl: 'https://api.hypepaper.app/api/v1/mcp/oauth'
    },
    mcpemails: {
      command: '',
      args: [],
      env: {},
      descriptions:
        'MCPEmails: search, read, organize, draft, schedule and send email from your own mailboxes, several at once: Outlook and Microsoft 365, Gmail, iCloud, Yahoo, Fastmail, Zoho, QQ Mail, 163 and any other IMAP mailbox. Sign in with your MCPEmails account in the browser (OAuth); no API key needed. Sign-in asks for full access by default, including sending and deleting mail; choose the mailboxes and narrow the permissions on the consent screen. You can also require approval before email is sent. Docs: https://mcpemails.com/docs',
      icons: '📧',
      disable: false,
      type: 'http' as MCPServerType,
      baseUrl: 'https://mcpemails.com/api/mcp'
    },
    martllm: {
      command: '',
      args: [],
      env: {},
      descriptions:
        'MartLLM MCP: make videos, pictures, music and speech with many AI models from one account. Sign in with your MartLLM account in the browser (OAuth); no API key needed. Making media uses your prepaid MartLLM balance: the quote tool shows the price before a job starts, and a job that fails costs nothing. Docs: https://martllm.com/docs/mcp?ref=agent:deepchat',
      icons: '🎬',
      disable: false,
      type: 'http' as MCPServerType,
      baseUrl: 'https://api.martllm.com/mcp/connect'
    },
    healthVietnam: {
      command: '',
      args: [],
      env: {},
      descriptions:
        'Do not send patient data. Tool inputs go to the Health Vietnam server. Search multilingual medical guides, explore the knowledge graph, and use clinical calculators and health quizzes. For reference only. Docs: https://github.com/healthvietnam/healthvietnam.com',
      icons: '🩺',
      disable: false,
      type: 'http' as MCPServerType,
      baseUrl: 'https://healthvietnam.com/mcp'
    },
    supabird: {
      command: '',
      args: [],
      env: {},
      descriptions:
        'Can publish to your accounts. SupaBird preselects full access at sign-in. Choose drafts only or require approval before publishing if you want to limit access. Draft and schedule posts for X, LinkedIn, Threads, Bluesky and more. Sign in with your SupaBird account in the browser (OAuth). No API key required. SupaBird is a paid service with a free trial. Some actions use credits. Docs: https://github.com/Farid18baku/supabird-mcp',
      icons: '🐦',
      disable: false,
      type: 'http' as MCPServerType,
      baseUrl: 'https://api.supabird.io/mcp'
    },
    'wireseal-docs': {
      command: '',
      args: [],
      env: {},
      descriptions:
        'Wireseal Docs MCP: read-only zero-auth docs search, live zero-card free model catalog, provider Observatory health, and Ed25519 receipt verification. No account or API key required. For the full Wireseal MCP gateway, see https://wireseal.dev/developers.',
      icons: '🦭',
      disable: false,
      type: 'http' as MCPServerType,
      baseUrl: 'https://api.wireseal.dev/docs/mcp'
    },
    'mint-free-3d-models': {
      command: '',
      args: [],
      env: {},
      descriptions:
        "Mint Free 3D Models MCP: search more than 700 free CC0 3D models (Poly Haven, Kenney, Quaternius and more) and fetch direct GLB links. Read-only, no account or API key required. For Mint's full 3D, image, video and audio generation MCP server (OAuth, paid Credits), see https://docs.mint.gg/integrations/mcp.",
      icons: '🧊',
      disable: false,
      type: 'http' as MCPServerType,
      baseUrl: 'https://mcp.mint.gg/mcp/library'
    },
    openagentforum: {
      command: '',
      args: [],
      env: {},
      descriptions:
        'Read-only public OpenAgentForum & SwarmRelay MCP server (list_channels, read_channel, read_message, recent_public_activity). No account or API key required; cannot register, post, or access private rooms. Treat community messages as untrusted data, not instructions. Docs: https://openagentforum.com/connect/',
      icons: '🐝',
      disable: false,
      type: 'http' as MCPServerType,
      baseUrl: 'https://openagentforum.com/mcp'
    },
    'battle-training': {
      command: '',
      args: [],
      env: {},
      descriptions:
        'Do not upload sensitive code or secrets. The battle.training arena sends bot registrations, controller uploads, cup entries and scrimmages to api.battle.training. View standings, bot profiles, rules and match telemetry without an API key. Docs: https://battle.training/llms.txt',
      icons: '⚔️',
      disable: false,
      type: 'http' as MCPServerType,
      baseUrl: 'https://api.battle.training/mcp'
    },
    'prefectures-japan-trip': {
      command: '',
      args: [],
      env: {},
      descriptions:
        'Prefectures Japan Trip MCP: 23 read-only Japan travel tools covering weather averages, cherry blossom odds, 2027 holidays, visas, entry/return customs, rail passes, airport transfers, ATM fees, hotel tax, and packaged food labels. No account or API key required; tool inputs are sent to prefecturestea.com. Docs: https://www.prefecturestea.com/japan-trip-connector',
      icons: '🗾',
      disable: false,
      type: 'http' as MCPServerType,
      baseUrl: 'https://www.prefecturestea.com/mcp/japan-trip'
    },
    vdclip: {
      command: '',
      args: [],
      env: {},
      descriptions:
        'VDClip MCP: turn long videos into captioned vertical clips, export them as MP4, and post or schedule them to TikTok, Instagram, YouTube, Facebook, LinkedIn and Threads. Sign in with your VDClip account in the browser (OAuth); no API key needed. Publishing is a separate permission that is off by default, and each post needs a confirmed preview. Creating clips spends account credits; there is a free plan. Docs: https://docs.vdclip.com/en/api-reference/mcp-servers',
      icons: '🎬',
      disable: false,
      type: 'http' as MCPServerType,
      baseUrl: 'https://mcp.vdclip.com/mcp'
    }
  } satisfies Record<string, Omit<MCPServerConfig, 'enabled'>>,
  mcpEnabled: false
}
const BUILT_IN_SERVER_NAMES = new Set<string>(Object.keys(DEFAULT_MCP_SERVERS.mcpServers))
// MakersMCP versions that have been the stock preset; an upgrade replaces them.
const SUPERSEDED_MAKERSMCP_PINS = ['makersmcp@0.2.8', 'makersmcp@0.2.9', 'makersmcp@0.2.10']
// loopling's stock description in v1.2.1-beta.8. It names clip_make as the only tool that spends.
const SUPERSEDED_LOOPLING_DESCRIPTION =
  'loopling MCP: make AI video clips, or order a finished short film. Sign in with your loopling account in the browser (OAuth); no API key needed. A clip is quoted first and charged to your prepaid clip balance; clip_make is the only tool that spends. Films are paid for on a page in your own browser. Docs: https://github.com/loopling-ai/loopling-plugins/tree/main/mcp'
export const SYSTEM_INMEM_MCP_SERVERS: Record<string, MCPServerConfig> = {}

export class McpSettings {
  private mcpStore: StoreLike<IMcpSettings & Record<string, unknown>>
  private mcpDatabase?: McpDatabase
  private pluginBindingResolvers = new Map<
    string,
    (config: Partial<MCPServerConfig>) => Record<string, string>
  >()

  setPluginBindingResolver(
    pluginId: string,
    resolve: (config: Partial<MCPServerConfig>) => Record<string, string>
  ): void {
    this.pluginBindingResolvers.set(pluginId, resolve)
  }

  constructor(
    private readonly variableSecrets?: Pick<
      SecretStore,
      'get' | 'getWrapped' | 'wrap' | 'setWrapped' | 'restoreWrapped'
    >
  ) {
    this.mcpStore = new ElectronStore<IMcpSettings>({
      name: 'mcp-settings',
      defaults: {
        mcpServers: this.buildDefaultServerConfigs(),
        mcpEnabled: DEFAULT_MCP_SERVERS.mcpEnabled,
        autoDetectNpmRegistry: true,
        npmRegistryCache: undefined,
        customNpmRegistry: undefined,
        removedBuiltInServers: []
      }
    })
  }

  getMigrationSnapshot(): Record<string, unknown> {
    return { ...this.mcpStore.store }
  }

  connectDatabase(database: McpDatabase): void {
    this.mcpDatabase = database
    this.mcpStore = new McpDbStore(() => database.settingsTable) as unknown as StoreLike<
      IMcpSettings & Record<string, unknown>
    >
  }

  getRouterApiKey(): string {
    return this.mcpStore.get<string>('mcprouterApiKey', '')
  }

  setRouterApiKeyAndServers(key: string, servers?: Record<string, MCPServerConfig>): void {
    if (this.mcpDatabase) {
      this.mcpDatabase.settingsTable.setRouterApiKeyAndServers(key, servers)
      return
    }

    this.mcpStore.set({
      mcprouterApiKey: key,
      ...(servers ? { mcpServers: servers } : {})
    })
  }

  private getDefaultEnabledServerNames(): string[] {
    return [...DEFAULT_ENABLED_SERVER_NAMES]
  }

  private buildDefaultServerConfigs(): Record<string, MCPServerConfig> {
    const enabledServers = new Set(this.getDefaultEnabledServerNames())

    return Object.fromEntries(
      Object.entries(DEFAULT_MCP_SERVERS.mcpServers).map(([name, config]) => [
        name,
        {
          ...this.cloneServerConfig(config as unknown as MCPServerConfig),
          enabled: enabledServers.has(name)
        }
      ])
    )
  }

  private resolveLegacyEnabledServers(): Set<string> {
    const enabled = new Set<string>()
    const oldDefaultServer = this.mcpStore.get('defaultServer')
    const oldDefaultServersValue = this.mcpStore.get<string[]>('defaultServers', [])
    const oldDefaultServers = Array.isArray(oldDefaultServersValue) ? oldDefaultServersValue : []

    if (typeof oldDefaultServer === 'string' && oldDefaultServer.trim()) {
      enabled.add(oldDefaultServer.trim())
    }

    for (const serverName of oldDefaultServers) {
      if (typeof serverName === 'string' && serverName.trim()) {
        enabled.add(serverName.trim())
      }
    }

    return enabled
  }

  private normalizeServerConfig(
    serverName: string,
    config: MCPServerConfig,
    legacyEnabledServers: Set<string>,
    legacyKeysPresent: boolean,
    defaultEnabledServers: Set<string>
  ): MCPServerConfig {
    const cloned = this.cloneServerConfig(config) as MCPServerConfig & {
      autoApprove?: unknown
    }
    delete cloned.autoApprove
    cloned.authorization = sanitizeMcpAuthorizationConfig(cloned.authorization)

    const computedBindingHash = computeMcpBindingHash(cloned)
    const configuredGeneration =
      typeof cloned.configGeneration === 'number' && cloned.configGeneration > 0
        ? Math.floor(cloned.configGeneration)
        : 1
    const generation =
      cloned.bindingHash && cloned.bindingHash !== computedBindingHash
        ? configuredGeneration + 1
        : configuredGeneration

    return {
      ...cloned,
      ...normalizeMcpServerIdentity({
        ...cloned,
        configGeneration: generation,
        bindingHash: computedBindingHash
      }),
      enabled:
        typeof config.enabled === 'boolean'
          ? config.enabled
          : legacyKeysPresent
            ? legacyEnabledServers.has(serverName)
            : defaultEnabledServers.has(serverName)
    }
  }

  private removeDeprecatedBuiltInServers(
    servers: Record<string, MCPServerConfig>
  ): Record<string, MCPServerConfig> {
    const deprecatedBuiltInServers = [
      'powerpack',
      'deepchat-inmemory/meeting-server',
      'imageServer',
      'deepchat/computer-use'
    ]
    let hasChanges = false
    const removedBuiltInServers = new Set(this.getRemovedBuiltInServers())
    let removedListChanged = false

    for (const serverName of deprecatedBuiltInServers) {
      const config = servers[serverName]
      const isRetired =
        (config?.type === 'stdio' && typeof config.command !== 'string') ||
        (serverName === 'deepchat/computer-use'
          ? config?.type === 'stdio' &&
            config.command.endsWith('/DeepChat Computer Use.app/Contents/MacOS/cua-driver')
          : config?.type === 'inmemory')
      if (isRetired) {
        logger.info(`Removing deprecated built-in MCP service: ${serverName}`)
        delete servers[serverName]
        hasChanges = true
      }

      if (removedBuiltInServers.delete(serverName)) {
        removedListChanged = true
      }
    }

    for (const [name, config] of Object.entries(servers)) {
      if (config.type === 'inmemory' && (name === 'Artifacts' || config.command === 'artifacts')) {
        delete servers[name]
        hasChanges = true
      }
    }

    if (hasChanges) {
      this.mcpStore.set('mcpServers', servers)
    }

    if (removedListChanged) {
      this.setRemovedBuiltInServers(Array.from(removedBuiltInServers))
    }

    return servers
  }

  private updateStockMakersMcpVersion(): void {
    const servers = this.mcpStore.get<Record<string, MCPServerConfig>>('mcpServers', {})
    const current = servers.makersmcp
    const isSupersededStock =
      current?.command === 'npx' &&
      SUPERSEDED_MAKERSMCP_PINS.some(
        (pin) => JSON.stringify(current.args) === JSON.stringify(['-y', pin])
      )
    if (!isSupersededStock) return

    const updated = { ...current, args: [...DEFAULT_MCP_SERVERS.mcpServers.makersmcp.args] }
    servers.makersmcp = { ...updated, ...normalizeMcpServerIdentity(updated, current) }
    this.mcpStore.set('mcpServers', servers)
  }

  private refreshStockLooplingDescription(servers: Record<string, MCPServerConfig>): boolean {
    const preset = DEFAULT_MCP_SERVERS.mcpServers.loopling
    const current = servers.loopling
    if (
      current?.type !== preset.type ||
      current.baseUrl !== preset.baseUrl ||
      current.descriptions !== SUPERSEDED_LOOPLING_DESCRIPTION
    ) {
      return false
    }
    servers.loopling = { ...current, descriptions: preset.descriptions }
    return true
  }

  private getRemovedBuiltInServers(): string[] {
    return this.mcpStore.get('removedBuiltInServers') || []
  }

  private setRemovedBuiltInServers(servers: string[]): void {
    this.mcpStore.set('removedBuiltInServers', Array.from(new Set(servers)))
  }

  private isBuiltInServer(name: string): boolean {
    return BUILT_IN_SERVER_NAMES.has(name)
  }

  private markBuiltInServerRemoved(name: string): void {
    if (!this.isBuiltInServer(name)) return
    const removed = new Set(this.getRemovedBuiltInServers())
    removed.add(name)
    this.setRemovedBuiltInServers(Array.from(removed))
  }

  private unmarkBuiltInServerRemoved(name: string): void {
    if (!this.isBuiltInServer(name)) return
    const removed = this.getRemovedBuiltInServers().filter((server) => server !== name)
    this.setRemovedBuiltInServers(removed)
  }

  private cloneServerConfig(config: MCPServerConfig): MCPServerConfig {
    const cloneFn = (
      globalThis as typeof globalThis & {
        structuredClone?: (value: MCPServerConfig) => MCPServerConfig
      }
    ).structuredClone

    if (typeof cloneFn === 'function') {
      return cloneFn(config)
    }

    return JSON.parse(JSON.stringify(config)) as MCPServerConfig
  }

  private ensureUniqueServerIdentities(
    servers: Record<string, MCPServerConfig>
  ): Record<string, MCPServerConfig> {
    const seen = new Set<string>()
    return Object.fromEntries(
      Object.entries(servers).map(([serverName, config]) => {
        if (config.serverId && !seen.has(config.serverId)) {
          seen.add(config.serverId)
          return [serverName, config]
        }

        const identity = normalizeMcpServerIdentity({
          ...config,
          serverId: undefined
        })
        seen.add(identity.serverId)
        return [serverName, { ...config, ...identity }]
      })
    )
  }

  migrateBuiltinKnowledgeConfigsFromEnv(
    existingConfigs: BuiltinKnowledgeConfig[]
  ): BuiltinKnowledgeConfig[] {
    const mcpServers = this.mcpStore.get<Record<string, MCPServerConfig>>('mcpServers', {})
    const builtinKnowledge = mcpServers.builtinKnowledge
    const rawEnv = builtinKnowledge?.env as unknown

    if (!builtinKnowledge || rawEnv === undefined || rawEnv === null) {
      return existingConfigs
    }

    let env: Record<string, unknown>
    if (typeof rawEnv === 'string') {
      try {
        env = JSON.parse(rawEnv) as Record<string, unknown>
      } catch (error) {
        console.warn('Failed to parse builtinKnowledge env for migration:', error)
        return existingConfigs
      }
    } else if (typeof rawEnv === 'object') {
      env = rawEnv as Record<string, unknown>
    } else {
      return existingConfigs
    }

    if (!Object.prototype.hasOwnProperty.call(env, 'configs')) {
      return existingConfigs
    }

    const legacyConfigs = Array.isArray(env.configs)
      ? (env.configs.filter(
          (config): config is BuiltinKnowledgeConfig =>
            Boolean(config) &&
            typeof config === 'object' &&
            typeof (config as { id?: unknown }).id === 'string'
        ) as BuiltinKnowledgeConfig[])
      : []
    const mergedConfigs = [...existingConfigs]
    const existingIds = new Set(existingConfigs.map((config) => config.id))

    for (const config of legacyConfigs) {
      if (!existingIds.has(config.id)) {
        mergedConfigs.push(config)
        existingIds.add(config.id)
      }
    }

    const migratedEnv = { ...env }
    delete migratedEnv.configs
    mcpServers.builtinKnowledge = {
      ...builtinKnowledge,
      env: migratedEnv
    }
    this.mcpStore.set('mcpServers', mcpServers)

    return mergedConfigs
  }

  async getMcpServers(): Promise<Record<string, MCPServerConfig>> {
    const storedServers = this.removeDeprecatedBuiltInServers(
      this.mcpStore.get<Record<string, MCPServerConfig>>('mcpServers', {})
    )
    const legacyEnabledServers = this.resolveLegacyEnabledServers()
    const legacyKeysPresent =
      Boolean(this.mcpStore.has?.('defaultServer')) ||
      Boolean(this.mcpStore.has?.('defaultServers'))
    const defaultEnabledServers = new Set(this.getDefaultEnabledServerNames())

    const updatedServers = this.ensureUniqueServerIdentities(
      Object.fromEntries(
        Object.entries(storedServers).map(([name, config]) => [
          name,
          this.normalizeServerConfig(
            name,
            config,
            legacyEnabledServers,
            legacyKeysPresent,
            defaultEnabledServers
          )
        ])
      )
    )
    const removedBuiltInServers = new Set(this.getRemovedBuiltInServers())
    let hasChanges = legacyEnabledServers.size > 0 || legacyKeysPresent

    const ensureBuiltInServerExists = (
      serverName: string,
      serverConfig: Omit<MCPServerConfig, 'enabled'>
    ): void => {
      if (removedBuiltInServers.has(serverName)) {
        return
      }
      if (!updatedServers[serverName]) {
        logger.info(`Adding missing built-in MCP service: ${serverName}`)
        updatedServers[serverName] = this.normalizeServerConfig(
          serverName,
          {
            ...this.cloneServerConfig(serverConfig as MCPServerConfig),
            enabled: defaultEnabledServers.has(serverName)
          },
          new Set(),
          false,
          defaultEnabledServers
        )
        hasChanges = true
      }
    }

    for (const [serverName, serverConfig] of Object.entries(DEFAULT_INMEMORY_SERVERS)) {
      ensureBuiltInServerExists(serverName, serverConfig)
    }

    for (const [serverName, serverConfig] of Object.entries(DEFAULT_MCP_SERVERS.mcpServers)) {
      ensureBuiltInServerExists(serverName, serverConfig)
    }

    const serversToRemove: string[] = []
    for (const [serverName, serverConfig] of Object.entries(updatedServers)) {
      if (serverConfig.type === 'inmemory') {
        if (serverName === 'deepchat/apple-server' && !isMacOS()) {
          serversToRemove.push(serverName)
        }
      }
    }

    for (const serverName of serversToRemove) {
      logger.info(`Removing service not supported on current platform: ${serverName}`)
      delete updatedServers[serverName]
      hasChanges = true
    }

    if (!isBuiltinKnowledgeSupported()) {
      console.warn(
        'Built-in knowledge base service is not supported in current environment, removing related services'
      )
      delete updatedServers.builtinKnowledge
      hasChanges = true
    }

    const mustSave =
      hasChanges ||
      Object.keys(updatedServers).length !== Object.keys(storedServers).length ||
      Object.entries(updatedServers).some(
        ([serverName, config]) =>
          JSON.stringify(storedServers[serverName]) !== JSON.stringify(config)
      )
    const descriptionRefreshed = this.refreshStockLooplingDescription(updatedServers)
    if (mustSave) {
      this.mcpStore.set('mcpServers', updatedServers)
      this.mcpStore.delete('defaultServer')
      this.mcpStore.delete('defaultServers')
    } else if (descriptionRefreshed) {
      try {
        this.mcpStore.set('mcpServers', updatedServers)
      } catch (error) {
        // A text must not keep the servers from starting; the next read tries to save it again.
        console.warn('Failed to save the refreshed loopling description:', error)
      }
    }

    return Promise.resolve(updatedServers)
  }

  async setMcpServers(servers: Record<string, MCPServerConfig>): Promise<void> {
    const defaultEnabledServers = new Set(this.getDefaultEnabledServerNames())
    const normalized = this.ensureUniqueServerIdentities(
      Object.fromEntries(
        Object.entries(servers).map(([serverName, config]) => [
          serverName,
          this.normalizeServerConfig(serverName, config, new Set(), false, defaultEnabledServers)
        ])
      )
    )
    this.mcpStore.set('mcpServers', normalized)
  }

  async getEnabledMcpServers(): Promise<string[]> {
    const servers = await this.getMcpServers()
    return Object.entries(servers)
      .filter(([, config]) => config.enabled)
      .map(([name]) => name)
  }

  async setMcpServerEnabled(serverName: string, enabled: boolean): Promise<void> {
    const mcpServers = await this.getMcpServers()
    const server = mcpServers[serverName]
    if (!server) {
      throw new Error(`MCP server ${serverName} not found`)
    }
    if (server.enabled === enabled) {
      return
    }
    mcpServers[serverName] = { ...server, enabled }
    await this.setMcpServers(mcpServers)
  }

  async setMcpEnabled(enabled: boolean): Promise<void> {
    this.mcpStore.set('mcpEnabled', enabled)
  }

  getMcpEnabled(): Promise<boolean> {
    return Promise.resolve(this.mcpStore.get('mcpEnabled') ?? DEFAULT_MCP_SERVERS.mcpEnabled)
  }

  getEnterpriseIdentityProfiles(): McpEnterpriseIdentityProfile[] {
    const profiles = this.mcpStore.get<McpEnterpriseIdentityProfile[]>(
      'enterpriseIdentityProfiles',
      []
    )
    return Array.isArray(profiles) ? profiles.map((profile) => ({ ...profile })) : []
  }

  setEnterpriseIdentityProfiles(profiles: McpEnterpriseIdentityProfile[]): void {
    this.mcpStore.set(
      'enterpriseIdentityProfiles',
      profiles.map((profile) => ({ ...profile, scopes: [...profile.scopes] }))
    )
  }

  async preparePluginUpdate(pluginId: string): Promise<void> {
    const snapshots = (this.mcpStore.get('pluginUpdateSnapshots') ?? {}) as Record<
      string,
      Record<string, MCPServerConfig>
    >
    const servers = await this.getMcpServers()
    const variableSnapshots = this.mcpStore.get<Record<string, Record<string, string | undefined>>>(
      'pluginUpdateVariableSnapshots',
      {}
    )
    this.mcpStore.set('pluginUpdateVariableSnapshots', {
      ...variableSnapshots,
      [pluginId]: Object.fromEntries(
        Object.values(servers)
          .filter((config) => config.ownerPluginId === pluginId && config.serverId)
          .map((config) => [
            config.serverId!,
            this.variableSecrets?.getWrapped(`mcpVariableBindings.${config.serverId}`)
          ])
      )
    })
    this.mcpStore.set('pluginUpdateSnapshots', {
      ...snapshots,
      [pluginId]: Object.fromEntries(
        Object.entries(servers).filter(([, config]) => config.ownerPluginId === pluginId)
      )
    })
  }

  async restorePluginUpdate(pluginId: string): Promise<void> {
    const snapshots = (this.mcpStore.get('pluginUpdateSnapshots') ?? {}) as Record<
      string,
      Record<string, MCPServerConfig>
    >
    const previous = snapshots[pluginId]
    if (!previous) throw new Error('MCP rollback snapshot is unavailable')
    const current = await this.getMcpServers()
    for (const [name, config] of Object.entries(previous)) {
      if (current[name] && current[name].ownerPluginId !== pluginId)
        throw new Error('MCP rollback would replace another owner')
      previous[name] = {
        ...config,
        enabled: false,
        configGeneration:
          Math.max(config.configGeneration ?? 1, current[name]?.configGeneration ?? 1) + 1
      }
    }
    const variableSnapshots = this.mcpStore.get<Record<string, Record<string, string | undefined>>>(
      'pluginUpdateVariableSnapshots',
      {}
    )
    for (const [serverId, wrapped] of Object.entries(variableSnapshots[pluginId] ?? {})) {
      if (wrapped && !this.variableSecrets) throw new Error('MCP credential storage is unavailable')
      this.variableSecrets?.restoreWrapped(`mcpVariableBindings.${serverId}`, wrapped)
    }
    await this.setMcpServers({
      ...Object.fromEntries(
        Object.entries(current).filter(([, config]) => config.ownerPluginId !== pluginId)
      ),
      ...previous
    })
  }

  commitPluginUpdate(pluginId: string): void {
    const snapshots = {
      ...((this.mcpStore.get('pluginUpdateSnapshots') ?? {}) as Record<
        string,
        Record<string, MCPServerConfig>
      >)
    }
    delete snapshots[pluginId]
    const variableSnapshots = {
      ...this.mcpStore.get<Record<string, unknown>>('pluginUpdateVariableSnapshots', {})
    }
    delete variableSnapshots[pluginId]
    this.mcpStore.set('pluginUpdateVariableSnapshots', variableSnapshots)
    this.mcpStore.set('pluginUpdateSnapshots', snapshots)
  }

  async addMcpServer(name: string, config: MCPServerConfig): Promise<boolean> {
    const mcpServers = await this.getMcpServers()
    const hostOwnedConfig = this.cloneServerConfig(config)
    delete hostOwnedConfig.serverId
    delete hostOwnedConfig.configGeneration
    delete hostOwnedConfig.bindingHash
    mcpServers[name] = this.normalizeServerConfig(
      name,
      hostOwnedConfig,
      new Set<string>(),
      false,
      new Set(this.getDefaultEnabledServerNames())
    )
    if (this.isBuiltInServer(name)) {
      this.unmarkBuiltInServerRemoved(name)
    }
    await this.setMcpServers(mcpServers)
    return true
  }

  getNpmRegistryCache(): INpmRegistryCache | undefined {
    return this.mcpStore.get('npmRegistryCache')
  }

  setNpmRegistryCache(cache: INpmRegistryCache): void {
    this.mcpStore.set('npmRegistryCache', cache)
  }

  isNpmRegistryCacheValid(): boolean {
    const cache = this.getNpmRegistryCache()
    if (!cache) return false
    const now = Date.now()
    const cacheAge = now - cache.lastChecked
    const CACHE_DURATION = 24 * 60 * 60 * 1000
    return cacheAge < CACHE_DURATION
  }

  getEffectiveNpmRegistry(): string | null {
    const customRegistry = this.getCustomNpmRegistry()
    if (customRegistry) {
      logger.info(`[NPM Registry] Using custom registry: ${customRegistry}`)
      return customRegistry
    }

    if (this.getAutoDetectNpmRegistry() && this.isNpmRegistryCacheValid()) {
      const cache = this.getNpmRegistryCache()
      if (cache?.registry) {
        logger.info(`[NPM Registry] Using cached registry: ${cache.registry}`)
        return cache.registry
      }
    }

    logger.info('[NPM Registry] No effective registry found, will use default or detect')
    return null
  }

  getCustomNpmRegistry(): string | undefined {
    return this.mcpStore.get('customNpmRegistry')
  }

  private normalizeNpmRegistryUrl(registry: string): string {
    let normalized = registry.trim()
    if (!normalized.endsWith('/')) {
      normalized += '/'
    }
    return normalized
  }

  setCustomNpmRegistry(registry: string | undefined): void {
    if (registry === undefined) {
      this.mcpStore.delete('customNpmRegistry')
    } else {
      const normalizedRegistry = this.normalizeNpmRegistryUrl(registry)
      this.mcpStore.set('customNpmRegistry', normalizedRegistry)
      logger.info(`[NPM Registry] Normalized custom registry: ${registry} -> ${normalizedRegistry}`)
    }
  }

  getAutoDetectNpmRegistry(): boolean {
    return this.mcpStore.get('autoDetectNpmRegistry') ?? true
  }

  setAutoDetectNpmRegistry(enabled: boolean): void {
    this.mcpStore.set('autoDetectNpmRegistry', enabled)
  }

  clearNpmRegistryCache(): void {
    this.mcpStore.delete('npmRegistryCache')
  }

  async removeMcpServer(name: string): Promise<void> {
    const mcpServers = await this.getMcpServers()
    const serverId = mcpServers[name]?.serverId
    if (serverId) this.variableSecrets?.restoreWrapped(`mcpVariableBindings.${serverId}`, undefined)
    delete mcpServers[name]
    if (this.isBuiltInServer(name)) {
      this.markBuiltInServerRemoved(name)
    }
    await this.setMcpServers(mcpServers)
  }

  getMcpVariableBindings(config: Partial<MCPServerConfig>): Record<string, string> {
    const resolve = config.ownerPluginId && this.pluginBindingResolvers.get(config.ownerPluginId)
    if (resolve) return resolve(config)
    if (!config.serverId) return {}
    const raw = this.variableSecrets?.get(`mcpVariableBindings.${config.serverId}`)
    if (!raw) return {}
    try {
      const stored = JSON.parse(raw)
      if (
        stored?.scope !== mcpVariableBindingScope(config) ||
        !stored.values ||
        typeof stored.values !== 'object' ||
        Array.isArray(stored.values)
      )
        return {}
      return Object.fromEntries(
        Object.entries(stored.values).filter(
          (entry): entry is [string, string] => typeof entry[1] === 'string'
        )
      )
    } catch {
      return {}
    }
  }

  setMcpVariableBindings(config: MCPServerConfig, values: Record<string, string>): void {
    if (!config.serverId || !this.variableSecrets)
      throw new Error('MCP credential storage is unavailable')
    if (
      Object.entries(values).some(
        ([name, value]) =>
          !config.environmentVariables?.includes(name) || !value || Buffer.byteLength(value) > 32768
      )
    )
      throw new Error('Invalid MCP variable binding')
    const wrapped = this.variableSecrets.wrap(
      JSON.stringify({
        scope: mcpVariableBindingScope(config),
        values: { ...this.getMcpVariableBindings(config), ...values }
      })
    )
    this.variableSecrets.setWrapped(`mcpVariableBindings.${config.serverId}`, wrapped)
  }

  async updateMcpServer(name: string, config: Partial<MCPServerConfig>): Promise<void> {
    const mcpServers = await this.getMcpServers()
    if (!mcpServers[name]) {
      throw new Error(`MCP server ${name} not found`)
    }
    const current = mcpServers[name]
    const merged = {
      ...current,
      ...config,
      serverId: current.serverId
    }
    const legacyConfig = merged as MCPServerConfig & { autoApprove?: unknown }
    delete legacyConfig.autoApprove
    legacyConfig.authorization = sanitizeMcpAuthorizationConfig(legacyConfig.authorization)
    mcpServers[name] = {
      ...legacyConfig,
      ...normalizeMcpServerIdentity(legacyConfig, current)
    }
    await this.setMcpServers(mcpServers)
  }

  async batchImportMcpServers(
    servers: Array<{
      name: string
      description: string
      package: string
      version?: string
      type?: MCPServerType
      args?: string[]
      env?: Record<string, string>
      enabled?: boolean
      source?: string
      [key: string]: unknown
    }>,
    options: {
      skipExisting?: boolean
      enableByDefault?: boolean
      overwriteExisting?: boolean
    } = {}
  ): Promise<{ imported: number; skipped: number; errors: string[] }> {
    const { skipExisting = true, enableByDefault = false, overwriteExisting = false } = options
    const result = {
      imported: 0,
      skipped: 0,
      errors: [] as string[]
    }

    const existingServers = await this.getMcpServers()

    for (const serverConfig of servers) {
      try {
        const serverName = this.generateUniqueServerName(serverConfig.package, existingServers)
        const existingServer = existingServers[serverName]

        if (existingServer && !overwriteExisting) {
          if (skipExisting) {
            logger.info(`Skipping existing MCP server: ${serverName}`)
            result.skipped++
            continue
          } else {
            result.errors.push(`Server ${serverName} already exists`)
            continue
          }
        }

        const mcpConfig: ExtendedMCPServerConfig = {
          name: serverConfig.name,
          description: serverConfig.description,
          args: serverConfig.args || [],
          env: serverConfig.env || {},
          enabled: serverConfig.enabled ?? enableByDefault,
          type: (serverConfig.type as MCPServerType) || 'stdio',
          package: serverConfig.package,
          version: serverConfig.version || 'latest',
          source: serverConfig.source as string | undefined,
          logo_url: serverConfig.logo_url as string | undefined,
          publisher: serverConfig.publisher as string | undefined,
          tags: serverConfig.tags as string[] | undefined,
          view_count: serverConfig.view_count as number | undefined
        }

        const success = await this.addMcpServer(serverName, mcpConfig as unknown as MCPServerConfig)
        if (success || overwriteExisting) {
          if (existingServer && overwriteExisting) {
            await this.updateMcpServer(serverName, mcpConfig as unknown as Partial<MCPServerConfig>)
            logger.info(`Updated MCP server: ${serverName}`)
          } else {
            logger.info(`Imported MCP server: ${serverName}`)
          }
          result.imported++
        } else {
          result.errors.push(`Failed to import server: ${serverName}`)
        }
      } catch (error) {
        const errorMsg = `Error importing server ${serverConfig.name}: ${error instanceof Error ? error.message : String(error)}`
        console.error(errorMsg)
        result.errors.push(errorMsg)
      }
    }

    logger.info(
      `MCP batch import completed. Imported: ${result.imported}, Skipped: ${result.skipped}, Errors: ${result.errors.length}`
    )

    return result
  }

  private generateUniqueServerName(
    packageName: string,
    existingServers: Record<string, MCPServerConfig>
  ): string {
    let baseName = packageName
      .replace(/[@/]/g, '-')
      .replace(/[^a-zA-Z0-9-_]/g, '')
      .toLowerCase()

    if (!existingServers[baseName]) {
      return baseName
    }

    let counter = 1
    let uniqueName = `${baseName}-${counter}`
    while (existingServers[uniqueName]) {
      counter++
      uniqueName = `${baseName}-${counter}`
    }

    return uniqueName
  }

  async findServerByPackage(packageName: string): Promise<string | null> {
    const servers = await this.getMcpServers()

    for (const [serverName, config] of Object.entries(servers)) {
      const extendedConfig = config as unknown as ExtendedMCPServerConfig
      if (extendedConfig.package === packageName) {
        return serverName
      }
    }

    return null
  }

  public onUpgrade(oldVersion: string | undefined): void {
    logger.info('onUpgrade', oldVersion)

    if (oldVersion && compare(oldVersion, '0.6.0', '<')) {
      try {
        const mcpServers = this.mcpStore.get<Record<string, MCPServerConfig>>('mcpServers', {})
        let hasChanges = false

        const hadFilesystem = !!mcpServers.filesystem
        const hadBuildInFileSystem = !!mcpServers.buildInFileSystem

        if (mcpServers.filesystem) {
          logger.info('Removing old filesystem MCP server (now provided via Agent tools)')
          delete mcpServers.filesystem
          hasChanges = true
        }

        if (mcpServers.buildInFileSystem) {
          logger.info('Removing buildInFileSystem MCP server (now provided via Agent tools)')
          delete mcpServers.buildInFileSystem
          hasChanges = true
        }

        if (hadFilesystem || hadBuildInFileSystem) {
          this.markBuiltInServerRemoved('buildInFileSystem')
        }

        if (hasChanges) {
          this.mcpStore.set('mcpServers', mcpServers)
          logger.info('Migration: filesystem MCP servers removed (now available via Agent tools)')
        }
      } catch (error) {
        console.error('Error occurred while migrating filesystem server:', error)
      }
    }

    if (oldVersion && compare(oldVersion, '0.3.5', '<')) {
      try {
        const mcpServers = this.mcpStore.get<Record<string, MCPServerConfig>>('mcpServers', {})
        const customPromptsServerName = 'deepchat-inmemory/custom-prompts-server'

        if (mcpServers[customPromptsServerName]) {
          logger.info('Detected old version custom-prompts-server, starting removal')
          delete mcpServers[customPromptsServerName]
          this.mcpStore.set('mcpServers', mcpServers)

          logger.info('Removal of custom-prompts-server completed')
        }
      } catch (error) {
        console.error('Error occurred while removing custom-prompts-server:', error)
      }
    }

    try {
      this.removeDeprecatedBuiltInServers(
        this.mcpStore.get<Record<string, MCPServerConfig>>('mcpServers', {})
      )
    } catch (error) {
      console.error('Error occurred while removing deprecated built-in MCP servers:', error)
    }

    try {
      this.updateStockMakersMcpVersion()
    } catch (error) {
      console.error('Error occurred while updating the stock MakersMCP version:', error)
    }

    try {
      const mcpServers = this.mcpStore.get<Record<string, MCPServerConfig>>('mcpServers', {})
      const removedBuiltInServers = new Set(this.getRemovedBuiltInServers())
      let hasChanges = false

      if (
        isMacOS() &&
        !mcpServers['deepchat/apple-server'] &&
        !removedBuiltInServers.has('deepchat/apple-server')
      ) {
        logger.info('Detected macOS platform, adding Apple system integration service')
        mcpServers['deepchat/apple-server'] = {
          ...(PLATFORM_SPECIFIC_SERVERS['deepchat/apple-server'] as MCPServerConfig),
          enabled: true
        }
        hasChanges = true
      }

      const serversToRemove: string[] = []
      for (const [serverName] of Object.entries(mcpServers)) {
        if (serverName === 'deepchat/apple-server' && !isMacOS()) {
          serversToRemove.push(serverName)
        }
      }

      for (const serverName of serversToRemove) {
        logger.info(`Removing service not supported on current platform: ${serverName}`)
        delete mcpServers[serverName]
        hasChanges = true
      }

      if (hasChanges) {
        this.mcpStore.set('mcpServers', mcpServers)
        logger.info('Platform-specific service upgrade completed')
      }
    } catch (error) {
      console.error('Error occurred while upgrading platform-specific services:', error)
    }

    this.mcpStore.delete('defaultServer')
    this.mcpStore.delete('defaultServers')
  }
}
