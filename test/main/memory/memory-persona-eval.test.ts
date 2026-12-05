import { describe, expect, it, vi } from 'vitest'

import { MemoryService } from '@/memory'
import type { MemoryServiceDeps } from '@/memory/types'
import type { DeepChatAgentConfig } from '@shared/types/agent-interface'
import {
  createFakeRepository,
  FakeDirectiveRepository,
  FakeVectorStore,
  textToVector,
  type FakeRepository
} from './support/memoryFakes'

const MODEL = { providerId: 'p', modelId: 'm' }
const PERSONA_ON: DeepChatAgentConfig = {
  memoryEnabled: true,
  personaEvolutionEnabled: true,
  memoryEmbedding: { providerId: 'p', modelId: 'm' }
}

function makeAgent(generateText: MemoryServiceDeps['generateText']) {
  const repo = createFakeRepository()
  const presenter = new MemoryService({
    executeWithRateLimit: vi.fn(async () => undefined),
    repository: repo,
    directiveRepository: new FakeDirectiveRepository(),
    resolveAgentConfig: () => PERSONA_ON,
    getEmbeddings: async (_p: string, _m: string, texts: string[]) =>
      texts.map((text) => textToVector(text)),
    getDimensions: async () => ({
      data: { dimensions: textToVector('').length, normalized: false }
    }),
    generateText,
    createVectorStore: async () => new FakeVectorStore(),
    resetVectorStore: async () => {}
  })
  return { presenter, repo }
}

function distiller(text: string): MemoryServiceDeps['generateText'] {
  return async (_p: string, _m: string, prompt: string) =>
    prompt.includes('stable self-model') ? text : ''
}

function seedUnits(repo: FakeRepository, agentId: string, n: number, from = 2000): void {
  for (let i = 0; i < n; i += 1) {
    repo.insert({
      id: `u-${agentId}-${i}-${from}`,
      agentId,
      kind: 'semantic',
      content: `durable fact number ${i}`,
      importance: 1,
      status: 'embedded',
      createdAt: from + i
    })
  }
}

describe('persona evolution eval probes (US-6)', () => {
  it('AC-6.2 never drifts the active self-model across evolution rounds without approval', async () => {
    const { presenter, repo } = makeAgent(distiller('a brand new distilled self-model'))
    const baselineId = presenter.evolvePersona('a', 'the approved baseline self-model', null)
    expect(await presenter.approvePersonaDraft('a', baselineId!)).toEqual({
      action: 'applied'
    })
    const baseline = (await presenter.buildInjection('a', 'q'))?.payload.selfModel
    expect(baseline).toBe('the approved baseline self-model')

    for (let round = 0; round < 3; round += 1) {
      seedUnits(repo, 'a', 6, 3000 + round * 100)
      await presenter.maybeEvolvePersona('a', MODEL)
      expect((await presenter.buildInjection('a', 'q'))?.payload.selfModel).toBe(baseline)
      expect(repo.getActivePersona('a')?.content).toBe(baseline)
    }
    expect(presenter.listPersonaDrafts('a').length).toBeLessThanOrEqual(1)
  })
})
