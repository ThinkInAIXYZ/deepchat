import { describe, expect, it, vi } from 'vitest'

import {
  createCompositeMemoryPerfObserver,
  MemoryDiagnosticsCollector
} from '@/memory/infra/diagnostics/memoryDiagnosticsCollector'

const recallSample = (duration: number) => ({
  purpose: 'recall' as const,
  latencyMs: { total: duration },
  ftsCandidates: 1,
  vectorCandidates: 2,
  selected: 1,
  outcome: 'completed' as const,
  degradations: []
})

describe('MemoryDiagnosticsCollector', () => {
  it.each([Number.NaN, 0, -1, Number.POSITIVE_INFINITY, Number.NEGATIVE_INFINITY])(
    'uses the default bounds for invalid capacity %s',
    (capacity) => {
      const agentCollector = new MemoryDiagnosticsCollector({ maxAgents: capacity })
      for (let index = 0; index < 65; index += 1) {
        agentCollector.recordRecall(`agent-${index}`, recallSample(index + 1))
      }
      expect(
        agentCollector.snapshot('agent-0').agent.retrieval.recall.latencyMs.total.samples
      ).toBe(0)

      const sampleCollector = new MemoryDiagnosticsCollector({ sampleCapacity: capacity })
      for (let value = 1; value <= 257; value += 1) {
        sampleCollector.recordRecall('agent', recallSample(value))
      }
      expect(sampleCollector.snapshot('agent').agent.retrieval.recall.latencyMs.total.samples).toBe(
        256
      )
    }
  )

  it('isolates failing observers from the production observation', () => {
    const healthy = { increment: vi.fn(), observe: vi.fn() }
    const composite = createCompositeMemoryPerfObserver([
      {
        increment: () => {
          throw new Error('counter')
        },
        observe: () => {
          throw new Error('gauge')
        }
      },
      healthy
    ])
    expect(() => composite.increment('providerCalls')).not.toThrow()
    expect(() => composite.observe('openStores', 2)).not.toThrow()
    expect(healthy.increment).toHaveBeenCalledOnce()
    expect(healthy.observe).toHaveBeenCalledOnce()
  })
})
