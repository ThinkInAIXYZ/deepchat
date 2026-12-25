import { createServer } from 'node:http'
import { mkdtemp, rm } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { expect, it, vi } from 'vitest'
import { DimModelBridge } from '@/agent/dim/modelBridge'
import { DimProductGateway } from '@/agent/dim/productGateway'
import { DimRuntimeSupervisor } from '@/agent/dim/runtimeSupervisor'
import { DimSessionConnection } from '@/agent/dim/sessionConnection'

vi.unmock('fs')
vi.unmock('node:fs')

const CONTEXT_MARKER = '<deepchat-context>'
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
    let lastUser = -1
    for (const [index, item] of input.entries())
      if (item.role === 'user' && !isContext(item)) lastUser = index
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
        execute: async (call) => ({ content: `echo:${String(call.arguments.text)}` })
      }),
      context: async (request) => ({
        messages: ['skills', 'memory', 'roots'].map((name) => ({
          role: 'user' as const,
          content: `${name} context for ${request.turnId}`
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

      // The three product context messages travel together directly after the accepted user
      // input, so a later tool item can never displace them and no turn accumulates copies.
      for (const [index, input] of inputs.entries()) {
        const contexts = input.filter(isContext)
        expect(contexts, `request ${index}`).toHaveLength(CONTEXT_MESSAGES)
        const anchor = input.findIndex(isContext)
        expect(anchor, `request ${index}`).toBeGreaterThan(0)
        expect(input.slice(anchor, anchor + CONTEXT_MESSAGES).every(isContext)).toBe(true)
        expect(input[anchor - 1].role, `request ${index} anchors on the user input`).toBe('user')
        expect(asText(input[anchor - 1]), `request ${index}`).toMatch(/^(first|second|third) turn$/)
        // Every request ends on a message the implicit cache may write after, so the next
        // request can reuse that boundary instead of a tail the following step replaces.
        const last = input.at(-1)!
        expect(
          last.type === 'function_call_output' || isContext(last),
          `request ${index} ends on an eligible message`
        ).toBe(true)
      }

      // Every continuation of one user turn extends the previous request instead of replacing
      // its tail, which is what the tool loop needs for an implicit prefix cache to hit.
      const pairs = inputs.slice(1).map((input, index) => ({
        matched: sharedItems(inputs[index], input),
        previous: inputs[index].length
      }))
      for (const index of [0, 1, 3, 4, 6, 7])
        expect(pairs[index], `pair ${index}`).toEqual({
          matched: inputs[index].length,
          previous: inputs[index].length
        })

      // A new user turn cannot replay the previous turn's transient context, so it resumes at
      // the first message of that turn and only loses that turn's own tool trajectory.
      for (const index of [2, 5]) {
        const turnStart = pairs[index]
        expect(turnStart.matched).toBeLessThan(turnStart.previous)
        expect(isContext(inputs[index][turnStart.matched]), `pair ${index}`).toBe(true)
      }
      expect(pairs[5].matched).toBeGreaterThan(pairs[2].matched)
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
        return {
          messages: [
            { role: 'user' as const, content: 'skills context' },
            { role: 'user' as const, content: `memory revision ${contributions}` },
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
      const matched = sharedItems(inputs[0], inputs[1])
      expect(isContext(inputs[0][matched])).toBe(true)
      expect(isContext(inputs[1][matched])).toBe(true)
      expect(inputs[1][matched]).not.toEqual(inputs[0][matched])
      expect(inputs[1].filter(isContext)).toHaveLength(CONTEXT_MESSAGES)
      expect(contributions).toBe(3)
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
