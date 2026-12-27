import { createServer } from 'node:http'
import { randomUUID } from 'node:crypto'
import { mkdtemp, rm } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { expect, it, vi } from 'vitest'
import { DimRuntimeSupervisor } from '@/agent/dim/runtimeSupervisor'
import { DimModelBridge } from '@/agent/dim/modelBridge'
import { DimSessionControls } from '@/agent/dim/sessionControls'

vi.unmock('fs')
vi.unmock('node:fs')

type Json = Record<string, unknown>
type DimClient = { call<T>(method: string, params?: Json): Promise<T> }
type ContextReply = {
  contextWindow: number
  outputTokens: number
  thresholdTokens: number
  estimatedInputTokens: number
  through: number
}
type HistoryEvent = {
  type: string
  name: string
  sequence: number | string
  data?: Json
}

async function readEvents(client: DimClient, ref: Json): Promise<HistoryEvent[]> {
  const events: HistoryEvent[] = []
  let after = '0'
  for (let page = 0; page < 50; page += 1) {
    const result = await client.call<{ through: string; events: HistoryEvent[] }>(
      'deepchat.storage.history',
      { ...ref, after, limit: 200 }
    )
    events.push(...result.events)
    const last = result.events.at(-1)
    if (!last || BigInt(String(last.sequence)) >= BigInt(result.through)) break
    after = String(last.sequence)
  }
  return events
}

function summarises(text: string): boolean {
  return text.includes('You summarize a coding session')
}
function titleRequest(text: string): boolean {
  return (
    text.includes("summarize the user's conversation into a title") ||
    text.includes('Write a short title for this conversation')
  )
}

