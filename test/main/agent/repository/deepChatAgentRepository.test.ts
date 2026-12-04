import { describe, expect, it } from 'vitest'
import { DeepChatAgentRepository } from '@/agent/repository/deepChatAgentRepository'

function createRepository(sqlitePresenter: any): DeepChatAgentRepository {
  return new DeepChatAgentRepository({
    rows: sqlitePresenter.agentsTable,
    listSessionIdsByAgent: (agentId) =>
      (sqlitePresenter.newSessionsTable?.list({ agentId, includeSubagents: true }) ?? []).map(
        (session: { id: string }) => session.id
      ),
    retireMemoryNamespace: (agentId) =>
      (sqlitePresenter.agentMemoryTable?.retireAgentMemoryNamespace(agentId) ?? 0) +
      (sqlitePresenter.agentMemoryDirectiveTable?.retireDirectiveNamespace(agentId) ?? 0),
    clearMemoryAuditByAgent: (agentId) =>
      sqlitePresenter.agentMemoryAuditTable?.clearByAgent(agentId) ?? 0,
    transaction: (operation) =>
      sqlitePresenter.getDatabase?.().transaction(operation)() ?? operation()
  })
}

function createMutableRepository(initialRows: any[] = []) {
  const rows = new Map(initialRows.map((row) => [row.id, row]))
  const agentsTable = {
    get: (id: string) => rows.get(id),
    list: () => [...rows.values()],
    create: (input: any) => {
      const now = Date.now()
      rows.set(input.id, {
        id: input.id,
        agent_type: input.agentType,
        source: input.source,
        name: input.name,
        enabled: input.enabled ? 1 : 0,
        protected: input.protected ? 1 : 0,
        description: input.description ?? null,
        icon: input.icon ?? null,
        avatar_json: input.avatarJson ?? null,
        config_json: input.configJson ?? null,
        state_json: null,
        created_at: now,
        updated_at: Date.now()
      })
    },
    update: (id: string, input: any) => {
      const current = rows.get(id)
      if (!current) return
      rows.set(id, {
        ...current,
        name: input.name ?? current.name,
        enabled: input.enabled === undefined ? current.enabled : input.enabled ? 1 : 0,
        description: input.description === undefined ? current.description : input.description,
        icon: input.icon === undefined ? current.icon : input.icon,
        avatar_json: input.avatarJson === undefined ? current.avatar_json : input.avatarJson,
        config_json: input.configJson === undefined ? current.config_json : input.configJson,
        updated_at: Date.now()
      })
    },
    delete: (id: string) => rows.delete(id)
  }

  return {
    repository: createRepository({ agentsTable }),
    rows
  }
}

