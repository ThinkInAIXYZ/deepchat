import { createHash } from 'node:crypto'
import { expect, it, vi } from 'vitest'
import type { JsonValue } from '@shared/contracts/json'
import type { UserPluginHook } from '@shared/types/userPlugin'
import { UserPluginHooks } from '@/plugin/userPluginHooks'
import { DimPluginHooks } from '@/agent/dim/pluginHooks'
import { DimProductContext } from '@/agent/dim/productContext'
import type { DimProductContextRequest } from '@/agent/dim/productGateway'
import type { DimAuthorizedScope } from '@/agent/dim/scopes'
import { dimDatabase } from './fixtures/database'

const promptHook = (id = 'prompt'): UserPluginHook => ({
  id,
  event: 'UserPromptSubmit',
  command: 'unused',
  commandWindows: 'unused',
  timeout: 5
})
const sessionHook = (id = 'start'): UserPluginHook => ({
  id,
  event: 'SessionStart',
  matcher: '^startup$',
  command: 'unused',
  commandWindows: 'unused',
  timeout: 5
})

function deferred() {
  let resolve!: () => void
  const promise = new Promise<void>((done) => {
    resolve = done
  })
  return { promise, resolve }
}

function harness() {
  const { data, sqlite } = dimDatabase()
  const binding = data.dimSessionBindingsTable.bind('desktop', 'native')
  const hooks = new UserPluginHooks(() => ({}))
  const runs: Array<{ params: Record<string, any> }> = []
  const observes: Array<Record<string, any>> = []
  const contentByPlugin = new Map<string, string>()
  const previous = new Map<string, Record<string, any>>()
  let historyGate: ReturnType<typeof deferred> | undefined
  let gatedPlugin: string | undefined
  let verifyFailure = false
  const historyStarted = deferred()
  const client = {
    call: vi.fn(async (method: string, params: Record<string, any>) => {
      if (method === 'session.deepchat_storage.query') {
        const encoded = JSON.stringify(params)
        const pluginId = [...previous.keys()].find((key) =>
          encoded.includes(`"value":${JSON.stringify(key)}`)
        )
        const invocation = pluginId ? previous.get(pluginId) : undefined
        if (encoded.includes('"deepchat/plugin-hook"') && invocation) {
          if (historyGate && gatedPlugin === pluginId) {
            historyStarted.resolve()
            await historyGate.promise
          }
          return {
            through: '100',
            result: {
              events: [
                {
                  event: {
                    id: `previous-${pluginId}`,
                    sequence: '90',
                    type: 'deepchat',
                    name: 'plugin-hook',
                    create_at: 1,
                    data: invocation
                  },
                  position: { branch_id: 'main', sequence: '90' }
                }
              ]
            }
          }
        }
        return { through: '100', result: { events: [] } }
      }
      if (method === 'session.deepchat_hooks.observe') {
        observes.push(params)
        return { observed: true }
      }
      if (method === 'session.deepchat_hooks.run') {
        runs.push({ params })
        return {
          invocationId: params.invocationId,
          pluginId: params.pluginId,
          digest: params.digest,
          hookId: params.hookId,
          boundaryId: params.boundaryId,
          messageId: params.messageId,
          launchId: params.launchId,
          event: params.event,
          matcher: params.matcher,
          status: 'completed',
          at: 1,
          content: contentByPlugin.get(params.pluginId) ?? `context:${params.pluginId}`
        }
      }
      throw new Error(`Unexpected native call ${method}`)
    })
  }
  const scope: DimAuthorizedScope = {
    binding,
    description: {
      sessionId: 'native',
      origin: 'internal',
      parentSessionId: null,
      cwd: '/',
      model: { providerId: 'provider', modelId: 'model' },
      role: 'leader',
      tools: null,
      title: null,
      titleRevision: '0'
    },
    ref: { sessionId: 'native', branchId: 'main' },
    assertCurrent: () => {}
  }
  const register = (
    pluginId: string,
    digest: string,
    declared: UserPluginHook[],
    verify?: (signal: AbortSignal) => Promise<void>
  ) => {
    hooks.register({
      pluginId,
      digest,
      root: '/',
      data: '/',
      hooks: declared,
      ...(verify ? { verify } : {})
    })
  }
  const setPrevious = (pluginId: string, input: string, query = 'question') => {
    previous.set(pluginId, {
      invocationId: `previous-${pluginId}`,
      pluginId,
      digest: `${pluginId.toLowerCase()}-v1`,
      hookId: 'prompt',
      boundaryId: `input:${input}:${createHash('sha256').update(query).digest('hex')}`,
      messageId: input,
      launchId: 'previous',
      event: 'UserPromptSubmit',
      matcher: '',
      status: 'completed',
      at: 1,
      content: `old context:${pluginId}`
    })
  }
  const setHistoryGate = (pluginId: string) => {
    gatedPlugin = pluginId
    historyGate = deferred()
  }
  const setVerifyFailure = () => {
    verifyFailure = true
  }
  const request = (
    input: string | undefined,
    fresh: boolean | undefined,
    query = 'question'
  ): DimProductContextRequest => ({
    sessionId: 'native',
    turnId: 'turn',
    requestId: 'request',
    through: '100',
    providerId: 'provider',
    modelId: 'model',
    query,
    hookPrompt: query,
    ...(input ? { promptInputId: input } : {}),
    ...(fresh !== undefined ? { promptFreshInStep: fresh } : {})
  })
  const makeContext = (
    resolve: (request: DimProductContextRequest) => Promise<DimAuthorizedScope> = async () => scope,
    tail?: {
      ownedPaths?: () => Promise<string[]>
      memory?: () => Promise<{ messages: Array<{ role: 'user'; content: string }> }>
    }
  ) => {
    const native = new DimPluginHooks({
      database: data,
      host: { start: async () => client } as never,
      hooks,
      resolve
    })
    return new DimProductContext({
      database: data,
      content: {
        latest: async (_ref, kinds) =>
          kinds[0] === 'step/model-start'
            ? {
                event: {
                  id: 'step',
                  sequence: '100',
                  type: 'step',
                  name: 'model-start',
                  data: { request_id: 'request', turn_id: 'turn' }
                } as never,
                through: '100'
              }
            : { event: null, through: '100' }
      },
      resolve,
      promptHooks: () => hooks.promptHookKeys(),
      authorize: () => {},
      ...(tail?.ownedPaths ? { ownedPaths: tail.ownedPaths } : {}),
      ...(tail?.memory ? { memory: tail.memory } : {}),
      prepare: (binding, request, signal, resolved, allowed) =>
        native.contribute(binding, request, signal, resolved, allowed)
    })
  }
  return {
    data,
    sqlite,
    hooks,
    runs,
    observes,
    scope,
    register,
    request,
    makeContext,
    setPrevious,
    setHistoryGate,
    historyStarted,
    releaseHistory: () => historyGate?.resolve(),
    setVerifyFailure,
    setContent: (pluginId: string, content: string) => contentByPlugin.set(pluginId, content),
    verifyFailure: () => verifyFailure
  }
}

