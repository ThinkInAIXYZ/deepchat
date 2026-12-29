export const NOWLEDGE_PLUGIN_ID = 'com.deepchat.plugins.nowledge-mem'
export const NOWLEDGE_MCP_SERVER_ID = 'nowledge-mem-connection'

export interface NowledgeConnectionInput {
  baseUrl: string
  apiBaseUrl?: string
  mcpUrl?: string
  timeout: number
  apiKey?: string
  legacySource?: 'export' | 'mcp'
  replace?: boolean
}

export interface NowledgeConnection {
  baseUrl: string
  apiBaseUrl: string
  mcpUrl: string
  timeout: number
  verifiedAt: number
  hasApiKey: boolean
}

export interface NowledgePluginState {
  activationFailed?: boolean
  connection: NowledgeConnection | null
  legacy: Array<{
    source: 'export' | 'mcp'
    baseUrl: string
    apiBaseUrl: string
    mcpUrl: string
    hasApiKey: boolean
  }>
}

export const isNowledgeMachineLocalSetting = (key: string): boolean =>
  key === 'nowledgeMemPlugin' || key === 'nowledgeMem' || key.startsWith('nowledgeMem.')

export interface NowledgeExportInput {
  sessionId: string
  apiBaseUrl: string
}
