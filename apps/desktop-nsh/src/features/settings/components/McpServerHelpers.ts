import type { MCPServerConfig, McpAuthorizationMode } from '@shared/types/mcp'
import { tr } from '../../../ui'

export type McpTransportType = 'stdio' | 'http' | 'sse' | 'inmemory'

export interface McpServerItem {
  name: string
  config: MCPServerConfig
  running: boolean
  isBuiltIn: boolean
  isManaged: boolean
}

const KNOWN_INMEMORY_I18N_NAMES = new Set([
  'bochaSearch',
  'buildInFileSystem',
  'braveSearch',
  'contextSearch',
  'difyKnowledge',
  'ragflowKnowledge',
  'fastGptKnowledge',
  'builtinKnowledge',
  'deepchat-inmemory/custom-prompts-server',
  'deepchat-inmemory/deep-research-server',
  'deepchat-inmemory/auto-prompting-server',
  'deepchat-inmemory/conversation-search-server',
  'deepchat/apple-server'
])

const KNOWN_PRESET_I18N_NAMES = new Set(['webrouter'])

export function getLocalizedServerName(item: Pick<McpServerItem, 'name' | 'isBuiltIn'>): string {
  if (item.isBuiltIn && KNOWN_INMEMORY_I18N_NAMES.has(item.name)) {
    return tr(`mcp.inmemory.${item.name}.name`)
  }
  if (KNOWN_PRESET_I18N_NAMES.has(item.name)) {
    return tr(`mcp.presets.${item.name}.name`)
  }
  return item.name
}

export function getLocalizedServerDescription(
  item: Pick<McpServerItem, 'name' | 'isBuiltIn' | 'config'>
): string {
  if (item.isBuiltIn && KNOWN_INMEMORY_I18N_NAMES.has(item.name)) {
    return tr(`mcp.inmemory.${item.name}.desc`)
  }
  if (KNOWN_PRESET_I18N_NAMES.has(item.name) && !item.config.descriptions) {
    return tr(`mcp.presets.${item.name}.desc`)
  }
  return item.config.descriptions || ''
}

export function formatKeyValueHeaders(headers?: Record<string, string>): string {
  if (!headers) return ''
  return Object.entries(headers)
    .map(([key, value]) => `${key}=${value}`)
    .join('\n')
}

export function parseKeyValueHeaders(raw: string): {
  headers: Record<string, string>
  valid: boolean
} {
  const headers: Record<string, string> = {}
  if (!raw.trim()) return { headers, valid: true }
  for (const line of raw.split(/\r?\n/)) {
    const trimmed = line.trim()
    if (!trimmed) continue
    const eqIndex = trimmed.indexOf('=')
    if (eqIndex <= 0) return { headers: {}, valid: false }
    const key = trimmed.slice(0, eqIndex).trim()
    const value = trimmed.slice(eqIndex + 1).trim()
    if (!key) return { headers: {}, valid: false }
    headers[key] = value
  }
  return { headers, valid: true }
}

export function formatEnvJson(env?: Record<string, unknown>): string {
  if (!env || Object.keys(env).length === 0) return '{}'
  try {
    return JSON.stringify(env, null, 2)
  } catch {
    return '{}'
  }
}

export function parseEnvJson(raw: string): { env: Record<string, unknown>; valid: boolean } {
  const trimmed = raw.trim()
  if (!trimmed) return { env: {}, valid: true }
  try {
    const parsed = JSON.parse(trimmed)
    if (parsed && typeof parsed === 'object' && !Array.isArray(parsed)) {
      return { env: parsed as Record<string, unknown>, valid: true }
    }
    return { env: {}, valid: false }
  } catch {
    return { env: {}, valid: false }
  }
}

export interface ParsedJsonImportResult {
  serverName: string
  type: McpTransportType
  command: string
  args: string[]
  env: Record<string, unknown>
  baseUrl: string
  customHeaders: Record<string, string>
  descriptions: string
  icons: string
  authorizationMode: McpAuthorizationMode
}

export function parseMcpJsonSnippet(raw: string): ParsedJsonImportResult {
  const parsed = JSON.parse(raw) as Record<string, unknown>
  const map =
    parsed.mcpServers && typeof parsed.mcpServers === 'object'
      ? (parsed.mcpServers as Record<string, Record<string, unknown>>)
      : (parsed as Record<string, Record<string, unknown>>)

  const entries = Object.entries(map).filter(([, v]) => v && typeof v === 'object')
  if (entries.length === 0) {
    throw new Error('No MCP servers found in JSON')
  }
  const [serverName, cfg] = entries[0]
  const baseUrl = String(cfg.url ?? cfg.baseUrl ?? '')
  const rawType = typeof cfg.type === 'string' ? cfg.type : ''
  const validTypes: McpTransportType[] = ['stdio', 'http', 'sse', 'inmemory']
  const type: McpTransportType = validTypes.includes(rawType as McpTransportType)
    ? (rawType as McpTransportType)
    : baseUrl
      ? 'http'
      : 'stdio'

  const rawHeaders = (cfg.customHeaders ?? cfg.headers) as Record<string, string> | undefined
  const auth = cfg.authorization as { mode?: McpAuthorizationMode } | undefined

  return {
    serverName,
    type,
    command: String(cfg.command ?? (type === 'stdio' ? 'npx' : '')),
    args: Array.isArray(cfg.args) ? cfg.args.map((a) => String(a)) : [],
    env:
      cfg.env && typeof cfg.env === 'object' && !Array.isArray(cfg.env)
        ? (cfg.env as Record<string, unknown>)
        : {},
    baseUrl,
    customHeaders: rawHeaders && typeof rawHeaders === 'object' ? rawHeaders : {},
    descriptions: String(cfg.descriptions ?? cfg.description ?? ''),
    icons: String(cfg.icons ?? '🔌'),
    authorizationMode: auth?.mode ?? 'interactive'
  }
}

export function formatServerSummaryCommand(config: MCPServerConfig): string {
  if (config.type === 'http' || config.type === 'sse') {
    return config.baseUrl || '-'
  }
  const parts = [config.command, ...(config.args ?? [])].filter(Boolean)
  return parts.join(' ') || '-'
}