it('runs a fresh prompt hook only for the plugin set captured before preparation waits', async () => {
  const fixture = harness()
  try {
    fixture.register('A', 'a-v1', [promptHook()])
    const waiting = deferred()
    const started = deferred()
    let first = true
    const context = fixture.makeContext(async () => {
      if (first) {
        first = false
        fixture.register('B', 'b-v1', [promptHook()])
        started.resolve()
        await waiting.promise
      }
      return fixture.scope
    })
    const prepared = context.prepare(fixture.request('q1', true), new AbortController().signal)
    await started.promise
    waiting.resolve()
    await prepared
    expect(fixture.runs.map((run) => run.params.pluginId)).toEqual(['A'])
  } finally {
    fixture.sqlite.close()
  }
})

it('does not run a prompt hook for a non-fresh step or an input without identity', async () => {
  const fixture = harness()
  try {
    fixture.register('A', 'a-v1', [promptHook()])
    const context = fixture.makeContext()
    await context.prepare(fixture.request('q1', false), new AbortController().signal)
    await context.prepare(fixture.request(undefined, true), new AbortController().signal)
    expect(fixture.runs).toHaveLength(0)
  } finally {
    fixture.sqlite.close()
  }
})

it('uses prompt input identity, so the same text in a later submission runs again', async () => {
  const fixture = harness()
  try {
    fixture.register('A', 'a-v1', [promptHook()])
    const context = fixture.makeContext()
    await context.prepare(fixture.request('q1', true, 'same text'), new AbortController().signal)
    await context.prepare(fixture.request('q2', true, 'same text'), new AbortController().signal)
    expect(fixture.runs.map((run) => run.params.pluginId)).toEqual(['A', 'A'])
    expect(fixture.runs[0].params.boundaryId).not.toBe(fixture.runs[1].params.boundaryId)
  } finally {
    fixture.sqlite.close()
  }
})

