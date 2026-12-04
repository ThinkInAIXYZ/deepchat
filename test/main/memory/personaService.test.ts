import { describe, expect, it, vi } from 'vitest'

import type { DeepChatAgentConfig } from '@shared/types/agent-interface'
import type { MemoryServiceDeps } from '@/memory/types'
import {
  createFakeRepository,
  enabledConfig,
  FakeVectorStore,
  makePresenter,
  type FakeRepository
} from './support/memoryFakes'

import { MemoryService } from './serviceTestSupport'

describe('MemoryService guarded persona evolution', () => {
  it('rollback refuses a rejected version so a discarded self-model can never return', async () => {
    const { presenter, repo } = makePresenter(enabledConfig)
    const active = presenter.evolvePersona('a', 'approved', null)
    await presenter.approvePersonaDraft('a', active!)
    const draft = presenter.evolvePersona('a', 'rejected draft', null)
    await presenter.rejectPersonaDraft('a', draft!)
    expect(repo.getById(draft!)?.persona_state).toBe('rejected')
    expect(await presenter.rollbackPersona('a', draft!)).toEqual({
      action: 'rejected',
      reason: 'invalid-state'
    })
    expect(repo.getById(draft!)?.persona_state).toBe('rejected')
    expect(repo.getActivePersona('a')?.id).toBe(active)
  })
})

describe('MemoryService.maybeEvolvePersona (guarded, default off)', () => {
  const model = { providerId: 'p', modelId: 'm' }
  const seedUnits = (repo: FakeRepository, agentId: string, n: number, from = 2000): void => {
    for (let i = 0; i < n; i += 1) {
      repo.insert({
        id: `u-${agentId}-${i}`,
        agentId,
        kind: 'semantic',
        content: `durable fact number ${i}`,
        importance: 1,
        status: 'embedded',
        createdAt: from + i
      })
    }
  }
  const personaLLM = (text: string) =>
    vi.fn(async (_p: string, _m: string, prompt: string) =>
      prompt.includes('stable self-model') ? text : ''
    )
  const makePersona = (
    config: DeepChatAgentConfig,
    generateText: MemoryServiceDeps['generateText']
  ) => {
    const repo = createFakeRepository()
    const presenter = new MemoryService({
      repository: repo,
      resolveAgentConfig: () => config,
      getEmbeddings: async (_p, _m, texts) => texts.map(() => [1, 0, 0, 0]),
      generateText,
      createVectorStore: async () => new FakeVectorStore(),
      resetVectorStore: async () => {},
      clock: {
        now: () => 1000,
        timeZone: () => 'UTC'
      }
    })
    return { presenter, repo, generateText }
  }

  it('keeps at most one outstanding draft and serializes concurrent passes', async () => {
    const generateText = personaLLM('I am concise.')
    const { presenter, repo } = makePersona(
      { memoryEnabled: true, personaEvolutionEnabled: true },
      generateText
    )
    seedUnits(repo, 'a', 6)
    const [first, second] = await Promise.all([
      presenter.maybeEvolvePersona('a', model),
      presenter.maybeEvolvePersona('a', model)
    ])
    const produced = [first, second].filter(Boolean)
    expect(produced).toHaveLength(1)
    expect(presenter.listPersonaDrafts('a')).toHaveLength(1)
    expect(generateText).toHaveBeenCalledTimes(1)
  })

  it('does not overwrite an active self-model and never injects an unapproved draft (no silent drift)', async () => {
    const generateText = personaLLM('I am a freshly distilled self-model.')
    const { presenter, repo } = makePersona(
      { memoryEnabled: true, personaEvolutionEnabled: true },
      generateText
    )
    const v1 = presenter.evolvePersona('a', 'approved self-model', null)
    await presenter.approvePersonaDraft('a', v1!)
    seedUnits(repo, 'a', 6, 3000)
    await presenter.maybeEvolvePersona('a', model)
    // The active persona text is unchanged until the new draft is explicitly approved.
    expect((await presenter.buildInjection('a', 'q'))?.payload.selfModel).toBe(
      'approved self-model'
    )
    expect(repo.getActivePersona('a')?.content).toBe('approved self-model')
  })
})
