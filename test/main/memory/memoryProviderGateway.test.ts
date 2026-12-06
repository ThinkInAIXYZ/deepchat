import { describe, expect, it, vi } from 'vitest'

import { MemoryProviderGateway } from '@/memory/infra/providerGateway'
import { MEMORY_PROVIDER_CAPACITY_CODE } from '@/memory/core/providerCancellation'
import type { MemoryProviderGatewayDeps } from '@/memory/ports'

function makeGateway(overrides: Partial<MemoryProviderGatewayDeps> = {}): {
  gateway: MemoryProviderGateway
  deps: MemoryProviderGatewayDeps
} {
  const deps = {
    executeWithRateLimit: vi.fn(async () => undefined),
    getEmbeddings: vi.fn(async () => [[1, 2, 3]]),
    getDimensions: vi.fn(async () => ({ data: { dimensions: 3 } })),
    generateText: vi.fn(async () => 'ok'),
    ...overrides
  } as MemoryProviderGatewayDeps
  return { gateway: new MemoryProviderGateway(deps), deps }
}

describe('MemoryProviderGateway', () => {
  describe('adaptive query embedding deadline', () => {
    function makeLatencyGateway(latenciesMs: Array<number | undefined>) {
      let call = 0
      const getEmbeddings = vi.fn(
        (_providerId: string, _modelId: string, _texts: string[], signal?: AbortSignal) =>
          new Promise<number[][]>((resolve, reject) => {
            const latency = latenciesMs[call++]
            signal?.addEventListener('abort', () => reject(signal.reason), { once: true })
            if (latency !== undefined) setTimeout(() => resolve([[1, 2, 3]]), latency)
          })
      )
      return { ...makeGateway({ getEmbeddings }), getEmbeddings }
    }

    async function settle<T>(promise: Promise<T>, advanceMs: number): Promise<T> {
      const guarded = promise.then(
        (value) => ({ ok: true as const, value }),
        (error) => ({ ok: false as const, error })
      )
      await vi.advanceTimersByTimeAsync(advanceMs)
      const outcome = await guarded
      if (outcome.ok === true) return outcome.value
      throw outcome.error
    }

    it('relaxes to the ceiling once after a miss and then converges on the observed latency', async () => {
      vi.useFakeTimers()
      try {
        const { gateway } = makeLatencyGateway([undefined, 1200, undefined, 1200, undefined])

        await expect(
          settle(gateway.getEmbeddings('a', 'p', 'm', ['q1'], 'query-embedding'), 800)
        ).rejects.toMatchObject({ message: '[Memory] query-embedding deadline exceeded (800ms)' })

        await expect(
          settle(gateway.getEmbeddings('a', 'p', 'm', ['q2'], 'query-embedding'), 1200)
        ).resolves.toEqual([[1, 2, 3]])

        await expect(
          settle(gateway.getEmbeddings('a', 'p', 'm', ['q3'], 'query-embedding'), 2000)
        ).rejects.toMatchObject({ message: '[Memory] query-embedding deadline exceeded (2000ms)' })

        await expect(
          settle(gateway.getEmbeddings('a', 'p', 'm', ['q4'], 'query-embedding'), 1200)
        ).resolves.toEqual([[1, 2, 3]])
        await expect(
          settle(gateway.getEmbeddings('a', 'p', 'm', ['q5'], 'query-embedding'), 2000)
        ).rejects.toMatchObject({ message: '[Memory] query-embedding deadline exceeded (2000ms)' })
      } finally {
        vi.useRealTimers()
      }
    })
  })

  it('maps the memory purpose to the embedding purpose', async () => {
    const { gateway, getEmbeddings } = (() => {
      const getEmbeddings = vi.fn(async () => [[1]])
      return { ...makeGateway({ getEmbeddings }), getEmbeddings }
    })()
    await gateway.getEmbeddings('a', 'p', 'm', ['q'], 'query-embedding')
    await gateway.getEmbeddings('a', 'p', 'm', ['d'], 'embedding-batch')
    expect(getEmbeddings.mock.calls.map((call) => call[4])).toEqual(['query', 'document'])
  })

  it.each([
    {
      name: 'dimension',
      deadline: 15_000,
      start: (gateway: MemoryProviderGateway) => gateway.getDimensions('agent', 'p', 'm')
    },
    {
      name: 'embedding batch',
      deadline: 30_000,
      start: (gateway: MemoryProviderGateway) =>
        gateway.getEmbeddings('agent', 'p', 'm', ['value'], 'embedding-batch')
    },
    {
      name: 'maintenance text',
      deadline: 60_000,
      start: (gateway: MemoryProviderGateway) =>
        gateway.generateText('agent', 'p', 'm', 'prompt', 'maintenance')
    }
  ])('enforces the $name absolute deadline', async ({ deadline, start }) => {
    vi.useFakeTimers()
    try {
      const { gateway } = makeGateway({
        getDimensions: vi.fn(
          () =>
            new Promise<Awaited<ReturnType<MemoryProviderGatewayDeps['getDimensions']>>>(
              () => undefined
            )
        ),
        getEmbeddings: vi.fn(
          () =>
            new Promise<Awaited<ReturnType<MemoryProviderGatewayDeps['getEmbeddings']>>>(
              () => undefined
            )
        ),
        generateText: vi.fn(
          () =>
            new Promise<Awaited<ReturnType<MemoryProviderGatewayDeps['generateText']>>>(
              () => undefined
            )
        )
      })
      const assertion = expect(start(gateway)).rejects.toMatchObject({ name: 'AbortError' })

      await vi.advanceTimersByTimeAsync(deadline)

      await assertion
    } finally {
      vi.useRealTimers()
    }
  })

  it('retains capacity after abort until signal-aware provider calls actually settle', async () => {
    const releases: Array<() => void> = []
    let callCount = 0
    const diagnostics = {
      recordProviderAdmissionDecision: vi.fn(),
      recordProviderRaceEvent: vi.fn()
    }
    const { gateway, deps } = makeGateway({
      diagnostics,
      generateText: vi.fn((_providerId, _modelId, _prompt, signal) => {
        callCount += 1
        if (callCount > 2) return Promise.resolve('after-settle')

        return new Promise<string>((_resolve, reject) => {
          signal?.addEventListener(
            'abort',
            () => {
              releases.push(() => reject(signal.reason))
            },
            { once: true }
          )
        })
      })
    })
    const first = gateway.generateText('agent', 'p', 'm', 'one', 'decision')
    const second = gateway.generateText('agent', 'p', 'm', 'two', 'decision')
    await vi.waitFor(() => expect(callCount).toBe(2))

    gateway.abortAgent('agent')
    await Promise.allSettled([first, second])
    await vi.waitFor(() => expect(releases).toHaveLength(2))

    await expect(
      gateway.generateText('agent', 'p', 'm', 'still-full', 'decision')
    ).rejects.toMatchObject({ name: 'AbortError', code: MEMORY_PROVIDER_CAPACITY_CODE })
    expect(deps.generateText).toHaveBeenCalledTimes(2)

    releases.forEach((release) => release())
    await vi.waitFor(() => {
      expect(
        diagnostics.recordProviderRaceEvent.mock.calls.filter(([event]) => event === 'lateSettled')
      ).toHaveLength(2)
    })

    await expect(gateway.generateText('agent', 'p', 'm', 'after', 'decision')).resolves.toBe(
      'after-settle'
    )
  })
})