it('keeps SessionStart on a non-fresh step while skipping UserPromptSubmit', async () => {
  const fixture = harness()
  try {
    fixture.register('A', 'a-v1', [sessionHook(), promptHook()])
    const context = fixture.makeContext()
    await context.prepare(fixture.request('q1', false), new AbortController().signal)
    expect(fixture.observes).toHaveLength(1)
    expect(fixture.runs.map((run) => run.params.event)).toEqual(['SessionStart'])
  } finally {
    fixture.sqlite.close()
  }
})

it('does not run a prompt hook whose digest changed while preparation waited', async () => {
  const fixture = harness()
  try {
    fixture.register('A', 'a-v1', [promptHook()])
    const waiting = deferred()
    const started = deferred()
    let first = true
    const context = fixture.makeContext(async () => {
      if (first) {
        first = false
        fixture.register('A', 'a-v2', [promptHook()])
        started.resolve()
        await waiting.promise
      }
      return fixture.scope
    })
    const prepared = context.prepare(fixture.request('q1', true), new AbortController().signal)
    await started.promise
    waiting.resolve()
    await prepared
    expect(fixture.runs).toHaveLength(0)
  } finally {
    fixture.sqlite.close()
  }
})

it('reuses a completed result only after revalidating the current source', async () => {
  const fixture = harness()
  try {
    fixture.register('A', 'a-v1', [promptHook()])
    fixture.setPrevious('A', 'q1')
    const context = fixture.makeContext()
    const result = await context.prepare(fixture.request('q1', false), new AbortController().signal)
    expect(fixture.runs).toHaveLength(0)
    expect(result.messages).toHaveLength(1)
    expect(result.messages[0].content).toContain('old context')
    expect(result.receipts).toHaveLength(1)
  } finally {
    fixture.sqlite.close()
  }
})

it('drops a completed result when the source is disabled during the history read', async () => {
  const fixture = harness()
  try {
    fixture.register('A', 'a-v1', [promptHook()])
    fixture.setPrevious('A', 'q1')
    fixture.setHistoryGate('A')
    const context = fixture.makeContext()
    const prepared = context.prepare(fixture.request('q1', false), new AbortController().signal)
    await fixture.historyStarted.promise
    fixture.hooks.unregister('A')
    fixture.releaseHistory()
    const result = await prepared
    expect(fixture.runs).toHaveLength(0)
    expect(result.messages).toHaveLength(0)
    expect(result.receipts ?? []).toHaveLength(0)
  } finally {
    fixture.sqlite.close()
  }
})

it('drops a completed result when the source version changes during the history read', async () => {
  const fixture = harness()
  try {
    fixture.register('A', 'a-v1', [promptHook()])
    fixture.setPrevious('A', 'q1')
    fixture.setHistoryGate('A')
    const context = fixture.makeContext()
    const prepared = context.prepare(fixture.request('q1', false), new AbortController().signal)
    await fixture.historyStarted.promise
    fixture.register('A', 'a-v2', [promptHook()])
    fixture.releaseHistory()
    const result = await prepared
    expect(fixture.runs).toHaveLength(0)
    expect(result.messages).toHaveLength(0)
    expect(result.receipts ?? []).toHaveLength(0)
  } finally {
    fixture.sqlite.close()
  }
})

it('propagates a real authorization failure during a completed-history reuse', async () => {
  const fixture = harness()
  try {
    fixture.register('A', 'a-v1', [promptHook()], async () => {
      if (fixture.verifyFailure()) throw new Error('snapshot authorization failed')
    })
    fixture.setPrevious('A', 'q1')
    fixture.setHistoryGate('A')
    const context = fixture.makeContext()
    const prepared = context.prepare(fixture.request('q1', false), new AbortController().signal)
    await fixture.historyStarted.promise
    fixture.setVerifyFailure()
    fixture.releaseHistory()
    await expect(prepared).rejects.toThrow('snapshot authorization failed')
    expect(fixture.runs).toHaveLength(0)
  } finally {
    fixture.sqlite.close()
  }
})

