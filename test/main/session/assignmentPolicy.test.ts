import { describe, expect, it, vi } from 'vitest'
import { SessionAssignmentPolicy } from '@/session/assignmentPolicy'

function createHarness() {
  const agents = new Map([
    ['deepchat', { id: 'deepchat', kind: 'deepchat' as const }],
    ['reviewer', { id: 'reviewer', kind: 'deepchat' as const }],
    ['claude-acp', { id: 'claude-acp', kind: 'acp' as const }]
  ])
  const catalog = {
    resolveAgent: vi.fn((agentId: string) => {
      const descriptor = agents.get(agentId)
      if (!descriptor) throw new Error(`Agent not found: ${agentId}`)
      return descriptor
    })
  }
  const configs = new Map<string, any>([
    [
      'deepchat',
      {
        defaultModelPreset: { providerId: 'anthropic', modelId: 'claude' },
        defaultProjectPath: '/agent-project',
        permissionMode: 'auto_approve',
        defaultToolMode: 'code',
        systemPrompt: 'Agent prompt',
        disabledAgentTools: ['find', 'write', 'write'],
        subagentEnabled: true
      }
    ],
    ['reviewer', {}]
  ])
  const config = {
    getDefaultModel: vi.fn(() => ({ providerId: 'openai', modelId: 'gpt-4' })),
    getDefaultProjectPath: vi.fn(() => '/global-project'),
    resolveDeepChatAgentConfig: vi.fn(async (agentId: string) => configs.get(agentId) ?? null),
    isModelAvailable: vi.fn(() => true)
  }
  return { policy: new SessionAssignmentPolicy(catalog, config), catalog, config, configs }
}

describe('SessionAssignmentPolicy', () => {
  it('forces ACP identity and requires a workdir', async () => {
    const { policy } = createHarness()

    await expect(
      policy.resolveCreateAssignment({
        agentId: 'claude-acp',
        projectDir: null,
        preserveExplicitNullProjectDir: true
      })
    ).rejects.toThrow('ACP agent requires selecting a workdir')

    await expect(
      policy.resolveCreateAssignment({
        agentId: 'claude-acp',
        providerId: 'ignored',
        modelId: 'ignored',
        projectDir: '/repo',
        disabledAgentTools: ['write'],
        preserveExplicitNullProjectDir: true
      })
    ).resolves.toMatchObject({
      agentId: 'claude-acp',
      agentType: 'acp',
      providerId: 'acp',
      modelId: 'claude-acp',
      disabledAgentTools: []
    })
  })

  it('uses the target model and prompt while intersecting cross-agent authority', async () => {
    const { policy, configs } = createHarness()
    configs.set('reviewer', {
      defaultModelPreset: { providerId: 'anthropic', modelId: 'claude-review' },
      permissionMode: 'default',
      systemPrompt: 'Reviewer prompt',
      disabledAgentTools: ['write', 'exec'],
      enabledSkillNames: ['skill-b']
    })

    await expect(
      policy.resolveSubagentAssignment({
        agentId: 'reviewer',
        parentAgentId: 'deepchat',
        targetAgentId: 'reviewer',
        projectDir: '/repo',
        providerId: 'openai',
        modelId: 'gpt-4',
        permissionMode: 'full_access',
        generationSettings: { systemPrompt: 'parent prompt', temperature: 0.4 },
        disabledAgentTools: ['read'],
        activeSkills: ['skill-a', 'skill-b', 'skill-c']
      })
    ).resolves.toEqual({
      agentId: 'reviewer',
      targetAgentId: 'reviewer',
      providerId: 'anthropic',
      modelId: 'claude-review',
      permissionMode: 'default',
      generationSettings: {
        systemPrompt: 'Reviewer prompt'
      },
      disabledAgentTools: ['exec', 'read', 'write'],
      activeSkills: ['skill-a', 'skill-b', 'skill-c'],
      toolModeOverride: null
    })
  })

  it.each([
    { providerId: 'anthropic', modelId: 'unavailable' },
    { providerId: '', modelId: 'claude-review' },
    { providerId: 'anthropic', modelId: '' }
  ])('rejects an unavailable target model without falling back: %j', async (defaultModelPreset) => {
    const { policy, configs, config } = createHarness()
    configs.set('reviewer', { defaultModelPreset })
    config.isModelAvailable.mockReturnValue(false)

    await expect(
      policy.resolveSubagentAssignment({
        agentId: 'reviewer',
        parentAgentId: 'deepchat',
        projectDir: '/repo',
        providerId: 'openai',
        modelId: 'gpt-4'
      })
    ).rejects.toThrow('Subagent reviewer default model is unavailable.')
  })

  it('preserves frozen execution settings while applying the current target permission policy', async () => {
    const { policy, configs, config } = createHarness()
    configs.set('reviewer', {
      defaultModelPreset: { providerId: 'anthropic', modelId: 'changed-model' },
      systemPrompt: 'Changed prompt',
      permissionMode: 'default'
    })
    config.isModelAvailable.mockReturnValue(false)

    await expect(
      policy.resolveSubagentAssignment({
        agentId: 'reviewer',
        parentAgentId: 'deepchat',
        projectDir: '/repo',
        providerId: 'openai',
        modelId: 'frozen-model',
        permissionMode: 'full_access',
        generationSettings: { systemPrompt: 'Frozen prompt', temperature: 0.4 },
        preserveExecutionConfig: true
      })
    ).resolves.toMatchObject({
      providerId: 'openai',
      modelId: 'frozen-model',
      generationSettings: { systemPrompt: 'Frozen prompt', temperature: 0.4 },
      permissionMode: 'default'
    })
  })

  it('never elevates parent authority for cross-agent subagents', async () => {
    const { policy, configs } = createHarness()

    await expect(
      policy.resolveSubagentAssignment({
        agentId: 'reviewer',
        parentAgentId: 'deepchat',
        targetAgentId: 'reviewer',
        projectDir: '/repo',
        providerId: 'openai',
        modelId: 'gpt-4',
        permissionMode: 'default'
      })
    ).resolves.toMatchObject({ permissionMode: 'default' })

    configs.set('reviewer', { permissionMode: 'full_access' })
    await expect(
      policy.resolveSubagentAssignment({
        agentId: 'reviewer',
        parentAgentId: 'deepchat',
        targetAgentId: 'reviewer',
        projectDir: '/repo',
        providerId: 'openai',
        modelId: 'gpt-4',
        permissionMode: 'auto_approve'
      })
    ).resolves.toMatchObject({ permissionMode: 'auto_approve' })

    configs.set('reviewer', { permissionMode: 'default' })
    await expect(
      policy.resolveSubagentAssignment({
        agentId: 'reviewer',
        parentAgentId: 'deepchat',
        targetAgentId: 'reviewer',
        projectDir: '/repo',
        providerId: 'openai',
        modelId: 'gpt-4',
        permissionMode: 'full_access'
      })
    ).resolves.toMatchObject({ permissionMode: 'default' })
  })
})
