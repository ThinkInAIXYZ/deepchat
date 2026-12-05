import logger from '@shared/logger'
import type { MCPServerConfig, McpEnterpriseIdentityProfile } from '@shared/types/mcp'
import type { BuiltinKnowledgeConfig } from '@shared/types/knowledge'
import ElectronStore from 'electron-store'
// app is used in DEFAULT_INMEMORY_SERVERS but removed buildInFileSystem
// import { app } from 'electron'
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

// NPM Registry cache interface
export interface INpmRegistryCache {
  registry: string
  lastChecked: number
  isAutoDetect: boolean
}

// MCP settings interface
interface IMcpSettings {
  mcpServers: Record<string, MCPServerConfig>
  defaultServer?: string
  defaultServers?: string[]
  mcpEnabled: boolean // Add MCP enabled status field
  npmRegistryCache?: INpmRegistryCache // NPM registry cache
  customNpmRegistry?: string // User custom NPM registry
  autoDetectNpmRegistry?: boolean // Whether to enable auto detection
  removedBuiltInServers?: string[] // Track built-in servers removed by user
  enterpriseIdentityProfiles?: McpEnterpriseIdentityProfile[]
  [key: string]: unknown // Allow arbitrary keys
}
export type MCPServerType = 'stdio' | 'sse' | 'inmemory' | 'http'

// Extended MCP server config with additional properties for ModelScope sync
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

// Check current system platform
function isMacOS(): boolean {
  return process.platform === 'darwin'
}

function isWindows(): boolean {
  return process.platform === 'win32'
}

function isLinux(): boolean {
  return process.platform === 'linux'
}

// Platform-specific MCP server configurations
const PLATFORM_SPECIFIC_SERVERS: Record<string, Omit<MCPServerConfig, 'enabled'>> = {
  // macOS specific services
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

  // Windows specific services (reserved)
  ...(isWindows()
    ? {
        // 'deepchat-inmemory/windows-server': {
        //   args: [],
        //   descriptions: 'DeepChat built-in Windows system integration service (Windows only)',
        //   icons: '🪟',
        //   type: 'inmemory' as MCPServerType,
        //   command: 'deepchat-inmemory/windows-server',
        //   env: {},
        //   disable: false
        // }
      }
    : {}),

  // Linux specific services (reserved)
  ...(isLinux()
    ? {
        // 'deepchat-inmemory/linux-server': {
        //   args: [],
        //   descriptions: 'DeepChat built-in Linux system integration service (Linux only)',
        //   icons: '🐧',
        //   type: 'inmemory' as MCPServerType,
        //   command: 'deepchat-inmemory/linux-server',
        //   env: {},
        //   disable: false
        // }
      }
    : {})
}

