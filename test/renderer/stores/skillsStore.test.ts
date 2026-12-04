import { beforeEach, describe, expect, it, vi } from 'vitest'
import { createPinia, setActivePinia } from 'pinia'
import type { DeepchatEventPayload } from '@shared/contracts/events'
import type { UnifiedSkillItem } from '@shared/types/skillManagement'

type SkillCatalogChangedPayload = DeepchatEventPayload<'skills.catalog.changed'>

vi.mock('pinia', async () => vi.importActual<typeof import('pinia')>('pinia'))

const createSkill = (name: string, description: string): UnifiedSkillItem => ({
  name,
  description,
  path: `/skills/${name}/SKILL.md`,
  skillRoot: `/skills/${name}`,
  canonicalPath: `/skills/${name}/SKILL.md`,
  sourceType: 'created',
  deepchatDisabled: false,
  agentLinks: {},
  mutable: true
})

describe('skillsStore catalog events', () => {
  beforeEach(() => {
    vi.resetModules()
    vi.clearAllMocks()
    setActivePinia(createPinia())
  })

  it('ignores catalog changes scoped only to a manual Agent', async () => {
    let catalogListener: ((payload: { agentIds?: string[] }) => void) | undefined
    const skillClient = {
      getUnifiedSkillCatalog: vi.fn().mockResolvedValue([]),
      onCatalogChanged: vi.fn((listener: (payload: { agentIds?: string[] }) => void) => {
        catalogListener = listener
        return () => undefined
      })
    }
    vi.doMock('@api/SkillClient', () => ({
      createSkillClient: () => skillClient
    }))

    const { useSkillsStore } = await import('@/stores/skillsStore')
    useSkillsStore()

    catalogListener?.({ agentIds: ['manual-agent'] })
    await Promise.resolve()
    expect(skillClient.getUnifiedSkillCatalog).not.toHaveBeenCalled()

    catalogListener?.({ agentIds: ['deepchat'] })
    await Promise.resolve()
    expect(skillClient.getUnifiedSkillCatalog).toHaveBeenCalledTimes(1)
    expect(skillClient.getUnifiedSkillCatalog).toHaveBeenCalledWith('deepchat')

    catalogListener?.({})
    await Promise.resolve()
    expect(skillClient.getUnifiedSkillCatalog).toHaveBeenCalledTimes(2)
  })

  it('applies a local disabled mutation without rescanning the catalog', async () => {
    const skillClient = {
      setSkillDisabled: vi.fn().mockResolvedValue(undefined),
      getUnifiedSkillCatalog: vi
        .fn()
        .mockResolvedValue([createSkill('skill-a', 'Skill A description')]),
      getSkillExtension: vi.fn().mockResolvedValue(null),
      listSkillScripts: vi.fn().mockResolvedValue([]),
      onCatalogChanged: vi.fn(() => () => undefined)
    }
    vi.doMock('@api/SkillClient', () => ({
      createSkillClient: () => skillClient
    }))

    const { useSkillsStore } = await import('@/stores/skillsStore')
    const store = useSkillsStore()
    await store.loadSkills()
    skillClient.getUnifiedSkillCatalog.mockClear()
    await store.setSkillDisabled('skill-a', true)

    expect(skillClient.setSkillDisabled).toHaveBeenCalledWith('skill-a', true)
    expect(store.skills[0]?.disabled).toBe(true)
    expect(store.skills[0]?.deepchatDisabled).toBe(true)
    expect(skillClient.getUnifiedSkillCatalog).not.toHaveBeenCalled()
  })

  it('applies metadata events without rescanning the catalog', async () => {
    let catalogListener: ((payload: SkillCatalogChangedPayload) => void) | undefined
    const skillClient = {
      getUnifiedSkillCatalog: vi
        .fn()
        .mockResolvedValue([createSkill('skill-a', 'Old description')]),
      getSkillExtension: vi.fn().mockResolvedValue(null),
      listSkillScripts: vi.fn().mockResolvedValue([]),
      onCatalogChanged: vi.fn((listener: (payload: SkillCatalogChangedPayload) => void) => {
        catalogListener = listener
        return () => undefined
      })
    }
    vi.doMock('@api/SkillClient', () => ({
      createSkillClient: () => skillClient
    }))

    const { useSkillsStore } = await import('@/stores/skillsStore')
    const store = useSkillsStore()
    await store.loadSkills()
    skillClient.getUnifiedSkillCatalog.mockClear()
    const extension = {
      version: 1 as const,
      env: { API_KEY: 'configured' },
      runtimePolicy: { python: 'builtin' as const, node: 'system' as const },
      scriptOverrides: {}
    }
    skillClient.getSkillExtension.mockResolvedValueOnce(extension)

    catalogListener?.({
      reason: 'metadata-updated',
      agentIds: ['deepchat'],
      skill: {
        name: 'skill-a',
        description: 'Updated description',
        path: '/skills/skill-a/SKILL.md',
        skillRoot: '/skills/skill-a',
        platforms: ['darwin']
      },
      extensionChanged: true,
      version: 1
    })

    await vi.waitFor(() => expect(store.skillExtensions['skill-a']).toEqual(extension))
    expect(store.skills[0]).toMatchObject({
      description: 'Updated description',
      platforms: ['darwin']
    })
    expect(skillClient.getUnifiedSkillCatalog).not.toHaveBeenCalled()

    catalogListener?.({ reason: 'sync-directory-updated', version: 2 })
    expect(skillClient.getUnifiedSkillCatalog).not.toHaveBeenCalled()
  })

  it('keeps concurrent Agent catalogs isolated when the earlier request resolves last', async () => {
    const resolvers = new Map<string, (skills: UnifiedSkillItem[]) => void>()
    const skillClient = {
      getUnifiedSkillCatalog: vi.fn(
        (agentId: string) =>
          new Promise<UnifiedSkillItem[]>((resolve) => {
            resolvers.set(agentId, resolve)
          })
      ),
      onCatalogChanged: vi.fn(() => () => undefined)
    }
    vi.doMock('@api/SkillClient', () => ({
      createSkillClient: () => skillClient
    }))

    const { useSkillsStore } = await import('@/stores/skillsStore')
    const store = useSkillsStore()
    const loadAgentA = store.loadSkills('agent-a')
    const loadAgentB = store.loadSkills('agent-b')

    resolvers.get('agent-b')?.([
      createSkill('shared-skill', 'Agent B description'),
      createSkill('b-only-skill', 'Only Agent B')
    ])
    await loadAgentB

    expect(store.getSkillsForAgent('agent-b')).toEqual([
      expect.objectContaining({ name: 'shared-skill', description: 'Agent B description' }),
      expect.objectContaining({ name: 'b-only-skill', description: 'Only Agent B' })
    ])

    resolvers.get('agent-a')?.([createSkill('shared-skill', 'Agent A description')])
    await loadAgentA

    expect(store.getSkillsForAgent('agent-a')).toEqual([
      expect.objectContaining({ name: 'shared-skill', description: 'Agent A description' })
    ])
    expect(store.getSkillsForAgent('agent-b')).toEqual([
      expect.objectContaining({ name: 'shared-skill', description: 'Agent B description' }),
      expect.objectContaining({ name: 'b-only-skill', description: 'Only Agent B' })
    ])
  })
})
