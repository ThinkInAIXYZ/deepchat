import { createServer } from 'node:http'
import { mkdtemp, rm } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { expect, it, vi } from 'vitest'
import { DimModelBridge } from '@/agent/dim/modelBridge'
import { DimProductGateway } from '@/agent/dim/productGateway'
import { DimRuntimeSupervisor } from '@/agent/dim/runtimeSupervisor'
import { DimSessionConnection } from '@/agent/dim/sessionConnection'
import { createDimMemoryRuntime } from '@/agent/dim/memoryRuntime'
import { DimProductContext } from '@/agent/dim/productContext'
import type { DimProductContextRequest } from '@/agent/dim/productGateway'
import type { MemoryRuntimePort } from '@/memory/injection'
import type { SessionDatabase } from '@/session/data/database'
import type { DimSessionBinding } from '@/session/data/tables/dimSessionBindings'

vi.unmock('fs')
vi.unmock('node:fs')

const CONTEXT_MARKER = '<deepchat-context>'
const ROSTER = '<dim-branches> branch registry'
const CONTEXT_MESSAGES = 3
const STATIC_FIELDS = [
  'model',
  'store',
  'include',
  'reasoning',
  'max_output_tokens',
  'tool_choice',
  'tools'
] as const

type WireBody = Record<string, unknown> & {
  input?: Array<Record<string, unknown>>
  stream?: boolean
}

const asText = (item: Record<string, unknown>): string => {
  const content = item.content
  if (typeof content === 'string') return content
  if (!Array.isArray(content)) return ''
  return content
    .map((part) =>
      part && typeof part === 'object' && typeof (part as { text?: unknown }).text === 'string'
        ? (part as { text: string }).text
        : ''
    )
    .join('\n')
}

const isContext = (item: Record<string, unknown>): boolean =>
  item.role === 'user' && asText(item).startsWith(CONTEXT_MARKER)

const sameItem = (left: Record<string, unknown>, right: Record<string, unknown>): boolean =>
  JSON.stringify(left) === JSON.stringify(right)

/** How many leading `input` items both requests share byte for byte. */
const sharedItems = (
  previous: Array<Record<string, unknown>>,
  current: Array<Record<string, unknown>>
): number => {
  let matched = 0
  while (matched < previous.length && matched < current.length) {
    if (!sameItem(previous[matched], current[matched])) break
    matched++
  }
  return matched
}

const sse = (events: unknown[]): string =>
  events.map((event) => `data: ${JSON.stringify(event)}\n\n`).join('')

function functionCall(text: string) {
  const id = `fc-${text}`
  const callId = `call-${text}`
  const args = JSON.stringify({ text })
  return [
    {
      type: 'response.output_item.added',
      output_index: 0,
      item: { type: 'function_call', id, call_id: callId, name: 'probe_echo', arguments: '' }
    },
    { type: 'response.function_call_arguments.delta', item_id: id, output_index: 0, delta: args },
    {
      type: 'response.function_call_arguments.done',
      item_id: id,
      output_index: 0,
      arguments: args
    },
    {
      type: 'response.output_item.done',
      output_index: 0,
      item: { type: 'function_call', id, call_id: callId, name: 'probe_echo', arguments: args }
    }
  ]
}

function answer(text: string) {
  const id = 'msg-answer'
  return [
    {
      type: 'response.output_item.added',
      output_index: 0,
      item: { type: 'message', id, role: 'assistant', content: [] }
    },
    { type: 'response.output_text.delta', item_id: id, output_index: 0, delta: text },
    {
      type: 'response.output_item.done',
      output_index: 0,
      item: {
        type: 'message',
        id,
        role: 'assistant',
        status: 'completed',
        content: [{ type: 'output_text', text, annotations: [] }]
      }
    }
  ]
}

type Harness = {
  requests: WireBody[]
}
/**
 * A local Responses endpoint that answers the first two tool steps of every user turn with a
 * function call and then with text, recording every request exactly as the native host sent it.
 */