// Extract inmemory type services as constants
const DEFAULT_INMEMORY_SERVERS: Record<string, Omit<MCPServerConfig, 'enabled'>> = {
  // buildInFileSystem has been removed - filesystem capabilities are now provided via Agent tools
  bochaSearch: {
    args: [],
    descriptions: 'DeepChat内置博查搜索服务',
    icons: '🔍',
    type: 'inmemory' as MCPServerType,
    command: 'bochaSearch',
    env: {
      apiKey: 'YOUR_BOCHA_API_KEY' // User needs to provide actual API Key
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
      apiKey: 'YOUR_BRAVE_API_KEY' // User needs to provide actual API Key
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
  // Merge platform-specific services
  ...PLATFORM_SPECIFIC_SERVERS
}

const DEFAULT_ENABLED_SERVER_NAMES = isMacOS() ? ['deepchat/apple-server'] : []

const DEFAULT_MCP_SERVERS = {
  mcpServers: {
    // First define built-in MCP servers
    ...DEFAULT_INMEMORY_SERVERS,
    // Then default third-party MCP servers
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
    webrouter: {
      command: 'uvx',
      args: ['--python', '>=3.11', '--from', 'webrouter[mcp]', 'web-router-mcp'],
      env: {},
      descriptions:
        'WebRouter MCP: web search and page extraction (search, extract) routed across many search and scraping backends, falling back to another backend when one fails. No API key required. Runs locally with uvx. To add backends, set their keys as environment variables of this server, such as TAVILY_API_KEY, EXA_API_KEY or FIRECRAWL_API_KEY; calls to a keyed backend are billed by that provider. Docs: https://docs.webrouter.net.',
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
    }
  } satisfies Record<string, Omit<MCPServerConfig, 'enabled'>>,
  mcpEnabled: false // MCP functionality is disabled by default
}
const BUILT_IN_SERVER_NAMES = new Set<string>(Object.keys(DEFAULT_MCP_SERVERS.mcpServers))
// This part of MCP has system logic to determine whether to enable, not controlled by user configuration, but by software environment
export const SYSTEM_INMEM_MCP_SERVERS: Record<string, MCPServerConfig> = {
  // custom-prompts-server has been removed, now provides prompt functionality through config data source
}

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
    // Initialize MCP settings storage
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
      if (servers[serverName]) {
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

  // Get MCP server configuration
  async getMcpServers(): Promise<Record<string, MCPServerConfig>> {
    const storedServers = this.removeDeprecatedBuiltInServers(
      this.mcpStore.get<Record<string, MCPServerConfig>>(
        'mcpServers',
        this.buildDefaultServerConfigs()
      )
    )
    const legacyEnabledServers = this.resolveLegacyEnabledServers()
    const legacyKeysPresent =
      Boolean(this.mcpStore.has?.('defaultServer')) ||
      Boolean(this.mcpStore.has?.('defaultServers'))
    const defaultEnabledServers = new Set(this.getDefaultEnabledServerNames())

    // 检查并补充缺少的inmemory服务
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
    let hasChanges =
      legacyEnabledServers.size > 0 ||
      legacyKeysPresent ||
      Boolean(this.mcpStore.get<Record<string, MCPServerConfig>>('mcpServers', {}).powerpack)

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

    // 遍历所有默认的inmemory服务，确保它们都存在
    // Note: buildInFileSystem is excluded as it's now provided via Agent tools
    for (const [serverName, serverConfig] of Object.entries(DEFAULT_INMEMORY_SERVERS)) {
      ensureBuiltInServerExists(serverName, serverConfig)
    }

    // 确保 DEFAULT_MCP_SERVERS 中定义的服务存在
    for (const [serverName, serverConfig] of Object.entries(DEFAULT_MCP_SERVERS.mcpServers)) {
      ensureBuiltInServerExists(serverName, serverConfig)
    }

    // 移除不支持当前平台的服务
    const serversToRemove: string[] = []
    for (const [serverName, serverConfig] of Object.entries(updatedServers)) {
      if (serverConfig.type === 'inmemory') {
        // 检查是否为平台特有服务
        if (serverName === 'deepchat/apple-server' && !isMacOS()) {
          serversToRemove.push(serverName)
        }
        // 可以在这里添加其他平台特有服务的检查
        // if (serverName === 'deepchat-inmemory/windows-server' && !isWindows()) {
        //   serversToRemove.push(serverName)
        // }
        // if (serverName === 'deepchat-inmemory/linux-server' && !isLinux()) {
        //   serversToRemove.push(serverName)
        // }
      }
    }

    // 移除不支持的平台特有服务
    for (const serverName of serversToRemove) {
      logger.info(`Removing service not supported on current platform: ${serverName}`)
      delete updatedServers[serverName]
      hasChanges = true
    }

    // 移除不兼容的服务
    if (!isBuiltinKnowledgeSupported()) {
      console.warn(
        'Built-in knowledge base service is not supported in current environment, removing related services'
      )
      delete updatedServers.builtinKnowledge
      hasChanges = true
    }

    // 如果有变化，更新存储
    if (
      hasChanges ||
      Object.keys(updatedServers).length !== Object.keys(storedServers).length ||
      Object.entries(updatedServers).some(
        ([serverName, config]) =>
          JSON.stringify(storedServers[serverName]) !== JSON.stringify(config)
      )
    ) {
      this.mcpStore.set('mcpServers', updatedServers)
      this.mcpStore.delete('defaultServer')
      this.mcpStore.delete('defaultServers')
    }

    return Promise.resolve(updatedServers)
  }

  // 设置MCP服务器配置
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

  // 设置MCP启用状态
  async setMcpEnabled(enabled: boolean): Promise<void> {
    this.mcpStore.set('mcpEnabled', enabled)
  }

  // 获取MCP启用状态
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

  /** Keep rollback material with MCP settings, never in plugin metadata or renderer state. */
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

  // 添加MCP服务器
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

  // 获取NPM Registry缓存
  getNpmRegistryCache(): INpmRegistryCache | undefined {
    return this.mcpStore.get('npmRegistryCache')
  }

  // 设置NPM Registry缓存
  setNpmRegistryCache(cache: INpmRegistryCache): void {
    this.mcpStore.set('npmRegistryCache', cache)
  }

  // 检查缓存是否有效（24小时内）
  isNpmRegistryCacheValid(): boolean {
    const cache = this.getNpmRegistryCache()
    if (!cache) return false
    const now = Date.now()
    const cacheAge = now - cache.lastChecked
    const CACHE_DURATION = 24 * 60 * 60 * 1000 // 24小时
    return cacheAge < CACHE_DURATION
  }

  // 获取有效的NPM Registry（按优先级：自定义源 > 缓存 > 默认）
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

  // 获取自定义NPM Registry
  getCustomNpmRegistry(): string | undefined {
    return this.mcpStore.get('customNpmRegistry')
  }

  // 标准化NPM Registry URL
  private normalizeNpmRegistryUrl(registry: string): string {
    let normalized = registry.trim()
    if (!normalized.endsWith('/')) {
      normalized += '/'
    }
    return normalized
  }

  // 设置自定义NPM Registry
  setCustomNpmRegistry(registry: string | undefined): void {
    if (registry === undefined) {
      this.mcpStore.delete('customNpmRegistry')
    } else {
      const normalizedRegistry = this.normalizeNpmRegistryUrl(registry)
      this.mcpStore.set('customNpmRegistry', normalizedRegistry)
      logger.info(`[NPM Registry] Normalized custom registry: ${registry} -> ${normalizedRegistry}`)
    }
  }

  // 获取自动检测NPM Registry设置
  getAutoDetectNpmRegistry(): boolean {
    return this.mcpStore.get('autoDetectNpmRegistry') ?? true
  }

  // 设置自动检测NPM Registry
  setAutoDetectNpmRegistry(enabled: boolean): void {
    this.mcpStore.set('autoDetectNpmRegistry', enabled)
  }

  // 清除NPM Registry缓存
  clearNpmRegistryCache(): void {
    this.mcpStore.delete('npmRegistryCache')
  }

  // 移除MCP服务器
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

  // 更新MCP服务器配置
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

  /**
   * Batch import MCP servers from external source (like ModelScope)
   * @param servers - Array of MCP server configs to import
   * @param options - Import options
   * @returns Promise<{ imported: number; skipped: number; errors: string[] }>
   */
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
        // Generate unique server name based on package name
        const serverName = this.generateUniqueServerName(serverConfig.package, existingServers)
        const existingServer = existingServers[serverName]

        // Check if server already exists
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

        // Create MCP server config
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

        // Add or update the server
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

  /**
   * Generate a unique server name based on package name
   * @param packageName - The package name to base the server name on
   * @param existingServers - Existing servers to check against
   * @returns Unique server name
   */
  private generateUniqueServerName(
    packageName: string,
    existingServers: Record<string, MCPServerConfig>
  ): string {
    // Clean up package name to create a suitable server name
    let baseName = packageName
      .replace(/[@/]/g, '-')
      .replace(/[^a-zA-Z0-9-_]/g, '')
      .toLowerCase()

    // If the base name doesn't exist, use it directly
    if (!existingServers[baseName]) {
      return baseName
    }

    // If it exists, append a number suffix
    let counter = 1
    let uniqueName = `${baseName}-${counter}`
    while (existingServers[uniqueName]) {
      counter++
      uniqueName = `${baseName}-${counter}`
    }

    return uniqueName
  }

  /**
   * Check if a server with given package already exists
   * @param packageName - Package name to check
   * @returns Promise<string | null> - Returns server name if exists, null otherwise
   */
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

    // Migrate filesystem/buildInFileSystem servers - these are now provided via Agent tools
    // Remove for all versions < 0.6.0
    if (oldVersion && compare(oldVersion, '0.6.0', '<')) {
      try {
        const mcpServers = this.mcpStore.get<Record<string, MCPServerConfig>>('mcpServers', {})
        let hasChanges = false

        // Check if servers exist before deletion (for tracking)
        const hadFilesystem = !!mcpServers.filesystem
        const hadBuildInFileSystem = !!mcpServers.buildInFileSystem

        // Remove old filesystem server
        if (mcpServers.filesystem) {
          logger.info('Removing old filesystem MCP server (now provided via Agent tools)')
          delete mcpServers.filesystem
          hasChanges = true
        }

        // Remove buildInFileSystem server
        if (mcpServers.buildInFileSystem) {
          logger.info('Removing buildInFileSystem MCP server (now provided via Agent tools)')
          delete mcpServers.buildInFileSystem
          hasChanges = true
        }

        // Mark as removed for tracking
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

    // 移除 custom-prompts-server 服务（版本 < 0.3.5）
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

    // 升级后检查并添加平台特有服务
    try {
      const mcpServers = this.mcpStore.get<Record<string, MCPServerConfig>>('mcpServers', {})
      const removedBuiltInServers = new Set(this.getRemovedBuiltInServers())
      let hasChanges = false

      // 检查是否需要添加平台特有服务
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

      // 移除不支持当前平台的服务
      const serversToRemove: string[] = []
      for (const [serverName] of Object.entries(mcpServers)) {
        if (serverName === 'deepchat/apple-server' && !isMacOS()) {
          serversToRemove.push(serverName)
        }
        // 可以在这里添加其他平台特有服务的检查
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
