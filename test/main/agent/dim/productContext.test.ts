import { expect, it, vi } from 'vitest'
import type { DimContent } from '@/agent/dim/content'
import { DimProductContext } from '@/agent/dim/productContext'
import { dimDatabase } from './fixtures/database'

it('requires the current native step before reading product context and fences a changed generation', async () => {
  const database = dimDatabase()
  const binding = database.data.dimSessionBindingsTable.bind('product', 'native')
  const request = {
    sessionId: 'native',
    turnId: 'turn',
    requestId: 'request',
    through: '9007199254740993',
    providerId: 'provider',
    modelId: 'model',
    query: 'question'
  }
  const latest = vi.fn<DimContent['latest']>(async () => ({
    through: '9007199254740994',
    event: {
      id: 'event',
      sequence: '9007199254740994',
      create_at: 1,
      type: 'model',
      name: 'start',
      data: { turn_id: 'turn', request_id: 'request' }
    }
  }))
  const prepare = vi.fn(async () => ({
    messages: [{ role: 'user' as const, content: 'authorized context' }]
  }))
  const authorize = vi.fn()
  const context = new DimProductContext({
    database: database.data,
    content: { latest },
    authorize,
    prepare
  })
  const signal = new AbortController().signal
  try {
    await expect(
      context.prepare({ ...request, requestId: 'other-branch-request' }, signal)
    ).rejects.toThrow('no longer current')
    expect(prepare).not.toHaveBeenCalled()
    expect(await context.prepare(request, signal)).toEqual({
      messages: [{ role: 'user', content: 'authorized context' }],
      // Without a scope resolution the binding's branch is the best available answer; the
      // outbound position table keys on it.
      branchId: 'main'
    })
    expect(latest.mock.calls[0][0]).toEqual({ sessionId: 'native', branchId: 'main' })
    const ownedPaths = [
      '/current/dimcode.sqlite.session-files/11111111-1111-4111-8111-111111111111',
      '/current/dimcode.sqlite.session-files/22222222-2222-4222-8222-222222222222',
      'C:\\data\\dimcode.sqlite.session-files\\33333333-3333-4333-8333-333333333333',
      '/current/command-output/44444444-4444-4444-8444-444444444444/task.log',
      '/workspace/output.txt'
    ]
    const fileContext = new DimProductContext({
      database: database.data,
      content: { latest },
      authorize,
      prepare,
      resolve: async () => ({
        binding,
        description: {
          sessionId: 'native',
          origin: 'client',
          parentSessionId: null,
          cwd: '/current',
          model: { providerId: 'provider', modelId: 'model' },
          role: 'leader',
          tools: null,
          title: null,
          titleRevision: '0',
          ownedPaths
        },
        ref: { sessionId: 'native', branchId: 'line-1' },
        acceptedInput: {
          query: 'accepted input',
          hookPrompt: 'accepted input',
          hookPromptTooLarge: false,
          promptInputId: 'input-1',
          promptFreshInStep: true
        },
        assertCurrent: () => {}
      })
    })
    const withFiles = await fileContext.prepare(request, signal)
    expect(prepare).toHaveBeenLastCalledWith(
      expect.anything(),
      expect.objectContaining({
        query: 'accepted input',
        hookPrompt: 'accepted input',
        promptInputId: 'input-1',
        promptFreshInStep: true
      }),
      signal,
      expect.anything(),
      expect.any(Set)
    )
    // The prepared branch travels with the contribution so the outbound position table can key
    // on it; the resolved scope is authoritative over the binding.
    expect(withFiles.branchId).toBe('line-1')
    expect(withFiles.messages).toHaveLength(2)
    expect(withFiles.messages[0]).toEqual({ role: 'user', content: 'authorized context' })
    expect(withFiles.messages[1]).toMatchObject({
      role: 'user',
      content: expect.stringContaining(
        JSON.stringify([
          '/current/dimcode.sqlite.session-files',
          'C:\\data\\dimcode.sqlite.session-files',
          '/current/command-output'
        ])
      )
    })

    // A root created by the contributions of this very step (the skill catalog publication) must
    // already be part of the roots message, otherwise the same turn's next tool step sends a
    // different context block. The stub only reports the root once `prepare` ran, so reading the
    // paths before the contributions yields no roots message at all.
    let published = false
    const freshRoots = vi.fn(async () =>
      published
        ? ['/current/dimcode.sqlite.session-files/11111111-1111-4111-8111-111111111111']
        : []
    )
    const publishingPrepare = vi.fn(async () => {
      published = true
      return { messages: [{ role: 'user' as const, content: 'authorized context' }] }
    })
    const fresh = new DimProductContext({
      database: database.data,
      content: { latest },
      authorize,
      prepare: publishingPrepare,
      ownedPaths: freshRoots
    })
    const firstStep = await fresh.prepare(request, signal)
    expect(freshRoots).toHaveBeenCalledWith('native', signal)
    expect(firstStep.messages).toHaveLength(2)
    expect(firstStep.messages[1]).toMatchObject({
      content: expect.stringContaining(JSON.stringify(['/current/dimcode.sqlite.session-files']))
    })

    // The Agent can be disabled while a root read is in flight; the last authorization has to run
    // after it, or the prepared contribution is returned to a Session that is no longer allowed
    // to receive it.
    let enabled = true
    const late = new DimProductContext({
      database: database.data,
      content: { latest },
      authorize: () => {
        if (!enabled) throw new Error('Desktop agent is unavailable')
      },
      prepare: publishingPrepare,
      ownedPaths: async () => {
        enabled = false
        return ['/current/dimcode.sqlite.session-files/11111111-1111-4111-8111-111111111111']
      }
    })
    await expect(late.prepare(request, signal)).rejects.toThrow('Desktop agent is unavailable')

    let percent = 50
    const changed = new DimProductContext({
      database: database.data,
      content: { latest },
      authorize: () => ({ autoCompactionTriggerPercent: percent }),
      prepare,
      memory: async () => {
        percent = 80
        return { messages: [] }
      }
    })
    expect((await changed.prepare(request, signal)).autoCompactionTriggerPercent).toBe(80)

    prepare.mockImplementation(async () => {
      database.data.dimSessionBindingsTable.replace(binding, {
        ...binding,
        dimSessionId: 'replacement',
        generation: 2
      })
      return { messages: [{ role: 'user', content: 'old scope context' }] }
    })
    await expect(context.prepare(request, signal)).rejects.toThrow('replaced session')
    await expect(context.prepare(request, signal)).rejects.toThrow('no current desktop binding')
  } finally {
    database.sqlite.close()
  }
})
