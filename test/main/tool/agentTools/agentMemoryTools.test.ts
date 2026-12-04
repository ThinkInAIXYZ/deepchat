import { describe, expect, it, vi } from 'vitest'
import { AGENT_MEMORY_MANUAL_CONTENT_MAX_CHARS } from '@shared/types/agent-memory'
import { resolveDeepChatSubagentCapability } from '@shared/lib/deepchatSubagents'

import { AgentMemoryToolHandler, MEMORY_TOOL_NAMES } from '@/tool/agentTools/agentMemoryTools'

const buildRuntimePort = (overrides: Record<string, unknown> = {}) =>
  ({
    resolveConversationSessionInfo: vi.fn().mockResolvedValue({
      sessionId: 'conv-1',
      agentId: 'deepchat',
      agentName: 'DeepChat',
      agentType: 'deepchat',
      providerId: 'openai',
      modelId: 'gpt-4.1',
      projectDir: '/workspace',
      permissionMode: 'full_access',
      generationSettings: null,
      disabledAgentTools: [],
      activeSkills: [],
      sessionKind: 'regular',
      parentSessionId: null,
      subagentMeta: null,
      subagentCapability: resolveDeepChatSubagentCapability({
        agentType: 'deepchat',
        sessionKind: 'regular',
        agentPolicyEnabled: false,
        slots: []
      })
    }),
    isMemoryEnabled: vi.fn().mockReturnValue(true),
    rememberMemory: vi.fn(),
    recallMemory: vi.fn(),
    forgetMemory: vi.fn().mockResolvedValue({ action: 'applied' }),
    ...overrides
  }) as any

describe('Agent memory tools', () => {
  it('rejects memory_remember content above the manual limit before invoking the runtime', async () => {
    const runtimePort = buildRuntimePort()
    const handler = new AgentMemoryToolHandler(runtimePort, runtimePort)

    await expect(
      handler.call(
        MEMORY_TOOL_NAMES.remember,
        { content: 'x'.repeat(AGENT_MEMORY_MANUAL_CONTENT_MAX_CHARS + 1) },
        'conversation-1'
      )
    ).rejects.toThrow()
    expect(runtimePort.rememberMemory).not.toHaveBeenCalled()
  })

  it('forwards a normalized commit boundary to the runtime owner', async () => {
    const order: string[] = []
    const rememberMemory = vi.fn().mockImplementation(async (...callArgs: unknown[]) => {
      const commit = callArgs[4] as (() => void) | undefined
      commit?.()
      order.push('target')
      return { action: 'created', id: 'mem-1' }
    })
    const forgetMemory = vi.fn().mockImplementation(async (...callArgs: unknown[]) => {
      const commit = callArgs[2] as (() => void) | undefined
      commit?.()
      order.push('target')
      return { action: 'applied' }
    })
    const runtimePort = buildRuntimePort({ rememberMemory, forgetMemory })
    const handler = new AgentMemoryToolHandler(runtimePort, runtimePort)
    const beforeMutation = vi.fn(() => {
      order.push('commit')
    })

    await handler.call(MEMORY_TOOL_NAMES.remember, { content: '  repo uses pnpm  ' }, 'conv-1', {
      beforeMutation
    })

    expect(beforeMutation).toHaveBeenCalledWith({
      content: 'repo uses pnpm',
      kind: 'semantic',
      importance: 0.7
    })
    expect(order).toEqual(['commit', 'target'])

    const journalError = new Error('journal unavailable')
    await expect(
      handler.call(MEMORY_TOOL_NAMES.forget, { memoryId: 'mem-1' }, 'conv-1', {
        beforeMutation: () => {
          throw journalError
        }
      })
    ).rejects.toBe(journalError)
    expect(runtimePort.forgetMemory).toHaveBeenCalledOnce()
    expect(order).toEqual(['commit', 'target'])
  })
})