async function startEndpoint(): Promise<{
  harness: Harness
  baseUrl: string
  close: () => Promise<void>
}> {
  const harness: Harness = { requests: [] }
  const server = createServer(async (request, response) => {
    let raw = ''
    for await (const chunk of request) raw += chunk.toString('utf8')
    const body = JSON.parse(raw) as WireBody
    harness.requests.push(body)
    const input = body.input ?? []
    // Only real turn inputs advance the tool loop; runtime blocks such as the roster are user
    // messages too but they do not start a turn.
    const isTurnInput = (item: Record<string, unknown>) =>
      item.role === 'user' && !isContext(item) && !asText(item).startsWith('<')
    let lastUser = -1
    for (const [index, item] of input.entries()) if (isTurnInput(item)) lastUser = index
    const toolSteps = input
      .slice(lastUser + 1)
      .filter((item) => item.type === 'function_call_output').length
    const id = `resp-${harness.requests.length}`
    const created = { type: 'response.created', response: { id, model: body.model, created_at: 0 } }
    const completed = {
      type: 'response.completed',
      response: {
        id,
        usage: {
          input_tokens: 0,
          output_tokens: 0,
          total_tokens: 0,
          input_tokens_details: { cached_tokens: 0 }
        }
      }
    }
    const events =
      toolSteps < 2 ? functionCall(`step-${toolSteps + 1}`) : answer(`turn answer ${lastUser}`)
    response
      .writeHead(200, { 'Content-Type': 'text/event-stream' })
      .end(sse([created, ...events, completed]))
  })
  await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve))
  const baseUrl = `http://127.0.0.1:${(server.address() as { port: number }).port}/v1`
  return {
    harness,
    baseUrl,
    close: async () => {
      server.closeAllConnections()
      await new Promise<void>((resolve) => server.close(() => resolve()))
    }
  }
}

