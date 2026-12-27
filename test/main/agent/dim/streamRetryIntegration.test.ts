import { createServer, type ServerResponse } from 'node:http'
import { mkdtemp, rm } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { randomUUID } from 'node:crypto'
import { expect, it, vi } from 'vitest'
import { DimContent } from '@/agent/dim/content'
import { DimProductContext } from '@/agent/dim/productContext'
import { DimScopes } from '@/agent/dim/scopes'
import type { SessionDatabase } from '@/session/data/database'
import { DimRuntimeSupervisor } from '@/agent/dim/runtimeSupervisor'
import { DimModelBridge } from '@/agent/dim/modelBridge'
import { DimProductGateway } from '@/agent/dim/productGateway'
import { DimSessionControls } from '@/agent/dim/sessionControls'
import { projectDimEvent, dimProjectionInputKey } from '@/agent/dim/messageProjection'
import type { DimSessionBinding } from '@/session/data/tables/dimSessionBindings'
import type { ChatMessageRecord, MessageMetadata } from '@shared/types/agent-interface'
import type { DimEvent } from '@/agent/dim/sessionConnection'

vi.unmock('fs')
vi.unmock('node:fs')

type Json = Record<string, unknown>
const data = (value: Json) => `data: ${JSON.stringify(value)}\n\n`

function chunk(delta: Json, finish: string | null, usage?: Json): string {
  return data({
    id: 'fixture',
    object: 'chat.completion.chunk',
    created: 0,
    model: 'fixture',
    choices: [{ index: 0, delta, finish_reason: finish }],
    ...(usage ? { usage } : {})
  })
}

const usage = (prompt: number, completion: number) => ({
  prompt_tokens: prompt,
  completion_tokens: completion,
  total_tokens: prompt + completion
})

function markerOf(body: Json & { messages?: Array<{ role?: string; content?: unknown }> }) {
  const messages = body.messages ?? []
  const lastUser = [...messages].reverse().find((message) => message.role === 'user')
  const text =
    typeof lastUser?.content === 'string'
      ? lastUser.content
      : JSON.stringify(lastUser?.content ?? '')
  return text.match(/[A-Z_]{4,}/)?.[0] ?? ''
}

async function readHistory(
  client: { call<T>(method: string, params: unknown): Promise<T> },
  ref: { sessionId: string; branchId: string }
): Promise<DimEvent[]> {
  const events: DimEvent[] = []
  let after = '0'
  for (let page = 0; page < 40; page += 1) {
    const result = await client.call<{ through: string | number; events: DimEvent[] }>(
      'deepchat.storage.history',
      { ...ref, after, limit: 200 }
    )
    events.push(...result.events)
    const last = result.events.at(-1)
    if (!last || BigInt(String(last.sequence)) >= BigInt(String(result.through))) break
    after = String(last.sequence)
  }
  return events
}

function project(events: DimEvent[], dimSessionId: string) {
  let binding: DimSessionBinding = {
    sessionId: 'probe',
    dimSessionId,
    branchId: 'main',
    generation: 1,
    cursor: '0',
    nextOrderSeq: 1,
    activeTurnId: null,
    assistantMessageId: null,
    status: 'idle'
  }
  const messages = new Map<string, ChatMessageRecord>()
  const inputs = new Map<string, DimEvent>()
  for (const event of events) {
    const projected = projectDimEvent(
      binding,
      event,
      (id) => messages.get(id) ?? null,
      (id) => inputs.get(id) ?? null
    )
    binding = projected.binding
    for (const input of projected.inputEvents ?? []) inputs.set(dimProjectionInputKey(input), input)
    for (const input of projected.consumedInputs ?? []) inputs.delete(input)
    for (const retraction of projected.retractions ?? []) messages.delete(retraction)
    for (const message of projected.messages) messages.set(message.id, message)
  }
  return { binding, messages: [...messages.values()] }
}

function assistantView(message: ChatMessageRecord) {
  const metadata = JSON.parse(message.metadata) as MessageMetadata
  const blocks = JSON.parse(message.content) as Array<{
    type?: string
    content?: string
    status?: string
    tool_call?: { id?: string; name?: string }
  }>
  return {
    status: message.status,
    runOutcome: metadata.runOutcome,
    blocks: blocks.map((block) => ({
      type: block.type,
      content: typeof block.content === 'string' ? block.content : '',
      status: block.status,
      tool: block.tool_call?.name ?? null
    }))
  }
}