it('does not fabricate a completed result when no matching history exists', async () => {
  const fixture = harness()
  try {
    fixture.register('A', 'a-v1', [promptHook()])
    const context = fixture.makeContext()
    const result = await context.prepare(fixture.request('q1', false), new AbortController().signal)
    expect(fixture.runs).toHaveLength(0)
    expect(result.messages).toHaveLength(0)
    expect(result.receipts ?? []).toHaveLength(0)
  } finally {
    fixture.sqlite.close()
  }
})

it('does not carry an earlier authorization snapshot into a later plugin history read', async () => {
  const fixture = harness()
  try {
    fixture.register('A', 'a-v1', [promptHook()])
    fixture.register('C', 'c-v1', [promptHook()])
    fixture.setPrevious('A', 'q1')
    fixture.setPrevious('C', 'q1')
    fixture.setHistoryGate('C')
    const context = fixture.makeContext()
    const prepared = context.prepare(fixture.request('q1', false), new AbortController().signal)
    await fixture.historyStarted.promise
    fixture.hooks.unregister('C')
    fixture.releaseHistory()
    const result = await prepared
    expect(fixture.runs).toHaveLength(0)
    expect(result.messages).toHaveLength(1)
    expect(result.messages[0].content).toContain('old context:A')
    expect(result.messages[0].content).not.toContain('old context:C')
    expect(JSON.stringify(result.receipts)).toContain('"pluginId":"A"')
    expect(JSON.stringify(result.receipts)).not.toContain('"pluginId":"C"')
  } finally {
    fixture.sqlite.close()
  }
})

it('drops an earlier reused result when its plugin is disabled while another history is pending', async () => {
  const fixture = harness()
  try {
    fixture.register('A', 'a-v1', [promptHook()])
    fixture.register('C', 'c-v1', [promptHook()])
    fixture.setPrevious('A', 'q1')
    fixture.setPrevious('C', 'q1')
    fixture.setHistoryGate('C')
    const context = fixture.makeContext()
    const prepared = context.prepare(fixture.request('q1', false), new AbortController().signal)
    await fixture.historyStarted.promise
    fixture.hooks.unregister('A')
    fixture.releaseHistory()
    const result = await prepared
    expect(fixture.runs).toHaveLength(0)
    expect(result.messages).toHaveLength(1)
    expect(result.messages[0].content).toContain('old context:C')
    expect(result.messages[0].content).not.toContain('old context:A')
    expect(JSON.stringify(result.receipts)).toContain('"pluginId":"C"')
    expect(JSON.stringify(result.receipts)).not.toContain('"pluginId":"A"')
  } finally {
    fixture.sqlite.close()
  }
})

it('drops a reused result when replaced during its own history read', async () => {
  const fixture = harness()
  try {
    fixture.register('A', 'a-v1', [promptHook()])
    fixture.register('C', 'c-v1', [promptHook()])
    fixture.setPrevious('A', 'q1')
    fixture.setPrevious('C', 'q1')
    fixture.setHistoryGate('A')
    const context = fixture.makeContext()
    const prepared = context.prepare(fixture.request('q1', false), new AbortController().signal)
    await fixture.historyStarted.promise
    fixture.hooks.unregister('A')
    fixture.register('A', 'a-v1', [promptHook()])
    fixture.releaseHistory()
    const result = await prepared
    expect(fixture.runs).toHaveLength(0)
    expect(result.messages).toHaveLength(1)
    expect(result.messages[0].content).toContain('old context:C')
    expect(result.messages[0].content).not.toContain('old context:A')
    expect(JSON.stringify(result.receipts)).not.toContain('"pluginId":"A"')
  } finally {
    fixture.sqlite.close()
  }
})