it.runIf(process.env.DEEPCHAT_DIM_SMOKE === '1')(
  'keeps every tool continuation of a turn a prefix extension of the previous Responses request',
  async () => {
    const endpoint = await startEndpoint()
    const profile = await mkdtemp(path.join(os.tmpdir(), 'dc-dim-responses-prefix-'))
    const gateway = new DimProductGateway({
      resolve: async () => ({
        version: 'prefix-probe/v1',
        tools: [
          {
            name: 'probe_echo',
            description: 'Return the given text without side effects.',
            inputSchema: {
              type: 'object',
              additionalProperties: false,
              required: ['text'],
              properties: { text: { type: 'string' } }
            },
            source: 'extension',
            risk: 'session'
          }
        ],
        execute: async (call) => ({
          content: `echo:${String(call.arguments.text)}`,
          // A tool that reports conversation context renders as a user message in the middle of
          // the turn, exactly like the native branch roster does.
          ...(call.arguments.text === 'step-2'
            ? { contextMessages: [{ role: 'user', content: ROSTER }] }
            : {})
        })
      }),
      context: async () => ({
        messages: ['skills', 'memory', 'roots'].map((name) => ({
          role: 'user' as const,
          content: `${name} context`
        })),
        receipts: []
      })
    })
    const host = new DimRuntimeSupervisor({
      runtimeRoot: path.resolve('runtime/dim'),
      profileRoot: profile,
      nodeExecutable: path.resolve(
        'runtime/node',
        ...(process.platform === 'win32' ? ['node.exe'] : ['bin', 'node'])
      ),
      nativePlugins: true,
      gateway,
      contextBridge: true
    })
    let reader: DimSessionConnection | undefined
    try {
      const client = await host.start()
      const model = await new DimModelBridge(host).configure({
        key: 'responses-prefix-probe',
        displayName: 'Responses prefix probe',
        connection: {
          driverKind: 'openai-responses',
          baseUrl: endpoint.baseUrl,
          auth: { type: 'anonymous' }
        },
        model: {
          modelId: 'gpt-6.3-astra',
          displayName: 'Responses prefix probe',
          status: 'active',
          capabilities: {
            modalities: ['text'],
            structuredOutput: false,
            vision: false,
            audio: false,
            reasoning: true,
            contextWindow: 200_000,
            maxOutputTokens: 4096,
            toolCalling: true,
            streaming: true
          }
        }
      })
      const { agentId } = await client.call<{ agentId: string }>('agent.create', {
        profile: { name: 'Responses prefix probe', description: '', systemPrompt: '' }
      })
      const { sessionId } = await client.call<{ sessionId: string }>('deepchat.host.launch', {
        cwd: profile,
        agent: agentId,
        model: { ...model },
        policy: { preset: 'full-access' }
      })
      const ref = { sessionId, branchId: 'main' }
      await client.call('session.deepchat_native.configure', {
        ...ref,
        config: { reasoning: { effort: 'high' } }
      })
      await client.call('session.deepchat_tools.refresh', ref)
      reader = new DimSessionConnection(
        client,
        ref,
        () => {},
        (error) => {
          throw error
        },
        '0'
      )
      await reader.start()
      for (const turn of ['first turn', 'second turn', 'third turn']) {
        await reader.send(turn)
        await reader.waitIdle()
      }
      expect(endpoint.harness.requests).toHaveLength(10)
      const conversation = endpoint.harness.requests.filter((body) => Array.isArray(body.tools))
      expect(conversation).toHaveLength(9)
      const inputs = conversation.map((body) => body.input ?? [])

      // The static part of the request never moves between model calls, so the previous
      // request's implicit cache write stays usable.
      expect(
        new Set(
          conversation.map((body) => JSON.stringify(STATIC_FIELDS.map((field) => body[field])))
        ).size
      ).toBe(1)
      expect(conversation.every((body) => !('instructions' in body))).toBe(true)
      expect(inputs[0][0]).toMatchObject({ role: 'developer' })
      expect(inputs[0][0]).not.toHaveProperty('type')

      // The three product context messages travel together after the first accepted user input
      // of the conversation and stay there while they are unchanged: no turn accumulates a copy
      // and no later tool item or runtime message can displace them.
      for (const [index, input] of inputs.entries()) {
        const contexts = input.filter(isContext)
        expect(contexts, `request ${index}`).toHaveLength(CONTEXT_MESSAGES)
        const anchor = input.findIndex(isContext)
        expect(anchor, `request ${index}`).toBe(inputs[0].findIndex(isContext))
        expect(input.slice(anchor, anchor + CONTEXT_MESSAGES).every(isContext)).toBe(true)
        expect(asText(input[anchor - 1]), `request ${index} anchors on the user input`).toBe(
          'first turn'
        )
        // Every request ends on a message the implicit cache may write after, so the next
        // request can reuse that boundary instead of a tail the following step replaces.
        const last = input.at(-1)!
        expect(
          last.role === 'user' || last.type === 'function_call_output',
          `request ${index} ends on an eligible message`
        ).toBe(true)
      }

      // Every continuation, inside a turn and across a user turn, extends the previous request
      // instead of replacing its tail, which is what the tool loop needs for an implicit prefix
      // cache to write and reuse one boundary.
      const pairs = inputs.slice(1).map((input, index) => ({
        matched: sharedItems(inputs[index], input),
        previous: inputs[index].length
      }))
      for (const [index, pair] of pairs.entries())
        expect(pair, `pair ${index}`).toEqual({
          matched: inputs[index].length,
          previous: inputs[index].length
        })

      // The runtime message that arrives after the second tool result is delivered, not dropped,
      // one per turn, and it did not move the product context.
      expect(inputs[2].filter((item) => asText(item) === ROSTER)).toHaveLength(1)
      expect(inputs[8].filter((item) => asText(item) === ROSTER)).toHaveLength(3)
    } finally {
      await reader?.close()
      await host.stop()
      await gateway.stop()
      await endpoint.close()
      await rm(profile, { recursive: true, force: true })
    }
  },
  180_000
)

