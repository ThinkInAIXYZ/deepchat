import { describe, expect, it } from 'vitest'
import {
  createPersistedMcpToolResult,
  getToolUiResourceUri,
  getToolVisibility
} from '@/mcp/resultProjection'
import type { MCPServerConfig, Tool } from '@shared/types/mcp'

const config: MCPServerConfig = {
  command: 'node',
  args: [],
  env: {},
  descriptions: '',
  icons: '',
  enabled: true,
  type: 'stdio',
  serverId: '3e07aed8-9581-4e88-bf63-b46a9e17c921',
  configGeneration: 2,
  bindingHash: 'binding'
}

const createTool = (_meta?: Record<string, unknown>): Tool => ({
  name: 'chart',
  inputSchema: { type: 'object', properties: {} },
  _meta
})

describe('MCP result projection', () => {
  it('treats malformed App metadata as inert while preserving ordinary results', () => {
    const tool = createTool({
      ui: { resourceUri: 'https://example.com/app.html' },
      'ui/resourceUri': 'ui://legacy/index.html'
    })
    const persisted = createPersistedMcpToolResult({
      tool,
      config,
      serverName: 'fixture',
      result: { content: [{ type: 'text', text: 'ordinary result' }] }
    })

    expect(getToolUiResourceUri(tool)).toBeUndefined()
    expect(persisted).toMatchObject({
      content: [{ type: 'text', text: 'ordinary result' }]
    })
    expect(persisted?.app).toBeUndefined()
    expect(persisted?.truncated).toBeUndefined()
  })

  it('does not elevate an explicitly malformed visibility declaration', () => {
    expect(getToolVisibility(createTool())).toEqual(['model', 'app'])
    expect(getToolVisibility(createTool({ ui: { visibility: [] } }))).toEqual([])
    expect(
      getToolVisibility(createTool({ ui: { visibility: ['model', 'unknown', 'model'] } }))
    ).toEqual(['model'])
  })
})
