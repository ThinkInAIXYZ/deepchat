import type { DeepchatBridge } from '@shared/contracts/bridge'
import * as routes from '@shared/contracts/routes/tools.routes'
import { getDeepchatBridge } from './core'

export function createToolClient(bridge: DeepchatBridge = getDeepchatBridge()) {
  async function getConfigurableAgentToolDefinitions(context: {
    enabledMcpTools?: string[]
    disabledAgentTools?: string[]
    chatMode?: 'agent' | 'acp agent'
    supportsVision?: boolean
    agentWorkspacePath?: string | null
    conversationId?: string
  }) {
    const result = await bridge.invoke(routes.toolsListDefinitionsRoute.name, context)
    return result.tools
  }

  return {
    getConfigurableAgentToolDefinitions
  }
}

export type ToolClient = ReturnType<typeof createToolClient>