it.runIf(process.env.DEEPCHAT_DIM_SMOKE === '1')(
  'delivers a changed product context instead of replaying the previous tool step',
  async () => {
    const endpoint = await startEndpoint()
    const profile = await mkdtemp(path.join(os.tmpdir(), 'dc-dim-responses-context-'))
    let contributions = 0
    const gateway = new DimProductGateway({
      resolve: async () => ({
        version: 'prefix-probe/v1',
        tools: [
          {
            name: 'probe_echo',
            description: 'Return the given text without side effects.',
            inputSchema: {
              type: 'object',
              additionalProperties: false,
              required: ['text'],
              properties: { text: { type: 'string' } }
            },
            source: 'extension',
            risk: 'session'
          }
        ],
        execute: async (call) => ({ content: `echo:${String(call.arguments.text)}` })
      }),
      context: async () => {
        contributions += 1
        // The first step injects one revision; the second replaces it and the third keeps the
        // replacement, so the outbound stream shows one necessary mismatch and the recovery.
        const revision = Math.min(contributions, 2)
        return {
          messages: [
            { role: 'user' as const, content: 'skills context' },
            { role: 'user' as const, content: `memory revision ${revision}` },
            { role: 'user' as const, content: 'roots context' }
          ],
          receipts: []
        }
      }
    })
    const host = new DimRuntimeSupervisor({
      runtimeRoot: path.resolve('runtime/dim'),
      profileRoot: profile,
      nodeExecutable: path.resolve(
        'runtime/node',
        ...(process.platform === 'win32' ? ['node.exe'] : ['bin', 'node'])
      ),
      nativePlugins: true,
      gateway,
      contextBridge: true
    })
    let reader: DimSessionConnection | undefined
    try {
      const client = await host.start()
      const model = await new DimModelBridge(host).configure({
        key: 'responses-context-probe',
        displayName: 'Responses context probe',
        connection: {
          driverKind: 'openai-responses',
          baseUrl: endpoint.baseUrl,
          auth: { type: 'anonymous' }
        },
        model: {
          modelId: 'gpt-6.3-astra',
          displayName: 'Responses context probe',
          status: 'active',
          capabilities: {
            modalities: ['text'],
            structuredOutput: false,
            vision: false,
            audio: false,
            reasoning: true,
            contextWindow: 200_000,
            maxOutputTokens: 4096,
            toolCalling: true,
            streaming: true
          }
        }
      })
      const { agentId } = await client.call<{ agentId: string }>('agent.create', {
        profile: { name: 'Responses context probe', description: '', systemPrompt: '' }
      })
      const { sessionId } = await client.call<{ sessionId: string }>('deepchat.host.launch', {
        cwd: profile,
        agent: agentId,
        model: { ...model },
        policy: { preset: 'full-access' }
      })
      const ref = { sessionId, branchId: 'main' }
      await client.call('session.deepchat_tools.refresh', ref)
      reader = new DimSessionConnection(
        client,
        ref,
        () => {},
        (error) => {
          throw error
        },
        '0'
      )
      await reader.start()
      await reader.send('context turn')
      await reader.waitIdle()
      const inputs = endpoint.harness.requests
        .filter((body) => Array.isArray(body.tools))
        .map((body) => body.input ?? [])
      expect(inputs).toHaveLength(3)
      // A changed block cannot keep the old position: the request restarts at that message, the
      // new content is delivered and nothing of the old one is replayed.
      const matched = sharedItems(inputs[0], inputs[1])
      expect(isContext(inputs[0][matched])).toBe(true)
      expect(isContext(inputs[1][matched])).toBe(true)
      expect(inputs[1][matched]).not.toEqual(inputs[0][matched])
      expect(inputs[1].filter(isContext)).toHaveLength(CONTEXT_MESSAGES)
      expect(contributions).toBe(3)
      // The next step of the same turn extends the replacement, so the mismatch costs one
      // request instead of the rest of the turn.
      expect(sharedItems(inputs[1], inputs[2])).toBe(inputs[1].length)
    } finally {
      await reader?.close()
      await host.stop()
      await gateway.stop()
      await endpoint.close()
      await rm(profile, { recursive: true, force: true })
    }
  },
  180_000
)