it.runIf(process.env.DEEPCHAT_DIM_SMOKE === '1')(
  'retries a stream cut only before any committed output on the real native host',
  async () => {
    const attempts = new Map<string, number>()
    const toolExecutions: string[] = []
    let steeringStream: ServerResponse | undefined
    let retryHeaders: ServerResponse | undefined
    const server = createServer(async (request, response) => {
      let raw = ''
      for await (const part of request) raw += part
      const body = (raw ? JSON.parse(raw) : {}) as Json & {
        messages?: Array<{ role?: string; content?: unknown }>
        tools?: Array<{ function?: { name?: string } }>
      }
      const tools = (body.tools ?? []).map((tool) => tool.function?.name ?? '')
      const titleLike = JSON.stringify(body.messages ?? []).includes('Write a short title')
      if (!tools.length || titleLike) {
        response.writeHead(200, { 'Content-Type': 'text/event-stream' })
        response.end(
          chunk({ role: 'assistant', content: 'title' }, 'stop', usage(10, 1)) + 'data: [DONE]\n\n'
        )
        return
      }
      const marker = markerOf(body)
      const attempt = (attempts.get(marker) ?? 0) + 1
      attempts.set(marker, attempt)
      const mixed = marker === 'STEER_MIXED'
      if ((mixed && attempt <= 5) || (marker === 'STEER_BACKOFF' && attempt === 2)) {
        response.writeHead(503, {
          'Content-Type': 'application/json',
          'Retry-After': mixed ? '0' : '32'
        })
        response.end(JSON.stringify({ error: { message: 'unavailable', type: 'server_error' } }))
        return
      }
      response.writeHead(200, { 'Content-Type': 'text/event-stream' })

      if (marker === 'RETRY_THINK') {
        if (attempt === 1) {
          response.write(chunk({ role: 'assistant', reasoning_content: 'half-thought' }, null))
          response.end()
          return
        }
        response.write(chunk({ role: 'assistant', reasoning_content: 'final-thought' }, null))
        response.write(chunk({ role: 'assistant', content: 'answer after retry' }, null))
        response.end(chunk({}, 'stop', usage(150, 7)) + 'data: [DONE]\n\n')
        return
      }

      if (marker === 'CUT_TEXT') {
        response.write(chunk({ role: 'assistant', content: 'half answer' }, null))
        response.end()
        return
      }

      if ((marker === 'STEER_THINK' || marker === 'WITHDRAW_THINK') && attempt === 1) {
        steeringStream = response
        response.write(chunk({ role: 'assistant', reasoning_content: 'discard this' }, null))
        return
      }
      if (marker === 'STEER_SECOND' || marker === 'STOP_SECOND') {
        response.write(
          chunk({ role: 'assistant', reasoning_content: attempt === 1 ? 'cut' : marker }, null)
        )
        if (attempt === 1) response.end()
        else steeringStream = response
        return
      }
      if (marker === 'STEER_RETRY' || marker === 'STEER_BACKOFF' || mixed) {
        if (attempt === (mixed ? 6 : 1)) {
          response.end(chunk({ role: 'assistant', reasoning_content: 'cut' }, null))
        } else {
          response.flushHeaders()
          retryHeaders = response
        }
        return
      }
      if (marker === 'WITHDRAW_THINK') {
        response.end(chunk({ role: 'assistant', content: 'resumed' }, 'stop') + 'data: [DONE]\n\n')
        return
      }
      if (marker === 'CORRECTION') {
        response.end(
          chunk({ role: 'assistant', content: 'corrected' }, 'stop') + 'data: [DONE]\n\n'
        )
        return
      }

      // A stale retry would execute the old instruction before the correction.
      const stale = marker === 'STEER_THINK' && attempt === 2
      if (marker === 'TOOL_THEN_CUT' || stale) {
        if (attempt === 1 || stale) {
          response.end(
            chunk(
              {
                role: 'assistant',
                reasoning_content: 'tool thought',
                tool_calls: [
                  {
                    index: 0,
                    id: stale ? 'stale' : 'call-retry',
                    type: 'function',
                    function: { name: 'probe_count', arguments: '{}' }
                  }
                ]
              },
              'tool_calls',
              usage(100, 5)
            ) + 'data: [DONE]\n\n'
          )
          return
        }
        if (attempt === 2) {
          response.write(chunk({ role: 'assistant', reasoning_content: 'cut after tool' }, null))
          response.end()
          return
        }
        response.write(chunk({ role: 'assistant', reasoning_content: 'retried after tool' }, null))
        response.write(chunk({ role: 'assistant', content: 'tool answer' }, null))
        response.end(chunk({}, 'stop', usage(200, 6)) + 'data: [DONE]\n\n')
        return
      }

      if (marker === 'COMMITTED_THOUGHT_BLANK') {
        response.write(chunk({ role: 'assistant', reasoning_content: 'closed thought' }, null))
        response.write(chunk({ role: 'assistant', content: ' ' }, null))
        response.end()
        return
      }

      if (marker === 'DOUBLE_CUT') {
        response.write(
          chunk({ role: 'assistant', reasoning_content: `attempt-${attempt}-thought` }, null)
        )
        response.end()
        return
      }

      if (marker === 'CANCEL_WAIT') {
        response.write(chunk({ role: 'assistant', reasoning_content: 'about to retry' }, null))
        response.end()
        return
      }

      response.end(chunk({ role: 'assistant', content: 'unexpected' }, 'stop') + 'data: [DONE]\n\n')
    })
    await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve))
    const profile = await mkdtemp(path.join(os.tmpdir(), 'dc-stream-retry-'))
    let binding: DimSessionBinding
    const database = {
      dimSessionBindingsTable: { get: () => binding, getByNative: () => binding },
      dimScopeChangesTable: { get: () => undefined },
      dimSessionScopesTable: { list: () => [binding] }
    } as unknown as SessionDatabase
    const context = new DimProductContext({
      database,
      content: { latest: (...args) => new DimContent(host).latest(...args) },
      resolve: (request, signal) => new DimScopes({ database, host }).context(request, signal),
      authorize: () => {},
      prepare: async () => ({ messages: [] })
    })
    const gateway = new DimProductGateway({
      context: context.prepare,
      resolve: async () => ({
        version: 'stream-retry/v1',
        tools: [
          {
            name: 'probe_count',
            description: 'Synthetic counter with no side effects.',
            inputSchema: { type: 'object', additionalProperties: false, properties: {} },
            source: 'extension',
            risk: 'session'
          }
        ],
        execute: async (call) => {
          toolExecutions.push(String(call.callId))
          return { content: `count-${toolExecutions.length}` }
        }
      })
    })
    const host = new DimRuntimeSupervisor({
      runtimeRoot: path.resolve(process.env.DEEPCHAT_DIM_TEST_RUNTIME_ROOT ?? 'runtime/dim'),
      profileRoot: profile,
      nodeExecutable: path.resolve(
        'runtime/node',
        ...(process.platform === 'win32' ? ['node.exe'] : ['bin', 'node'])
      ),
      nativePlugins: true,
      contextBridge: true,
      gateway
    })
    try {
      const client = await host.start()
      const model = await new DimModelBridge(host).configure({
        key: 'stream-retry',
        displayName: 'Stream retry probe',
        connection: {
          driverKind: 'openai-compatible',
          auth: { type: 'anonymous' },
          baseUrl: `http://127.0.0.1:${(server.address() as { port: number }).port}/v1`
        },
        model: {
          modelId: 'stream-retry',
          displayName: 'Stream retry probe',
          status: 'active',
          capabilities: {
            modalities: ['text'],
            toolCalling: true,
            streaming: true,
            structuredOutput: false,
            vision: false,
            audio: false,
            reasoning: true,
            contextWindow: 1000000,
            maxOutputTokens: 32000
          }
        }
      })
      const launched = await client.call<{ sessionId: string }>('deepchat.host.launch', {
        model: { ...model },
        cwd: profile,
        tools: []
      })
      const ref = { sessionId: launched.sessionId, branchId: 'main' }
      const controls = new DimSessionControls(host)
      await controls.call('native_configure', ref, {
        config: { maxTokens: 32000, temperature: 0 },
        replace: true,
        limits: { contextWindow: 1000000, maxOutputTokens: 32000 },
        productPermissionMode: 'default',
        toolMode: 'minimal'
      })
      await client.call('session.deepchat_tools.refresh', ref)

      binding = project([], ref.sessionId).binding
      const submit = async (
        mode: 'queue' | 'steer',
        marker: string,
        maxProviderRounds?: number
      ) => {
        const submissionId = randomUUID()
        const text = `RUN ${marker}`
        const { inputId } = await client.call<{ inputId: string }>(
          'session.deepchat_inputs.submit',
          {
            ...ref,
            input: {
              submission_id: submissionId,
              mode,
              user: { content: [{ type: 'text', text }] }
            },
            representation: { text, files: [], links: [], search: false, think: false },
            ...(maxProviderRounds !== undefined ? { maxProviderRounds } : {})
          }
        )
        return { inputId, submissionId }
      }
      let previousCount = 0
      const send = async (marker: string, expectedSteps = 1, maxProviderRounds?: number) => {
        await submit('queue', marker, maxProviderRounds)
        await client.call('deepchat.host.idle', ref)
        const events = await readHistory(client, ref)
        const added = events.slice(previousCount)
        previousCount = events.length
        const steps = added.filter((event) => event.name === 'model-start')
        expect(steps).toHaveLength(expectedSteps)
        const projected = project(events, launched.sessionId)
        const assistants = projected.messages.filter((message) => message.role === 'assistant')
        return assistantView(assistants.at(-1)!)
      }

      const retry = await send('RETRY_THINK')
      expect(attempts.get('RETRY_THINK')).toBe(2)
      expect(retry.status).toBe('sent')
      expect(retry.blocks.filter((block) => block.type === 'reasoning_content')).toEqual([
        expect.objectContaining({ content: 'final-thought', status: 'success' })
      ])
      expect(retry.blocks.filter((block) => block.type === 'content')).toEqual([
        expect.objectContaining({ content: 'answer after retry', status: 'success' })
      ])

      const textCut = await send('CUT_TEXT')
      expect(attempts.get('CUT_TEXT')).toBe(1)
      expect(textCut.status).toBe('error')
      expect(textCut.runOutcome).toBe('error')
      expect(textCut.blocks).toEqual(
        expect.arrayContaining([
          expect.objectContaining({ type: 'content', content: 'half answer', status: 'error' }),
          expect.objectContaining({ type: 'error', status: 'error' })
        ])
      )

      const toolCut = await send('TOOL_THEN_CUT', 2)
      expect(attempts.get('TOOL_THEN_CUT')).toBe(3)
      expect(toolExecutions).toEqual(['call-retry'])
      expect(toolCut.status).toBe('sent')
      expect(toolCut.blocks.filter((block) => block.type === 'reasoning_content')).toEqual([
        expect.objectContaining({ content: 'tool thought', status: 'success' }),
        expect.objectContaining({ content: 'retried after tool', status: 'success' })
      ])
      expect(toolCut.blocks.filter((block) => block.type === 'content')).toEqual([
        expect.objectContaining({ content: 'tool answer', status: 'success' })
      ])
      expect(toolCut.blocks.filter((block) => block.type === 'tool_call')).toEqual([
        expect.objectContaining({ tool: 'probe_count', status: 'success' })
      ])

      const doubleCut = await send('DOUBLE_CUT')
      expect(attempts.get('DOUBLE_CUT')).toBe(2)
      expect(doubleCut.status).toBe('error')
      expect(doubleCut.runOutcome).toBe('error')
      expect(doubleCut.blocks.filter((block) => block.type === 'reasoning_content')).toEqual([])
      expect(doubleCut.blocks.filter((block) => block.type === 'content')).toEqual([])

      const committedThought = await send('COMMITTED_THOUGHT_BLANK')
      expect(attempts.get('COMMITTED_THOUGHT_BLANK')).toBe(1)
      expect(committedThought.status).toBe('error')
      expect(committedThought.blocks.filter((block) => block.type === 'reasoning_content')).toEqual(
        [expect.objectContaining({ content: 'closed thought', status: 'success' })]
      )
      expect(committedThought.blocks.filter((block) => block.type === 'content')).toEqual([
        expect.objectContaining({ content: ' ', status: 'error' })
      ])

      // Stop only after the host reports backoff, while it still owns this request.
      const observer = await host.openConnection()
      await observer.call('session.attach', { sessionId: ref.sessionId })
      let waiting: Json | undefined
      let thinking = false
      let retryTurn: string | undefined
      observer.on('notification', ({ method, params }) => {
        if (method !== 'session.model.progress') return
        if (params.retry) waiting = params
        if (params.thinking === 'discard this') thinking = true
        if (params.thinking === 'STEER_SECOND' || params.thinking === 'STOP_SECOND') {
          retryTurn = String(params.turnId)
        }
      })
      const pending = send('CANCEL_WAIT')
      await expect
        .poll(() => waiting, { timeout: 10_000 })
        .toMatchObject({
          retry: { attempt: 2, kind: 'malformed_response' },
          thinking: '',
          text: ''
        })
      await client.call('deepchat.host.stop', ref)
      const cancelled = await pending
      expect(attempts.get('CANCEL_WAIT')).toBe(1)
      expect(cancelled.runOutcome).toBe('aborted')
      expect(cancelled.blocks).toEqual([])

      const steer = async (ready: () => boolean) => {
        await expect.poll(ready, { timeout: 10_000 }).toBe(true)
        const { inputId, submissionId } = await submit('steer', 'CORRECTION')
        await expect
          .poll(
            async () =>
              (await readHistory(client, ref)).some(
                (event) =>
                  event.type === 'input' &&
                  event.name === 'applied' &&
                  event.data.input_id === inputId
              ),
            { timeout: 10_000 }
          )
          .toBe(true)
        return submissionId
      }

      const resumed = send('WITHDRAW_THINK')
      const submissionId = await steer(() => thinking)
      expect(
        await client.call('session.deepchat_inputs.cancel_submission', {
          ...ref,
          submissionId
        })
      ).toMatchObject({ cancelled: true })
      steeringStream!.end()
      expect((await resumed).blocks).toEqual([
        expect.objectContaining({ type: 'content', content: 'resumed' })
      ])
      expect(attempts.get('WITHDRAW_THINK')).toBe(2)

      // The correction needs its own turn. A second step in this turn would exceed its limit.
      thinking = false
      const steered = send('STEER_THINK', 2, 1)
      await steer(() => thinking)
      steeringStream!.end()
      const corrected = await steered
      expect(attempts.get('STEER_THINK')).toBe(1)
      expect(attempts.get('CORRECTION')).toBe(1)
      expect(toolExecutions).toEqual(['call-retry'])
      expect(corrected.runOutcome).toBe('completed')
      expect(corrected.blocks).toEqual([
        expect.objectContaining({ type: 'content', content: 'corrected' })
      ])

      // The retry is already in flight. Receiving a steer must cancel it even if
      // the server sends no body, without spending the correction in the old turn.
      const connecting = send('STEER_RETRY', 2, 1)
      await steer(() => !!retryHeaders)
      expect((await connecting).runOutcome).toBe('completed')
      expect(attempts.get('STEER_RETRY')).toBe(2)
      expect(attempts.get('CORRECTION')).toBe(2)
      const ends = (await readHistory(client, ref)).filter(
        (event) => event.type === 'turn' && event.name === 'end'
      )
      expect(ends.slice(-2).map((event) => event.data.status)).toEqual(['failed', 'completed'])

      // A 503 before the retry's first chunk can request a longer wait than the
      // desktop idle deadline. The correction must wake that wait itself.
      const backingOff = send('STEER_BACKOFF', 2, 1)
      await steer(() => (waiting?.retry as Json | undefined)?.attempt === 3)
      expect((await backingOff).runOutcome).toBe('completed')
      expect(attempts.get('STEER_BACKOFF')).toBe(2)
      expect(attempts.get('CORRECTION')).toBe(3)

      // HTTP errors can make the very first cut wait 24–30 seconds.
      const mixed = send('STEER_MIXED', 2, 1)
      await steer(() => (waiting?.retry as Json | undefined)?.attempt === 7)
      const retryAt = Number((waiting?.retry as Json).retryAtMs)
      expect((await mixed).runOutcome).toBe('completed')
      expect(Date.now()).toBeLessThan(retryAt)
      expect(attempts.get('STEER_MIXED')).toBe(6)
      expect(attempts.get('CORRECTION')).toBe(4)

      // A retry showing only a thought must not commit stale output over a steer.
      const second = send('STEER_SECOND', 2, 1)
      await steer(() => !!retryTurn)
      steeringStream!.end(chunk({ content: 'stale' }, 'stop') + 'data: [DONE]\n\n')
      expect((await second).runOutcome).toBe('completed')
      expect(attempts.get('STEER_SECOND')).toBe(2)
      expect(attempts.get('CORRECTION')).toBe(5)

      // Stop immediately after the receipt, without waiting for input/applied.
      retryTurn = undefined
      const stopping = send('STOP_SECOND', 1, 1)
      const getRetryTurn = () => retryTurn
      await expect.poll(getRetryTurn, { timeout: 10_000 }).toBeDefined()
      await submit('steer', 'CORRECTION')
      const turnId = getRetryTurn()
      if (turnId === undefined) throw new Error('Missing retry turn ID')
      expect(
        await client.call('session.deepchat_inputs.stop_turn', { ...ref, turnId })
      ).toMatchObject({ stopped: true })
      steeringStream!.end()
      expect(await stopping).toMatchObject({ runOutcome: 'aborted', blocks: [] })
      expect(attempts.get('STOP_SECOND')).toBe(2)
      expect(attempts.get('CORRECTION')).toBe(5)
      observer.close()
    } finally {
      retryHeaders?.end()
      steeringStream?.end()
      await host.stop().catch(() => {})
      await gateway.stop().catch(() => {})
      server.close()
      await rm(profile, { recursive: true, force: true })
    }
  },
  180_000
)
