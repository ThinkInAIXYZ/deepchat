import { beforeEach, describe, expect, it, vi } from 'vitest'
import { flushPromises, mount } from '@vue/test-utils'
import { defineComponent, toRef } from 'vue'

const skillClient = vi.hoisted(() => ({
  getActiveSkills: vi.fn(),
  getUnifiedSkillCatalog: vi.fn(),
  onCatalogChanged: vi.fn(() => () => undefined),
  setActiveSkills: vi.fn(),
  removeActiveSkill: vi.fn(),
  onSessionChanged: vi.fn(() => () => undefined)
}))

vi.mock('@api/SkillClient', () => ({
  createSkillClient: () => skillClient
}))

const skillsStore = vi.hoisted(() => ({
  getSkillsForAgent: vi.fn(() => []),
  isSkillsLoading: vi.fn(() => false),
  ensureSkillsLoaded: vi.fn().mockResolvedValue(undefined)
}))
vi.mock('@/stores/skillsStore', () => ({ useSkillsStore: () => skillsStore }))

const createDeferred = <T>() => {
  let resolve!: (value: T) => void
  let reject!: (reason?: unknown) => void
  const promise = new Promise<T>((resolvePromise, rejectPromise) => {
    resolve = resolvePromise
    reject = rejectPromise
  })
  return { promise, resolve, reject }
}

let sessionChangedListener:
  | ((payload: {
      conversationId: string
      skills: string[]
      change: 'activated' | 'deactivated'
    }) => void)
  | null = null

describe('useSkillsData Session active Skills', () => {
  beforeEach(() => {
    vi.clearAllMocks()
    sessionChangedListener = null
    skillClient.onSessionChanged.mockImplementation((listener) => {
      sessionChangedListener = listener
      return () => undefined
    })
  })

  it('blocks overlapping removals and delegates the mutation atomically', async () => {
    skillClient.getActiveSkills.mockResolvedValueOnce(['review', 'database-migration'])
    const update = createDeferred<string[]>()
    skillClient.removeActiveSkill.mockReturnValue(update.promise)

    const { useSkillsData } = await import('@/components/chat-input/composables/useSkillsData')
    let skillsData!: ReturnType<typeof useSkillsData>
    const Harness = defineComponent({
      props: { sessionId: { type: String, required: true } },
      setup(props) {
        skillsData = useSkillsData(
          toRef(props, 'sessionId'),
          toRef(() => 'deepchat')
        )
        return () => null
      }
    })

    mount(Harness, { props: { sessionId: 'session-1' } })
    await flushPromises()

    const firstRemoval = skillsData.removeSessionActiveSkill('review')
    await skillsData.removeSessionActiveSkill('database-migration')

    expect(skillClient.removeActiveSkill).toHaveBeenCalledExactlyOnceWith('session-1', 'review')
    expect(skillsData.sessionActiveSkillRemoving.value).toBe('review')

    update.resolve(['database-migration', 'new-skill'])
    await firstRemoval

    expect(skillsData.sessionActiveSkills.value).toEqual(['database-migration', 'new-skill'])
    expect(skillsData.sessionActiveSkillRemoving.value).toBeNull()
  })

  it('reloads authoritative state when a Session event races an active load', async () => {
    const staleLoad = createDeferred<string[]>()
    const authoritativeReload = createDeferred<string[]>()
    skillClient.getActiveSkills
      .mockReturnValueOnce(staleLoad.promise)
      .mockReturnValueOnce(authoritativeReload.promise)

    const { useSkillsData } = await import('@/components/chat-input/composables/useSkillsData')
    let skillsData!: ReturnType<typeof useSkillsData>
    const Harness = defineComponent({
      setup() {
        skillsData = useSkillsData(
          toRef(() => 'session-1'),
          toRef(() => 'deepchat')
        )
        return () => null
      }
    })

    mount(Harness)
    sessionChangedListener?.({
      conversationId: 'session-1',
      skills: ['latest-skill'],
      change: 'activated'
    })

    authoritativeReload.resolve(['latest-skill'])
    await flushPromises()
    expect(skillsData.sessionActiveSkills.value).toEqual(['latest-skill'])

    staleLoad.resolve(['stale-skill'])
    await flushPromises()
    expect(skillsData.sessionActiveSkills.value).toEqual(['latest-skill'])
  })

  it.each([null, '/work'])(
    'suspends local Skills without an Agent scope in workspace %s',
    async (workspace) => {
      const pending = createDeferred<string[]>()
      skillClient.getActiveSkills.mockReturnValueOnce(pending.promise)
      skillClient.getUnifiedSkillCatalog.mockResolvedValue([])
      const { useSkillsData } = await import('@/components/chat-input/composables/useSkillsData')
      let skillsData!: ReturnType<typeof useSkillsData>
      const Harness = defineComponent({
        props: { agentId: { type: String, default: null } },
        setup(props) {
          skillsData = useSkillsData(
            toRef(() => 'session'),
            toRef(props, 'agentId'),
            toRef(() => workspace)
          )
          return () => null
        }
      })
      const wrapper = mount(Harness)
      await flushPromises()
      window.dispatchEvent(new Event('focus'))
      await flushPromises()
      expect(skillClient.getActiveSkills).not.toHaveBeenCalled()
      expect(skillClient.getUnifiedSkillCatalog).not.toHaveBeenCalled()
      expect(skillsStore.ensureSkillsLoaded).not.toHaveBeenCalled()

      await wrapper.setProps({ agentId: 'deepchat' })
      await flushPromises()
      if (workspace)
        expect(skillClient.getUnifiedSkillCatalog).toHaveBeenCalledExactlyOnceWith(
          'deepchat',
          workspace
        )
      else expect(skillsStore.ensureSkillsLoaded).toHaveBeenCalledExactlyOnceWith('deepchat')
      await wrapper.setProps({ agentId: null })
      pending.resolve(['stale-skill'])
      await flushPromises()
      expect(skillsData.skills.value).toEqual([])
      expect(skillsData.sessionActiveSkills.value).toEqual([])
      expect(skillsData.loading.value).toBe(false)
      wrapper.unmount()
    }
  )
})
