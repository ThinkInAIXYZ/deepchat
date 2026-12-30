import { createServer } from 'node:http'
import { randomUUID } from 'node:crypto'
import { mkdtemp, rm } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { expect, it, vi } from 'vitest'
import { DimRuntimeSupervisor } from '@/agent/dim/runtimeSupervisor'
import type { DimPluginClient } from '@/agent/dim/pluginClient'
import type { DimSessionRef } from '@/agent/dim/sessionConnection'
import { DimModelBridge } from '@/agent/dim/modelBridge'
import { DimSessionControls } from '@/agent/dim/sessionControls'
import { DimProductGateway } from '@/agent/dim/productGateway'
import { DimProductContext } from '@/agent/dim/productContext'
import { DimContent } from '@/agent/dim/content'
import { DimScopes } from '@/agent/dim/scopes'
import { dimDatabase } from './fixtures/database'

vi.unmock('fs')
vi.unmock('node:fs')

type Json = Record<string, unknown>
type ProviderMessage = { role?: string; content?: string | Json[] }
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

async function readEvents(
  client: Pick<DimPluginClient, 'call'>,
  ref: DimSessionRef
): Promise<HistoryEvent[]> {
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

function expectCompactions(events: HistoryEvent[], expected: boolean) {
  const budgetByRequest = new Map(
    events
      .filter((event) => event.type === 'context' && event.name === 'budget')
      .map((event) => [event.data?.request_id, event.data?.estimatedInputTokens])
  )
  const starts = events.filter(
    (event) => event.type === 'context' && event.name === 'compaction-start'
  )
  if (expected) expect(starts.length).toBeGreaterThan(0)
  else expect(starts).toHaveLength(0)
  for (const start of starts) {
    expect(start.data?.request_id).toBeTruthy()
    expect(start.data?.trigger).toBe('threshold')
    expect(
      events.find(
        (event) =>
          event.type === 'context' &&
          event.name === 'compaction' &&
          event.data?.request_id === start.data?.request_id
      )?.data?.status
    ).toBe('completed')
    const estimate = budgetByRequest.get(start.data?.request_id)
    expect(estimate).toBeGreaterThan(33_000)
    expect(estimate).toBeLessThan(52_800)
  }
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

const png =
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII='
const screenshot =
  'iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAIAAAD91JpzAAAAEElEQVR42mP4zwAE/xkgFAAb8gP9PpddpAAAAABJRU5ErkJggg=='

function imageBlock(data: string) {
  return { type: 'image', source: { type: 'base64', mediaType: 'image/png', data } }
}

// HTTP 200 delivers the rejection in an SSE frame before any output.
const rejections: Record<
  string,
  [status: number, error: Json, action: 'compact' | 'retry' | 'fail']
> = {
  zhipu: [400, { code: 1261, type: 'invalid_request_error' }, 'compact'],
  'zhipu-stream': [200, { code: '1261' }, 'compact'],
  openrouter: [400, { code: 400, metadata: { error_type: 'context_length_exceeded' } }, 'compact'],
  'openrouter-stream': [
    200,
    { code: 400, metadata: { error_type: 'context_length_exceeded' } },
    'compact'
  ],
  llama: [400, { code: 400, type: 'exceed_context_size_error' }, 'compact'],
  'llama-stream': [200, { code: 400, type: 'exceed_context_size_error' }, 'compact'],
  'summary-rate-limit': [400, { code: 'context_length_exceeded' }, 'compact'],
  'rate-limit': [429, { code: 'context_length_exceeded', type: 'invalid_request_error' }, 'retry'],
  'mixed-rate-limit': [
    200,
    { code: 1261, type: 'rate_limit_error', metadata: { error_type: 'overloaded_error' } },
    'retry'
  ],
  'output-limit': [400, { code: 'context_length_exceeded', type: 'max_tokens_exceeded' }, 'fail'],
  'image-limit': [400, { code: 1261, type: 'too_many_images' }, 'fail'],
  quota: [200, { code: 'insufficient_quota', type: 'exceed_context_size_error' }, 'fail'],
  auth: [401, { code: '1261' }, 'fail'],
  'content-filter': [400, { code: 'context_too_long', type: 'safety_block' }, 'fail'],
  'generic-error': [400, { code: 400, type: 'invalid_request_error' }, 'fail']
}

const cases = [
  ...Object.keys(rejections).map((name) => [name, 80] as const),
  ['recording', 80],
  ['appended', 80],
  ['text', 50],
  ['text', 80],
  ['vision', 50],
  ['vision', 80],
  ['screenshot', 50],
  ['restored', 50],
  ['split', 50],
  ['skipped', 50],
  ['short', 50],
  ['short', 80],
  ['boundary', 50],
  ['budget', 80],
  ['calibrated', 80]
] as const

it.runIf(process.env.DEEPCHAT_DIM_SMOKE === '1').each(cases)(
  'applies the %s compaction trigger and respects the next setting of %i',
  async (mode, nextPercent) => {
    const rejection = rejections[mode]
    const appended = mode === 'appended'
    const recording = mode === 'recording'
    const vision = mode !== 'text' && !appended && !recording
    let roots: string[] = []
    const restoredInput = mode === 'restored' || mode === 'split'
    const returnsImage = mode === 'screenshot' || mode === 'short' || restoredInput
    const recoveryPieces: string[] = []
    const toolBudget = mode === 'budget' || mode === 'calibrated'
    const toolLimit = returnsImage ? 1 : toolBudget ? 3 : 0
    const executed: unknown[] = []
    let issued = 0
    const mainBodies: ProviderMessage[][] = []
    const requests: Array<{ kind: string; status: number; usage: number; max: number }> = []
    const server = createServer(async (request, response) => {
      const chunks: Buffer[] = []
      for await (const chunk of request) chunks.push(Buffer.from(chunk))
      const raw = Buffer.concat(chunks).toString('utf8')
      const body = JSON.parse(raw) as {
        messages?: ProviderMessage[]
        max_tokens?: number
        max_completion_tokens?: number
      }
      const text = JSON.stringify(body.messages ?? [])
      const summary = summarises(text)
      const title = titleRequest(text)
      const main = !summary && !title
      if (vision && main) mainBodies.push(body.messages ?? [])
      const max = body.max_tokens ?? body.max_completion_tokens ?? 0
      const bytes = Buffer.byteLength(raw, 'utf8')
      const usage = (appended || recording) && main ? 49_000 : Math.max(1, Math.ceil(bytes / 4))
      requests.push({ kind: summary ? 'summary' : title ? 'title' : 'main', status: 0, usage, max })
      if (mode === 'summary-rate-limit' && summary) recoveryPieces.push(text)
      const limitSummary = summary && recoveryPieces.length === 1 && mode === 'summary-rate-limit'
      if (rejection && ((main && mainBodies.length === 2) || limitSummary)) {
        const [status, error] = limitSummary ? rejections['rate-limit'] : rejection
        const payload = JSON.stringify({ error: { message: 'rejected', ...error } })
        requests.at(-1)!.status = status
        response.writeHead(status, {
          'Content-Type': status === 200 ? 'text/event-stream' : 'application/json',
          ...(status === 429 && { 'Retry-After': '0' })
        })
        response.end(status === 200 ? `data: ${payload}\n\ndata: [DONE]\n\n` : payload)
        return
      }
      const tooManyImages =
        returnsImage &&
        main &&
        (body.messages ?? [])
          .flatMap(({ content }) => (Array.isArray(content) ? content : []))
          .filter((part) => part.type === 'image_url').length > 1
      const rejectRestored =
        main &&
        ((restoredInput && mainBodies.length === 4) ||
          (mode === 'skipped' && mainBodies.length === 2))
      const split = mode === 'split' && summary && issued > 0
      if (split) {
        const content = body.messages?.at(-1)?.content
        const transcript = Array.isArray(content) ? content[0]?.text : content
        recoveryPieces.push(
          String(transcript).split('<transcript>\n')[1]?.split('\n</transcript>')[0] ?? ''
        )
      }
      if (
        tooManyImages ||
        rejectRestored ||
        (split && recoveryPieces.length === 1) ||
        usage + max > 70_000
      ) {
        requests.at(-1)!.status = 400
        response.writeHead(400, { 'Content-Type': 'application/json' })
        response.end(
          JSON.stringify({
            error: {
              type: 'invalid_request_error',
              ...(tooManyImages
                ? { message: 'At most 1 image(s) may be provided in one prompt.' }
                : {
                    code: split ? '1261' : 'context_length_exceeded',
                    message: `over ${usage}+${max}`
                  })
            }
          })
        )
        return
      }
      // Keep the physical limit and the earlier calibrated trigger independent of skill catalog size.
      const reported = mode === 'calibrated' && main && issued > 0 ? 49_000 : usage
      const callTool = main && mainBodies.length > 1 && issued < toolLimit
      if (callTool) issued++
      const summaryText =
        mode === 'restored' && issued
          ? 'Earlier screenshot. '.repeat(30)
          : split
            ? 'Short.'
            : 'summary'
      const delta = callTool
        ? {
            role: 'assistant',
            tool_calls: [
              {
                index: 0,
                id: 'call-' + issued,
                type: 'function',
                function: { name: 'probe_echo', arguments: JSON.stringify({ step: issued }) }
              }
            ]
          }
        : { role: 'assistant', content: summary ? summaryText : title ? 'title' : 'ok' }
      requests.at(-1)!.status = 200
      response.writeHead(200, { 'Content-Type': 'text/event-stream' })
      response.end(
        `data: ${JSON.stringify({
          id: 'compaction',
          object: 'chat.completion.chunk',
          model: 'compaction',
          choices: [
            {
              index: 0,
              delta,
              finish_reason: callTool ? 'tool_calls' : 'stop'
            }
          ],
          usage:
            mode === 'budget' && main
              ? undefined
              : {
                  prompt_tokens: reported,
                  completion_tokens: 1,
                  total_tokens: reported + 1
                }
        })}\n\ndata: [DONE]\n\n`
      )
    })
    await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve))
    const profile = await mkdtemp(path.join(os.tmpdir(), 'dc-compaction-'))
    let supervisor!: DimRuntimeSupervisor
    let percent = 80
    let enabled = true
    const authorize = () => {
      if (!enabled) throw new Error('Desktop agent is unavailable')
      return { autoCompactionTriggerPercent: percent }
    }
    const database = dimDatabase()
    const scopes = new DimScopes({
      database: database.data,
      host: { start: () => supervisor.start() }
    })
    const product = new DimProductContext({
      database: database.data,
      content: { latest: (...args) => new DimContent(supervisor).latest(...args) },
      resolve: scopes.context,
      authorize,
      ...(appended && { ownedPaths: async () => roots }),
      prepare: async (_binding, request) => ({
        messages: [],
        ...(roots.length && {
          receipts: [{ source: 'fixture', invocationId: request.requestId }]
        })
      })
    })
    const readTrigger = vi.fn((id: string, signal: AbortSignal) =>
      scopes.bound(id, signal) ? authorize().autoCompactionTriggerPercent : null
    )
    const gateway = new DimProductGateway({
      resolve: async () => ({
        version: 'fixture',
        tools: toolLimit
          ? [
              {
                name: 'probe_echo',
                description: 'Return a fixture.',
                inputSchema: {
                  type: 'object',
                  properties: { step: { type: 'integer' } },
                  required: ['step']
                },
                source: 'extension',
                risk: 'session'
              }
            ]
          : [],
        execute: async (call) => {
          executed.push(call.arguments.step)
          if (restoredInput) {
            return { content: [{ type: 'text', text: 'screen' }, imageBlock(screenshot)] }
          }
          const result =
            'result' + call.arguments.step + 'R'.repeat(mode === 'short' ? 52_000 : 28_000)
          if (mode === 'short') {
            // The input fits the native pin intact. Only the tool reply crosses 50%.
            return { content: [{ type: 'text', text: result }, imageBlock(screenshot)] }
          }
          return { content: returnsImage ? [imageBlock(screenshot)] : result }
        }
      }),
      context: product.prepare,
      compaction: readTrigger
    })
    try {
      supervisor = new DimRuntimeSupervisor({
        runtimeRoot: process.env.DEEPCHAT_DIM_TEST_RUNTIME_ROOT ?? path.resolve('runtime/dim'),
        profileRoot: profile,
        nodeExecutable: path.resolve(
          'runtime/node',
          ...(process.platform === 'win32' ? ['node.exe'] : ['bin', 'node'])
        ),
        nativePlugins: true,
        contextBridge: !recording,
        gateway
      })
      let client = await supervisor.start()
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
            modalities: vision ? ['text', 'image'] : ['text'],
            toolCalling: toolLimit > 0,
            streaming: true,
            structuredOutput: false,
            vision,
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
        ...(toolLimit ? {} : { tools: [] })
      })
      const ref = { sessionId: launched.sessionId, branchId: 'main' }
      database.data.newSessionsTable.create('desktop', 'agent', 'Compaction', profile)
      database.data.dimSessionBindingsTable.bind('desktop', ref.sessionId)
      const controls = new DimSessionControls(supervisor)
      const configure = async (contextWindow = 70_000) => {
        await controls.call('native_configure', ref, {
          config: { maxTokens: 4_000, temperature: 0 },
          replace: true,
          limits: { contextWindow, maxOutputTokens: 4_000 },
          productPermissionMode: 'default',
          toolMode: 'agent'
        })
      }
      const context = () => controls.call<ContextReply>('context', ref)
      const send = async (text: string, image?: string) => {
        await client.call('deepchat.host.input', {
          ...ref,
          mode: 'queue',
          submissionId: randomUUID(),
          rawBlocks: [],
          content: [{ type: 'text', text }, ...(image ? [imageBlock(image)] : [])]
        })
        await client.call('deepchat.host.idle', ref)
      }

      // 80 leaves the native 70k/4k threshold untouched.
      await configure()
      if (recording) {
        // Only requestId changes during preparation. Do not prime usage with a context read.
        await send('first')
        await send('second')
        const events = await readEvents(client, ref)
        const budgets = events.filter((event) => event.name === 'budget').map((event) => event.data)
        expect(budgets).toMatchObject([
          { baselineSource: 'full_estimate' },
          { baselineSource: 'provider_baseline', baselinePromptTokens: 49_000 }
        ])
        expect(budgets[1]?.request_id).not.toBe(budgets[0]?.request_id)
        expect(requests.filter((request) => request.kind === 'main')).toHaveLength(2)
        return
      }
      expect(await context()).toMatchObject({
        contextWindow: 70_000,
        outputTokens: 4_000,
        thresholdTokens: 52_800
      })

      if (appended) {
        // Ordinary calibration is branch-scoped. Appends start their own
        // sample even when every desktop receipt has a new invocation ID.
        await send('first')
        await send('second')
        roots = [path.join(profile, 'dimcode.sqlite.session-files', randomUUID())]
        await send('a'.repeat(100_000))
        await send('b'.repeat(44_000))
        await send('after compaction')
        const events = await readEvents(client, ref)
        const budgets = events.filter((event) => event.name === 'budget').map((event) => event.data)
        expect(budgets.map((budget) => budget?.baselineSource)).toEqual([
          'full_estimate',
          'provider_baseline',
          'full_estimate',
          'provider_baseline',
          'full_estimate'
        ])
        expect(budgets[1]?.baselinePromptTokens).toBe(49_000)
        expect(budgets[3]?.baselinePromptTokens).toBe(49_000)
        const growth = Number(budgets[3]?.deltaTokens)
        expect(Number(budgets[2]?.estimatedInputTokens) + growth).toBeLessThan(52_800)
        expect(budgets[3]?.estimatedInputTokens).toBe(49_000 + growth)
        expect(budgets[3]?.estimatedInputTokens).toBeGreaterThan(52_800)
        expect(
          events.filter((event) => event.name === 'compaction-start').map((event) => event.data)
        ).toMatchObject([{ request_id: budgets[3]?.request_id, trigger: 'threshold' }])
        expect(events.find((event) => event.name === 'compaction')?.data?.status).toBe('completed')
        expect(requests.filter((request) => request.kind === 'main')).toHaveLength(5)
        return
      }

      if (vision) {
        if (toolLimit) await client.call('session.deepchat_tools.refresh', ref)
        percent = nextPercent
        const lastTurn = (events: HistoryEvent[]) =>
          events.filter((event) => event.type === 'turn' && event.name === 'end').at(-1)?.data
        if (rejection) {
          const action = rejection[2]
          let retry: unknown
          if (mode === 'mixed-rate-limit') {
            const observer = await supervisor.openConnection()
            await observer.call('session.attach', { sessionId: ref.sessionId })
            observer.on('notification', ({ method, params }) => {
              if (method === 'session.model.progress' && params.retry) retry = params.retry
            })
          }
          await send('x'.repeat(30_000))
          await send('y'.repeat(3_000))
          if (mode === 'mixed-rate-limit')
            expect(retry).toMatchObject({ attempt: 2, kind: 'rate_limited' })
          const flow = requests.filter(({ kind }) => kind !== 'title').map(({ kind }) => kind)
          expect(flow).toEqual([
            'main',
            'main',
            ...(action === 'compact' ? ['summary'] : []),
            ...(mode === 'summary-rate-limit' ? ['summary'] : []),
            ...(action === 'fail' ? [] : ['main'])
          ])
          if (mode === 'summary-rate-limit') expect(recoveryPieces[1]).toBe(recoveryPieces[0])
          expect(lastTurn(await readEvents(client, ref))?.status).toBe(
            action === 'fail' ? 'failed' : 'completed'
          )
          return
        }
        if (restoredInput || mode === 'skipped') {
          // Automatic compaction stores an excerpt. Recovery must measure the
          // original user message restored at dispatch, even after pruning a screenshot.
          if (!restoredInput) await configure(28_000)
          await send('x'.repeat(restoredInput ? 60_000 : 20_000), screenshot)
          const text = 'y'.repeat(restoredInput ? 70_000 : 26_000)
          await send(text, png)
          const events = await readEvents(client, ref)
          expect(events.filter((e) => e.name === 'compaction').map((e) => e.data?.status)).toEqual([
            'completed',
            mode === 'split' ? 'completed' : restoredInput ? 'failed' : 'skipped'
          ])
          expect(executed).toEqual(restoredInput ? [1] : [])
          expect(mainBodies).toHaveLength(mode === 'split' ? 5 : restoredInput ? 4 : 2)
          for (const body of mainBodies.slice(restoredInput ? 3 : 1)) {
            const sent = JSON.stringify(body)
            expect(sent).toContain(text)
            expect(sent).toContain(png)
            expect(sent).not.toContain(screenshot)
          }
          const end = lastTurn(events)
          if (mode === 'split') {
            const [rejected, ...accepted] = recoveryPieces
            expect(accepted.length).toBeGreaterThan(1)
            expect(rejected).toContain('screen')
            expect(accepted.join('')).toBe(rejected)
            const retry = JSON.stringify(mainBodies[4])
            expect(retry).toContain('Short.')
            expect(retry.length).toBeLessThan(JSON.stringify(mainBodies[3]).length)
            expect(end?.status).toBe('completed')
            return
          }
          expect(end?.status).toBe('failed')
          const error = String(end?.error)
          expect(error).toContain(restoredInput ? 'does not reduce input' : 'nothing_to_compact')
          const messages = /messages (\d+) tokens/.exec(error)
          expect(Number(messages?.[1])).toBeGreaterThanOrEqual(text.length / 4 + 1600)
          return
        }
        if (mode === 'boundary') {
          // The input fits on its own, but the compacted prefix leaves no room
          // and there is no retained history to summarize a second time.
          await send('x'.repeat(5_000))
          await send('y'.repeat(246_500), png)
          const events = await readEvents(client, ref)
          expect(
            events.filter((event) => event.name === 'compaction').map((event) => event.data?.status)
          ).toEqual(['completed'])
          expect(lastTurn(events)).toMatchObject({
            status: 'failed',
            error: expect.stringMatching(/input budget.*Shorten/i)
          })
          expect(mainBodies).toHaveLength(1)
          return
        }
        await send('x'.repeat(60_000))
        const text = 'y'.repeat(mode === 'short' ? 2_500 : toolBudget ? 138_000 : 70_000)
        await send(text, png)
        const turns = await readEvents(client, ref)
        expect(lastTurn(turns)?.status).toBe('completed')
        if (toolBudget) {
          expect(
            turns
              .filter((event) => event.name === 'compaction-start')
              .map((event) => event.data?.trigger)
          ).toEqual([
            'threshold',
            mode === 'budget' ? 'provider_output_budget_exhausted' : 'threshold'
          ])
          if (mode === 'calibrated') {
            const last = turns.filter((event) => event.name === 'budget').at(-1)?.data
            expect(last).toMatchObject({
              baselineSource: 'provider_baseline',
              baselinePromptTokens: 49_000
            })
            expect(last?.estimatedInputTokens).toBeGreaterThan(52_800)
            expect(last?.estimatedInputTokens).toBeLessThan(66_000)
          }
          expect(executed).toEqual([1, 2, 3])
          expect(JSON.stringify(mainBodies.at(-1)).match(/result[1-3]/g)).toEqual([
            'result2',
            'result3'
          ])
        } else {
          expectCompactions(turns, percent === 50)
        }
        if (returnsImage) {
          expect(executed).toEqual([1])
          const rejected = JSON.stringify(mainBodies[2])
          expect(rejected.includes(png) && rejected.includes(screenshot)).toBe(true)
        }
        expect(
          requests.filter((request) => request.kind === 'main').map((request) => request.status)
        ).toEqual(returnsImage ? [200, 200, 400, 200] : Array(2 + toolLimit).fill(200))
        const imageMessages = mainBodies
          .at(-1)!
          .filter(
            ({ content }) =>
              Array.isArray(content) && content.some((part) => part.type === 'image_url')
          )
        expect(imageMessages).toMatchObject([
          {
            role: 'user',
            content: [
              { type: 'text', text },
              { type: 'image_url', image_url: { url: 'data:image/png;base64,' + png } }
            ]
          }
        ])

        if (toolLimit) return

        // The current input alone exceeds the 66k budget. Never send an excerpt.
        await send('z'.repeat(280_000), png)
        expect(lastTurn(await readEvents(client, ref))).toMatchObject({
          status: 'failed',
          error: expect.stringContaining('input budget')
        })
        expect(mainBodies).toHaveLength(2)
        return
      }

      // 50% of the 66k effective input budget makes plain text compact earlier.
      percent = 50
      expect((await context()).thresholdTokens).toBe(33_000)
      readTrigger.mockClear()
      for (let turn = 1; turn <= 6; turn += 1) {
        await send(`TURN_${turn} ${'x'.repeat(25_000)}`)
      }
      // Live steps already carry authorized settings in their product context reply.
      expect(readTrigger).not.toHaveBeenCalled()
      const events = await readEvents(client, ref)
      expect(
        events.filter((event) => event.type === 'turn' && event.name === 'end').at(-1)?.data?.status
      ).toBe('completed')

      const mainRequests = requests.filter((request) => request.kind === 'main')
      expect(mainRequests.length).toBeGreaterThan(0)
      expect(mainRequests.every((request) => request.status === 200)).toBe(true)
      expectCompactions(events, true)

      percent = nextPercent
      const threshold = percent === 50 ? 33_000 : 52_800
      expect((await context()).thresholdTokens).toBe(threshold)
      // Identical post-cut growth exceeds 25% of the 66k budget even with a minimal HOME.
      await send(`RESET ${'y'.repeat(72_000)}`)
      const next = (await readEvents(client, ref)).slice(events.length)
      expect(
        next.find((event) => event.type === 'turn' && event.name === 'end')?.data?.status
      ).toBe('completed')
      const budget = next.find((event) => event.type === 'context' && event.name === 'budget')
      expect(budget?.data?.estimatedInputTokens).toBeGreaterThan(33_000)
      expect(budget?.data?.estimatedInputTokens).toBeLessThan(52_800)
      expectCompactions(next, percent === 50)
      expect((await context()).thresholdTokens).toBe(threshold)
      expect(requests.every((request) => request.status === 200)).toBe(true)
      if (percent === 50) return

      // A transient denial while the persistent counter is restored must not poison it.
      await supervisor.stop()
      enabled = false
      await expect(context()).rejects.toMatchObject({ data: { appError: 'context_model_failed' } })
      client = await supervisor.start()
      enabled = true
      const restored = await context()
      expect(restored.thresholdTokens).toBe(threshold)
      expect(restored.estimatedInputTokens).toBeGreaterThan(0)
      await send('continue after access is restored')
      expect((await context()).estimatedInputTokens).toBeGreaterThan(restored.estimatedInputTokens)
      const resumed = await readEvents(client, ref)
      expect(
        resumed.filter((event) => event.type === 'turn' && event.name === 'end').at(-1)?.data
          ?.status
      ).toBe('completed')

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
      percent = 50
      await client.call('session.model.update', {
        sessionId: launched.sessionId,
        branchId: 'main',
        providerId: large.providerId,
        modelId: large.modelId
      })
      await configure(500_000)
      await send(`LARGE50 ${'z'.repeat(1_000)}`)
      expect((await context()).thresholdTokens).toBe(248_000)
      percent = 80
      await send(`LARGERESET ${'z'.repeat(1_000)}`)
      expect((await context()).thresholdTokens).toBe(446_400)
    } finally {
      await supervisor?.stop().catch(() => {})
      await gateway.stop()
      database.sqlite.close()
      server.closeAllConnections?.()
      server.close()
      await rm(profile, { recursive: true, force: true })
    }
  },
  180_000
)
