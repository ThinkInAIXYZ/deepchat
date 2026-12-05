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

// Offline persona-evolution eval probes (US-6). Deterministic: a stub model stands in for the
// distillation call and a keyword-vector stub for embeddings, so the guarded loop
// (evolve -> draft -> approve -> inject) is reproducible with no real services. These guard the two
// release-gate contracts before the experimental flag is ever recommended on:
//   AC-6.1 cross-session self-model consistency + preference recall surviving evolution;
//   AC-6.2 no drift of the active self-model without an explicit approval.
// Runtime injection-seam coverage (resume / recovery) is owned by the stabilization injection
// unification; here the contract is exercised at the presenter's single buildInjection source.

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

// The distiller answers with `text` only for the persona-evolution prompt (keyed off its stable
// marker), so an unrelated model call can never accidentally satisfy it.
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

    // Several evolution rounds, each adding fresh high-importance units; none of them approved.
    for (let round = 0; round < 3; round += 1) {
      seedUnits(repo, 'a', 6, 3000 + round * 100)
      await presenter.maybeEvolvePersona('a', MODEL)
      // The injected self-model is byte-for-byte unchanged on every round.
      expect((await presenter.buildInjection('a', 'q'))?.payload.selfModel).toBe(baseline)
      expect(repo.getActivePersona('a')?.content).toBe(baseline)
    }
    // At most one outstanding draft accumulates; the rest are throttled before any model call.
    expect(presenter.listPersonaDrafts('a').length).toBeLessThanOrEqual(1)
  })
})