it.runIf(process.env.DEEPCHAT_DIM_SMOKE === '1')(
  'applies a custom auto compaction trigger to plain text and clears it at 80',
  async () => {
    const server = createServer(async (request, response) => {
      const chunks: Buffer[] = []
      for await (const chunk of request) chunks.push(Buffer.from(chunk))
      const raw = Buffer.concat(chunks).toString('utf8')
      const body = JSON.parse(raw) as {
        messages?: Array<{ role?: string; content?: unknown }>
        max_tokens?: number
        max_completion_tokens?: number
      }
      const text = JSON.stringify(body.messages ?? [])
      const summary = summarises(text)
      const title = titleRequest(text)
      const max = body.max_tokens ?? body.max_completion_tokens ?? 0
      const bytes = Buffer.byteLength(raw, 'utf8')
      const usage = Math.max(1, Math.ceil(bytes / 2))
      if (usage + max > 70_000) {
        response.writeHead(400, { 'Content-Type': 'application/json' })
        response.end(
          JSON.stringify({
            error: {
              type: 'invalid_request_error',
              code: 'context_length_exceeded',
              message: `over ${usage}+${max}`
            }
          })
        )
        return
      }
      response.writeHead(200, { 'Content-Type': 'text/event-stream' })
      response.end(
        `data: ${JSON.stringify({
          id: 'compaction',
          object: 'chat.completion.chunk',
          model: 'compaction',
          choices: [
            {
              index: 0,
              delta: { role: 'assistant', content: summary ? 'summary' : title ? 'title' : 'ok' },
              finish_reason: 'stop'
            }
          ],
          usage: { prompt_tokens: usage, completion_tokens: 1, total_tokens: usage + 1 }
        })}\n\ndata: [DONE]\n\n`
      )
    })
    await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve))
    const profile = await mkdtemp(path.join(os.tmpdir(), 'dc-compaction-'))
    let supervisor!: DimRuntimeSupervisor
    try {
      supervisor = new DimRuntimeSupervisor({
        runtimeRoot: process.env.DEEPCHAT_DIM_TEST_RUNTIME_ROOT ?? path.resolve('runtime/dim'),
        profileRoot: profile,
        nodeExecutable: path.resolve(
          'runtime/node',
          ...(process.platform === 'win32' ? ['node.exe'] : ['bin', 'node'])
        ),
        nativePlugins: true
      })
      const client = await supervisor.start()
      const bridge = new DimModelBridge(supervisor)
      const baseUrl = `http://127.0.0.1:${(server.address() as { port: number }).port}/v1`
      const model = await bridge.configure({
        key: 'compaction',
        displayName: 'Compaction',
        connection: { driverKind: 'openai-compatible', auth: { type: 'anonymous' }, baseUrl },
        model: {
          modelId: 'compaction',
          displayName: 'Compaction',
          status: 'active',
          capabilities: {
            modalities: ['text'],
            toolCalling: false,
            streaming: true,
            structuredOutput: false,
            vision: false,
            audio: false,
            reasoning: false,
            contextWindow: 70_000,
            maxOutputTokens: 4_000
          }
        }
      })
      const launched = await client.call<{ sessionId: string }>('deepchat.host.launch', {
        model: { ...model },
        cwd: profile,
        tools: []
      })
      const ref = { sessionId: launched.sessionId, branchId: 'main' }
      const controls = new DimSessionControls(supervisor)
      const configure = async (percent: number, contextWindow = 70_000) => {
        await controls.call('native_configure', ref, {
          config: { maxTokens: 4_000, temperature: 0 },
          replace: true,
          limits: { contextWindow, maxOutputTokens: 4_000 },
          productPermissionMode: 'default',
          toolMode: 'agent',
          autoCompactionTriggerPercent: percent
        })
      }
      const context = () => controls.call<ContextReply>('context', ref)
      const compactions = async () =>
        (await readEvents(client, ref)).filter(
          (event) => event.type === 'context' && event.name === 'compaction-start'
        ).length

      // 80 leaves the native 70k/4k threshold untouched.
      await configure(80)
      expect(await context()).toMatchObject({
        contextWindow: 70_000,
        outputTokens: 4_000,
        thresholdTokens: 52_800
      })

      // 50% of the 66k effective input budget makes plain text compact earlier. The
      // persisted context limits catch up with the next prepared request.
      await configure(50)
      for (let turn = 1; turn <= 6; turn += 1) {
        await client.call('deepchat.host.input', {
          ...ref,
          mode: 'queue',
          submissionId: `compaction-${turn}-${randomUUID()}`,
          rawBlocks: [],
          content: [{ type: 'text', text: `TURN_${turn} ${'x'.repeat(25_000)}` }]
        })
        await client.call('deepchat.host.idle', ref)
        if (turn === 1) {
          expect((await context()).thresholdTokens).toBe(33_000)
        }
      }
      const events = await readEvents(client, ref)
      expect(
        events.filter((event) => event.type === 'context' && event.name === 'compaction-start')
          .length
      ).toBeGreaterThan(0)
      expect(
        events.filter((event) => event.type === 'turn' && event.name === 'end').at(-1)?.data?.status
      ).toBe('completed')

      // Returning to 80 removes the limit on the next prepared request, and that short
      // turn does not compact.
      await configure(80)
      const baseline = await compactions()
      await client.call('deepchat.host.input', {
        ...ref,
        mode: 'queue',
        submissionId: `compaction-reset-${randomUUID()}`,
        rawBlocks: [],
        content: [{ type: 'text', text: `RESET ${'y'.repeat(4_000)}` }]
      })
      await client.call('deepchat.host.idle', ref)
      expect((await context()).thresholdTokens).toBe(52_800)
      expect(await compactions()).toBe(baseline)

      // A 500k model recomputes from its own window and output allowance.
      const large = await bridge.configure({
        key: 'compaction',
        displayName: 'Compaction',
        connection: { driverKind: 'openai-compatible', auth: { type: 'anonymous' }, baseUrl },
        model: {
          modelId: 'compaction-large',
          displayName: 'Compaction Large',
          status: 'active',
          capabilities: {
            modalities: ['text'],
            toolCalling: false,
            streaming: true,
            structuredOutput: false,
            vision: false,
            audio: false,
            reasoning: false,
            contextWindow: 500_000,
            maxOutputTokens: 4_000
          }
        }
      })
      await client.call('session.model.update', {
        sessionId: launched.sessionId,
        branchId: 'main',
        providerId: large.providerId,
        modelId: large.modelId
      })
      await configure(80, 500_000)
      await client.call('deepchat.host.input', {
        ...ref,
        mode: 'queue',
        submissionId: `compaction-large-${randomUUID()}`,
        rawBlocks: [],
        content: [{ type: 'text', text: `LARGE ${'z'.repeat(1_000)}` }]
      })
      await client.call('deepchat.host.idle', ref)
      expect(await context()).toMatchObject({
        contextWindow: 500_000,
        outputTokens: 4_000,
        thresholdTokens: 446_400
      })
      await configure(50, 500_000)
      await client.call('deepchat.host.input', {
        ...ref,
        mode: 'queue',
        submissionId: `compaction-large-50-${randomUUID()}`,
        rawBlocks: [],
        content: [{ type: 'text', text: `LARGE50 ${'z'.repeat(1_000)}` }]
      })
      await client.call('deepchat.host.idle', ref)
      expect((await context()).thresholdTokens).toBe(248_000)
      await configure(80, 500_000)
      await client.call('deepchat.host.input', {
        ...ref,
        mode: 'queue',
        submissionId: `compaction-large-reset-${randomUUID()}`,
        rawBlocks: [],
        content: [{ type: 'text', text: `LARGERESET ${'z'.repeat(1_000)}` }]
      })
      await client.call('deepchat.host.idle', ref)
      expect((await context()).thresholdTokens).toBe(446_400)
    } finally {
      await supervisor?.stop().catch(() => {})
      server.closeAllConnections?.()
      server.close()
      await rm(profile, { recursive: true, force: true })
    }
  },
  180_000
)