describe('DeepChatAgentRepository', () => {
  it('persists independent orchestration defaults and retains them while Subagents are disabled', () => {
    const { repository } = createMutableRepository()
    repository.ensureBuiltin({ config: { defaultOrchestrationPolicy: 'proactive' } })
    const legacy = repository.create({ name: 'Legacy' })
    const configured = repository.create({
      name: 'Proactive',
      config: { defaultOrchestrationPolicy: 'proactive' }
    })

    expect(repository.resolveConfig(legacy.id).defaultOrchestrationPolicy).toBe('explicit')
    expect(repository.resolveConfig(configured.id).defaultOrchestrationPolicy).toBe('proactive')
    expect(repository.listResolvedConfigs()).toContainEqual({
      agentId: configured.id,
      config: expect.objectContaining({ defaultOrchestrationPolicy: 'proactive' })
    })

    repository.update(configured.id, { config: { subagentEnabled: false } })
    expect(repository.resolveConfig(configured.id)).toMatchObject({
      subagentEnabled: false,
      defaultOrchestrationPolicy: 'proactive'
    })
    repository.update(configured.id, { config: { defaultOrchestrationPolicy: 'explicit' } })
    expect(repository.getConfig(configured.id)?.defaultOrchestrationPolicy).toBe('explicit')
  })

  it('does not clear memory or audit rows for protected or non-DeepChat agents', () => {
    const cases = [
      { agentType: 'deepchat', protected: 1 },
      { agentType: 'acp', protected: 0 }
    ]

    for (const testCase of cases) {
      const agent = {
        id: 'writer',
        agent_type: testCase.agentType,
        source: 'manual',
        name: 'Writer',
        enabled: 1,
        protected: testCase.protected,
        description: null,
        icon: null,
        avatar_json: null,
        config_json: '{}',
        state_json: null,
        created_at: 1,
        updated_at: 1
      }
      const memories = new Map<string, string>([['m1', 'writer']])
      const audits = new Map<string, string>([['a1', 'writer']])
      const sqlitePresenter = {
        getDatabase: () => ({
          transaction: (callback: () => boolean) => callback
        }),
        agentsTable: {
          get: () => agent,
          delete: () => {
            throw new Error('should not delete')
          }
        },
        agentMemoryTable: {
          retireAgentMemoryNamespace: () => {
            memories.clear()
            return 1
          }
        },
        agentMemoryAuditTable: {
          clearByAgent: () => {
            audits.clear()
            return 1
          }
        },
        newSessionsTable: {
          list: () => []
        }
      }
      const repository = createRepository(sqlitePresenter)

      expect(repository.delete('writer')).toBe(false)
      expect(memories.has('m1')).toBe(true)
      expect(audits.has('a1')).toBe(true)
    }
  })

  it('fails closed when a stored custom Agent config is unreadable', () => {
    const { repository, rows } = createMutableRepository()
    repository.ensureBuiltin({ config: { subagentEnabled: false } })
    const created = repository.create({ name: 'Unreadable' })
    rows.get(created.id).config_json = '{broken'

    expect(repository.getConfig(created.id)).toBeNull()
    expect(repository.resolveConfig(created.id)).toMatchObject({
      subagentEnabled: true,
      subagents: []
    })
    expect(repository.listResolvedConfigs()).toContainEqual({
      agentId: created.id,
      config: expect.objectContaining({ subagentEnabled: true, subagents: [] })
    })
  })

  it('rejects enabled DeepChat Agent writes without a valid Subagent slot', () => {
    const { repository, rows } = createMutableRepository()

    expect(() =>
      repository.create({
        name: 'Invalid Writer',
        config: { subagentEnabled: true, subagents: [] }
      })
    ).toThrow('Enabled DeepChat Subagents require at least one valid slot.')
    expect(rows.size).toBe(0)

    const created = repository.create({
      name: 'Writer',
      config: {
        subagentEnabled: true,
        subagents: [
          {
            id: 'reviewer',
            targetType: 'self',
            displayName: 'Reviewer',
            description: ''
          }
        ]
      }
    })
    const previousConfig = rows.get(created.id)?.config_json

    expect(() =>
      repository.update(created.id, {
        config: {
          subagents: [
            {
              id: 'invalid-target',
              targetType: 'agent',
              targetAgentId: ' ',
              displayName: 'Invalid',
              description: ''
            }
          ]
        }
      })
    ).toThrow('Enabled DeepChat Subagents require at least one valid slot.')
    expect(rows.get(created.id)?.config_json).toBe(previousConfig)
  })

  it('materializes legacy inherited configs and recovers unreadable rows fail-closed', () => {
    const now = Date.now()
    const makeRow = (id: string, source: string, configJson: string | null) => ({
      id,
      agent_type: 'deepchat',
      source,
      name: id,
      enabled: 1,
      protected: source === 'builtin' ? 1 : 0,
      description: null,
      icon: null,
      avatar_json: null,
      config_json: configJson,
      state_json: null,
      created_at: now,
      updated_at: now
    })
    const { repository, rows } = createMutableRepository([
      makeRow(
        'deepchat',
        'builtin',
        JSON.stringify({
          systemPrompt: 'Legacy builtin prompt',
          permissionMode: 'default',
          defaultToolMode: 'code',
          disabledAgentTools: ['exec', 'write'],
          enabledSkillNames: ['skill-a'],
          enabledMcpServerIds: ['server-a'],
          memoryEnabled: true
        })
      ),
      makeRow('configless', 'manual', null),
      makeRow(
        'writer',
        'manual',
        JSON.stringify({ systemPrompt: 'Writer prompt', defaultToolMode: null })
      ),
      makeRow('broken', 'manual', '{broken')
    ])

    expect(repository.materializeLegacyInheritedConfigs()).toEqual({
      materializedAgentIds: ['configless', 'writer', 'broken'],
      recoveredAgentIds: ['broken'],
      legacySkillAllowLists: {
        broken: ['skill-a'],
        configless: ['skill-a'],
        writer: ['skill-a']
      }
    })

    expect(JSON.parse(rows.get('configless').config_json)).toMatchObject({
      systemPrompt: 'Legacy builtin prompt',
      permissionMode: 'default',
      defaultToolMode: 'code',
      disabledAgentTools: ['exec', 'write'],
      enabledSkillNames: ['skill-a'],
      enabledMcpServerIds: ['server-a'],
      memoryEnabled: true
    })
    expect(JSON.parse(rows.get('writer').config_json)).toMatchObject({
      systemPrompt: 'Writer prompt',
      permissionMode: 'default',
      defaultToolMode: null,
      disabledAgentTools: ['exec', 'write'],
      enabledSkillNames: ['skill-a'],
      enabledMcpServerIds: ['server-a'],
      memoryEnabled: true
    })
    expect(JSON.parse(rows.get('broken').config_json)).toMatchObject({
      permissionMode: 'default',
      disabledAgentTools: ['exec', 'write'],
      enabledMcpServerIds: ['server-a'],
      subagentEnabled: true,
      subagents: []
    })

    repository.update('deepchat', {
      config: {
        systemPrompt: 'Changed builtin prompt',
        permissionMode: 'full_access',
        disabledAgentTools: [],
        enabledMcpServerIds: null,
        memoryEnabled: false
      }
    })

    expect(repository.resolveConfig('configless')).toMatchObject({
      systemPrompt: 'Legacy builtin prompt',
      memoryEnabled: true
    })
    expect(repository.resolveConfig('writer')).toMatchObject({
      systemPrompt: 'Writer prompt',
      memoryEnabled: true
    })
    expect(repository.resolveConfig('broken')).toMatchObject({
      permissionMode: 'default',
      disabledAgentTools: ['exec', 'write'],
      enabledMcpServerIds: ['server-a'],
      subagentEnabled: true,
      subagents: []
    })
  })
})
