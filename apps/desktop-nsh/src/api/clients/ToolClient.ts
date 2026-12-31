import type { DeepchatBridge } from '@shared/contracts/bridge'
import * as routes from '@shared/contracts/routes/tools.routes'
import type { ToolMode } from '@shared/toolMode'
import { getDeepchatBridge } from './core'

export interface ConfigurableAgentToolDefinitionsContext {
  enabledMcpTools?: string[]
  disabledAgentTools?: string[]
  chatMode?: 'agent' | 'acp agent'
  supportsVision?: boolean
  agentWorkspacePath?: string | null
  conversationId?: string
  toolMode?: ToolMode
  agentId?: string
  providerId?: string
  modelId?: string
}

export function createToolClient(bridge: DeepchatBridge = getDeepchatBridge()) {
  async function getConfigurableAgentToolDefinitions(
    context: ConfigurableAgentToolDefinitionsContext
  ) {
    const result = await bridge.invoke(routes.toolsListDefinitionsRoute.name, context)
    return result.tools
  }

  return {
    getConfigurableAgentToolDefinitions
  }
}

export type ToolClient = ReturnType<typeof createToolClient>
