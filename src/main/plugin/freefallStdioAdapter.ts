import { FREEFALL_PLUGIN_ID } from '@shared/types/plugin'
import type { MCPServerConfig } from '@shared/types/mcp'
import type { PluginRuntimeAdapterInstance } from './runtimeSupervisor'

// The MCP transport owns the helper process. Pin its launch to the binary checked by the guard.
export class FreefallStdioAdapter implements PluginRuntimeAdapterInstance {
  constructor(private readonly binaryPath: string) {}

  async start(): Promise<{ configOverride: Partial<MCPServerConfig> }> {
    return {
      configOverride: {
        type: 'stdio',
        command: this.binaryPath,
        args: ['mcp', '--embedded'],
        env: { DEEPCHAT_PLUGIN_ID: FREEFALL_PLUGIN_ID },
        inheritEnv: 'minimal'
      }
    }
  }

  async stop(): Promise<void> {}
}