it.runIf(process.env.DEEPCHAT_DIM_SMOKE === '1')(
  'drops a revoked memory from the next outbound request of the same turn',
  async () => {
    const endpoint = await startEndpoint()
    const profile = await mkdtemp(path.join(os.tmpdir(), 'dc-dim-responses-memory-'))
    const native = { sessionId: '' }
    const binding: DimSessionBinding = {
      sessionId: 'desktop-memory',
      dimSessionId: 'native-memory',
      branchId: 'main',
      generation: 1,
      cursor: '0',
      nextOrderSeq: 1,
      status: 'idle',
      activeTurnId: null,
      assistantMessageId: null
    }
    const database = {
      dimSessionBindingsTable: {
        get: () => binding,
        getByNative: (nativeId: string) => (nativeId === native.sessionId ? binding : undefined)
      },
      deepchatSessionsTable: { get: () => ({ provider_id: 'provider', model_id: 'model' }) },
      dimScopeChangesTable: { get: () => undefined }
    } as unknown as SessionDatabase
    const memory = {
      active: [{ id: 'm1', content: 'probe-memory-7c1f' }],
      revision: 0
    }
    const memoryPort = {
      isEnabled: () => true,
      captureExecutionToken: (agentId: string) => ({ agentId, generation: 0 }),
      canContinueExecution: () => true,
      captureReadRevision: () => memory.revision,
      getInjectionTokenBudget: () => 4000,
      buildInjection: async () =>
        memory.active.length
          ? {
              payload: {
                selfModel: null,
                memories: memory.active.map((item) => ({
                  id: item.id,
                  kind: 'episodic' as const,
                  content: item.content
                }))
              },
              manifest: {
                policyVersion: 1,
                selected: memory.active.map((item) => ({
                  id: item.id,
                  kind: 'episodic' as const
                })),
                dropped: [],
                tokenBudget: 4000,
                estimatedTokens: 20
              }
            }
          : null,
      buildDirectiveContribution: () => ({ content: null, manifest: null, anchorEntryId: null }),
      recordInjectionAccess: () => {},
      extractAndStore: async () => ({ ok: true, createdIds: [] }),
      maybeReflect: async () => null,
      maybeEvolvePersona: async () => null
    } as unknown as MemoryRuntimePort
    const runtime = createDimMemoryRuntime({
      database,
      // The audit anchor is the only native call this path makes; it has no memory content.
      host: { start: async () => ({ call: async () => ({ entryId: null }) }) } as never,
      port: memoryPort,
      identity: { getAgentId: () => 'agent', getSessionKind: () => null },
      transcript: { getNextOrderSeq: () => 1, getMessagesUpToOrderSeq: () => [] },
      cursors: {
        getMemoryCursorOrderSeq: () => null,
        updateMemoryCursorOrderSeq: () => {},
        rewindMemoryCursorOrderSeq: () => {}
      }
    })
    let incoming: DimProductContextRequest | null = null
    const context = new DimProductContext({
      database,
      content: {
        latest: async () => ({
          through: incoming?.through ?? '0',
          event: {
            id: 'event',
            sequence: incoming?.through ?? '0',
            create_at: 1,
            type: 'model',
            name: 'start',
            data: { turn_id: incoming?.turnId, request_id: incoming?.requestId }
          }
        })
      },
      authorize: () => {},
      prepare: (scope, request, signal) => runtime.contribute(scope, request, signal)
    })
    const gateway = new DimProductGateway({
      resolve: async () => ({
        version: 'memory-probe/v1',
        tools: [
          {
            name: 'probe_echo',
            description: 'Return the given text without side effects.',
            inputSchema: {
              type: 'object',
              additionalProperties: false,
              required: ['text'],
              properties: { text: { type: 'string' } }
            },
            source: 'extension',
            risk: 'session'
          }
        ],
        execute: async () => {
          // The first tool call archives the injected memory while the turn keeps going.
          memory.active = []
          memory.revision += 1
          return { content: 'archived' }
        }
      }),
      context: async (request, signal) => {
        incoming = request
        return context.prepare(request, signal)
      }
    })
    const host = new DimRuntimeSupervisor({
      runtimeRoot: path.resolve('runtime/dim'),
      profileRoot: profile,
      nodeExecutable: path.resolve(
        'runtime/node',
        ...(process.platform === 'win32' ? ['node.exe'] : ['bin', 'node'])
      ),
      nativePlugins: true,
      gateway,
      contextBridge: true
    })
    let reader: DimSessionConnection | undefined
    try {
      const client = await host.start()
      const model = await new DimModelBridge(host).configure({
        key: 'responses-memory-probe',
        displayName: 'Responses memory probe',
        connection: {
          driverKind: 'openai-responses',
          baseUrl: endpoint.baseUrl,
          auth: { type: 'anonymous' }
        },
        model: {
          modelId: 'gpt-6.3-astra',
          displayName: 'Responses memory probe',
          status: 'active',
          capabilities: {
            modalities: ['text'],
            structuredOutput: false,
            vision: false,
            audio: false,
            reasoning: true,
            contextWindow: 200_000,
            maxOutputTokens: 4096,
            toolCalling: true,
            streaming: true
          }
        }
      })
      const { agentId } = await client.call<{ agentId: string }>('agent.create', {
        profile: { name: 'Responses memory probe', description: '', systemPrompt: '' }
      })
      const launched = await client.call<{ sessionId: string }>('deepchat.host.launch', {
        cwd: profile,
        agent: agentId,
        model: { ...model },
        policy: { preset: 'full-access' }
      })
      native.sessionId = launched.sessionId
      const ref = { sessionId: launched.sessionId, branchId: 'main' }
      await client.call('session.deepchat_tools.refresh', ref)
      reader = new DimSessionConnection(
        client,
        ref,
        () => {},
        (error) => {
          throw error
        },
        '0'
      )
      await reader.start()
      await reader.send('memory turn')
      await reader.waitIdle()
      const inputs = endpoint.harness.requests
        .filter((body) => Array.isArray(body.tools))
        .map((body) => body.input ?? [])
      expect(inputs).toHaveLength(3)
      const texts = inputs.map((input) =>
        input
          .filter((item) => item.role !== 'developer')
          .map(asText)
          .join('\n')
      )
      expect(texts[0]).toContain('probe-memory-7c1f')
      // The archived memory is neither resent nor replaced by a copy of itself: the block loses
      // exactly that one message.
      expect(texts[1]).not.toContain('probe-memory-7c1f')
      // Nothing else was injected for this turn, so the block is gone rather than emptied and
      // the request carries no stale copy of it.
      expect(inputs[1].filter(isContext)).toHaveLength(0)
      expect(inputs[2].filter(isContext)).toHaveLength(0)
      // One necessary mismatch at the eviction, then the turn continues from the new block.
      expect(sharedItems(inputs[1], inputs[2])).toBe(inputs[1].length)
    } finally {
      await reader?.close()
      await host.stop()
      await gateway.stop()
      await endpoint.close()
      await rm(profile, { recursive: true, force: true })
    }
  },
  180_000
)