it('does not reuse an old registration after same-digest re-registration', async () => {
  const fixture = harness()
  try {
    fixture.register('A', 'a-v1', [promptHook()])
    fixture.register('C', 'c-v1', [promptHook()])
    fixture.setPrevious('A', 'q1')
    fixture.setPrevious('C', 'q1')
    fixture.setHistoryGate('C')
    const context = fixture.makeContext()
    const prepared = context.prepare(fixture.request('q1', false), new AbortController().signal)
    await fixture.historyStarted.promise
    fixture.hooks.unregister('A')
    fixture.register('A', 'a-v1', [promptHook()])
    fixture.releaseHistory()
    const result = await prepared
    expect(fixture.runs).toHaveLength(0)
    expect(result.messages).toHaveLength(1)
    expect(result.messages[0].content).toContain('old context:C')
    expect(result.messages[0].content).not.toContain('old context:A')
  } finally {
    fixture.sqlite.close()
  }
})

it('drops A when it is disabled while C is being verified', async () => {
  const fixture = harness()
  try {
    const verifyStarted = deferred()
    const verifyGate = deferred()
    let firstVerify = true
    fixture.register('A', 'a-v1', [promptHook()])
    fixture.register('C', 'c-v1', [promptHook()], async () => {
      if (!firstVerify) return
      firstVerify = false
      verifyStarted.resolve()
      await verifyGate.promise
    })
    fixture.setPrevious('A', 'q1')
    fixture.setPrevious('C', 'q1')
    const context = fixture.makeContext()
    const prepared = context.prepare(fixture.request('q1', false), new AbortController().signal)
    await verifyStarted.promise
    fixture.hooks.unregister('A')
    verifyGate.resolve()
    const result = await prepared
    expect(fixture.runs).toHaveLength(0)
    expect(result.messages).toHaveLength(1)
    expect(result.messages[0].content).toContain('old context:C')
    expect(result.messages[0].content).not.toContain('old context:A')
  } finally {
    fixture.sqlite.close()
  }
})

it('finalizes reused sources after the product-context tail waits', async () => {
  const fixture = harness()
  try {
    fixture.register('A', 'a-v1', [promptHook()])
    fixture.register('C', 'c-v1', [promptHook()])
    fixture.setPrevious('A', 'q1')
    fixture.setPrevious('C', 'q1')
    const tailStarted = deferred()
    const tailGate = deferred()
    const context = fixture.makeContext(async () => fixture.scope, {
      ownedPaths: async () => {
        tailStarted.resolve()
        await tailGate.promise
        return []
      },
      memory: async () => ({
        messages: [{ role: 'user', content: 'memory contribution' }]
      })
    })
    const prepared = context.prepare(fixture.request('q1', false), new AbortController().signal)
    await tailStarted.promise
    fixture.hooks.unregister('A')
    tailGate.resolve()
    const result = await prepared
    expect(fixture.runs).toHaveLength(0)
    const content = result.messages.map((message) => message.content).join('\n')
    expect(content).toContain('old context:C')
    expect(content).toContain('memory contribution')
    expect(content).not.toContain('old context:A')
    expect(JSON.stringify(result.receipts)).not.toContain('"pluginId":"A"')
  } finally {
    fixture.sqlite.close()
  }
})

it('bills only contributions that fit before a fresh run', async () => {
  const fixture = harness()
  try {
    fixture.register('A', 'a-v1', [sessionHook()])
    fixture.register('C', 'c-v1', [sessionHook()])
    fixture.register('D', 'd-v1', [promptHook()])
    fixture.setContent('A', 'a'.repeat(5000))
    fixture.setContent('C', 'c'.repeat(5000))
    fixture.setContent('D', 'd'.repeat(3192))
    const context = fixture.makeContext()
    const result = await context.prepare(fixture.request('q1', true), new AbortController().signal)
    const d = fixture.runs.find((run) => run.params.pluginId === 'D')
    expect(d?.params.contextBudget).toBe(3192)
    expect(result.messages).toHaveLength(1)
    expect(result.messages[0].content).toContain('a'.repeat(5000))
    expect(result.messages[0].content).toContain('d'.repeat(3192))
    expect(result.messages[0].content).not.toContain('c'.repeat(5000))
    expect(JSON.stringify(result.receipts)).toContain('"pluginId":"A"')
    expect(JSON.stringify(result.receipts)).not.toContain('"pluginId":"C"')
    expect(JSON.stringify(result.receipts)).toContain('"pluginId":"D"')
  } finally {
    fixture.sqlite.close()
  }
})
