import { EventEmitter } from 'node:events'
import { mkdtemp, rm } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { Readable } from 'node:stream'
import { afterEach, describe, expect, it, vi } from 'vitest'
import type { DeepchatRouteName } from '@shared/contracts/routes'
import type { JsonValue } from '@shared/contracts/json'
import {
  LocalControlEventEnvelopeSchema,
  LocalControlRpcResponseSchema,
  type LocalControlDescriptor
} from '@shared/contracts/localControl'
import { createCliRoutes } from '@/cli/routes'
import { CliServer } from '@/cli/server'
import type { CliRouteCaller } from '@/routes/routeRegistry'
import { runCli } from '../../../src/cli/run'

const servers: CliServer[] = []
const temporaryDirectories: string[] = []

const testDescriptor: LocalControlDescriptor = {
  protocolVersion: 1,
  surfaceVersion: 2,
  appVersion: '9.8.7',
  endpoint: { kind: 'unix', path: '/tmp/deepchat-test.sock' },
  pid: 1,
  token: 'h'.repeat(43),
  startedAt: 1
}

function captureOutput(): { stream: NodeJS.WriteStream; read(): string } {
  let value = ''
  return {
    stream: {
      write: (chunk: string | Uint8Array) => {
        value += typeof chunk === 'string' ? chunk : Buffer.from(chunk).toString('utf8')
        return true
      }
    } as NodeJS.WriteStream,
    read: () => value
  }
}

async function createClientServer(
  options: {
    hang?: boolean
    hangStream?: boolean
    stream?: Readonly<{ events: readonly JsonValue[]; result: unknown }>
  } = {}
): Promise<{
  userDataPath: string
  server: CliServer
  dispatch: ReturnType<typeof vi.fn>
  dispatchStream: ReturnType<typeof vi.fn>
}> {
  const userDataPath = await mkdtemp(path.join(os.tmpdir(), 'deepchat-cli-client-'))
  temporaryDirectories.push(userDataPath)
  let server: CliServer
  const routes = createCliRoutes({
    appVersion: '9.8.7',
    getStatus: () => server.getStatus(),
    hasTrustedRenderer: () => true
  })
  const dispatch = vi.fn(
    async (method: string, input: unknown, caller: CliRouteCaller): Promise<unknown> => {
      if (options.hang) return await new Promise<never>(() => undefined)
      const route = routes.get(method as DeepchatRouteName)
      if (!route) throw new Error(`Unknown test route: ${method}`)
      return await route(input, { caller })
    }
  )
  const dispatchStream = vi.fn(
    async (
      method: string,
      _input: unknown,
      _caller: CliRouteCaller,
      _requestId: string,
      _signal: AbortSignal,
      emit: (event: string, data: JsonValue) => Promise<void>
    ) => {
      if (options.hangStream) return await new Promise<never>(() => undefined)
      for (const event of options.stream?.events ?? []) await emit(method, event)
      return options.stream?.result
    }
  )
  server = new CliServer({
    userDataPath,
    appVersion: '9.8.7',
    dispatch,
    ...(options.stream || options.hangStream
      ? {
          dispatchStream
        }
      : {}),
    log: { warn: vi.fn(), error: vi.fn() }
  })
  servers.push(server)
  await server.start()
  return { userDataPath, server, dispatch, dispatchStream }
}

function runWithCapturedOutput(
  argv: readonly string[],
  env: NodeJS.ProcessEnv,
  stdin?: NodeJS.ReadableStream
): {
  result: Promise<number>
  stdout: ReturnType<typeof captureOutput>
  stderr: ReturnType<typeof captureOutput>
  signalHost: EventEmitter
} {
  const stdout = captureOutput()
  const stderr = captureOutput()
  const signalHost = new EventEmitter()
  return {
    result: runCli(argv, {
      env,
      stdout: stdout.stream,
      stderr: stderr.stream,
      ...(stdin ? { stdin } : {}),
      signalHost: signalHost as unknown as NodeJS.Process,
      randomId: () => 'request-1',
      forceExit: vi.fn()
    }),
    stdout,
    stderr,
    signalHost
  }
}

afterEach(async () => {
  await Promise.all(servers.splice(0).map((server) => server.stop()))
  await Promise.all(
    temporaryDirectories.splice(0).map((directory) => rm(directory, { recursive: true }))
  )
})

describe('bundled CLI client', () => {
  it('aborts the socket and returns the stable timeout exit code', async () => {
    const { userDataPath } = await createClientServer({ hang: true })
    const invocation = runWithCapturedOutput(['system', 'status', '--json', '--timeout', '10'], {
      DEEPCHAT_E2E_USER_DATA_DIR: userDataPath
    })

    await expect(invocation.result).resolves.toBe(7)
    expect(LocalControlRpcResponseSchema.parse(JSON.parse(invocation.stdout.read()))).toMatchObject(
      {
        ok: false,
        error: { code: 'timeout' }
      }
    )
  })

  it('renders streamed model text once and preserves JSONL event records', async () => {
    const stream = {
      events: [
        { type: 'text_delta', text: 'Hel' },
        { type: 'text_delta', text: 'lo' },
        { type: 'stop', reason: 'complete' }
      ],
      result: {
        providerId: 'provider-1',
        modelId: 'model-1',
        text: 'Hello',
        finishReason: 'complete',
        latency: { queueMs: 0, firstEventMs: 1, firstTextMs: 1, totalMs: 10 }
      }
    } as const
    const { userDataPath } = await createClientServer({ stream })
    const environment = { DEEPCHAT_E2E_USER_DATA_DIR: userDataPath }

    const textInvocation = runWithCapturedOutput(
      ['model', 'invoke', '--provider', 'provider-1', '--model', 'model-1', '--prompt', 'hello'],
      environment
    )
    await expect(textInvocation.result).resolves.toBe(0)
    expect(textInvocation.stdout.read()).toBe('Hello\n')

    const jsonlInvocation = runWithCapturedOutput(
      [
        'model',
        'invoke',
        '--provider',
        'provider-1',
        '--model',
        'model-1',
        '--prompt',
        'hello',
        '--jsonl'
      ],
      environment
    )
    await expect(jsonlInvocation.result).resolves.toBe(0)
    const records = jsonlInvocation.stdout
      .read()
      .trimEnd()
      .split('\n')
      .map((line) => JSON.parse(line) as Record<string, unknown>)
    expect(records).toHaveLength(4)
    expect(records.slice(0, 3).map((record) => record.sequence)).toEqual([0, 1, 2])
    expect(records[3]).toMatchObject({ ok: true, result: { text: 'Hello' } })
  })

  it('neutralizes terminal control characters in human model output', async () => {
    const stdout = captureOutput()
    const invokeStream = vi.fn(async (invocation, onEvent) => {
      await onEvent(
        LocalControlEventEnvelopeSchema.parse({
          protocolVersion: 1,
          surfaceVersion: 2,
          sequence: 0,
          timestamp: 1_000,
          requestId: invocation.id,
          event: 'models.invoke',
          data: { type: 'text_delta', text: '\u001b]52;c;c2VjcmV0\u0007safe\r\u202e' }
        })
      )
      return LocalControlRpcResponseSchema.parse({
        protocolVersion: 1,
        surfaceVersion: 2,
        id: invocation.id,
        ok: true,
        result: {
          providerId: 'provider-1',
          modelId: 'model-1',
          text: 'safe',
          finishReason: 'complete',
          latency: { queueMs: 0, firstEventMs: 1, firstTextMs: 1, totalMs: 10 }
        }
      })
    })

    await expect(
      runCli(
        ['model', 'invoke', '--provider', 'provider-1', '--model', 'model-1', '--prompt', 'hello'],
        {
          env: {},
          stdout: stdout.stream,
          stderr: captureOutput().stream,
          randomId: () => 'request-1',
          loadDescriptor: async () => testDescriptor,
          invokeStream
        }
      )
    ).resolves.toBe(0)

    expect(stdout.read()).toContain('safe')
    expect(
      Array.from(stdout.read()).some((character) => {
        const codePoint = character.codePointAt(0) ?? 0
        return (
          codePoint === 0x0d ||
          (codePoint <= 0x1f && codePoint !== 0x09 && codePoint !== 0x0a) ||
          (codePoint >= 0x7f && codePoint <= 0x9f) ||
          (codePoint >= 0x202a && codePoint <= 0x202e)
        )
      })
    ).toBe(false)
  })

  it('cancels a stream promptly even when its provider ignores the signal', async () => {
    const { userDataPath, server } = await createClientServer({ hangStream: true })
    const invocation = runWithCapturedOutput(
      [
        'model',
        'invoke',
        '--provider',
        'provider-1',
        '--model',
        'model-1',
        '--prompt',
        'hello',
        '--json',
        '--timeout',
        '10'
      ],
      { DEEPCHAT_E2E_USER_DATA_DIR: userDataPath }
    )

    await expect(invocation.result).resolves.toBe(7)
    expect(LocalControlRpcResponseSchema.parse(JSON.parse(invocation.stdout.read()))).toMatchObject(
      {
        ok: false,
        error: { code: 'timeout' }
      }
    )
    await vi.waitFor(() => expect(server.getStatus().pendingRequests).toBe(0))
  })

  it('reads provider credentials from bounded stdin instead of argv', async () => {
    const stdout = captureOutput()
    const stderr = captureOutput()
    const invokeRpc = vi.fn(async (invocation) =>
      LocalControlRpcResponseSchema.parse({
        protocolVersion: 1,
        surfaceVersion: 2,
        id: invocation.id,
        ok: true,
        result: {
          providerId: 'provider-1',
          action: 'set',
          kind: 'api-key',
          storedApiKeyConfigured: true
        }
      })
    )

    await expect(
      runCli(['provider', 'set-credential', '--provider', 'provider-1', '--stdin'], {
        env: {},
        stdin: Readable.from([' super-secret \n']),
        stdout: stdout.stream,
        stderr: stderr.stream,
        randomId: () => 'request-1',
        loadDescriptor: async () => testDescriptor,
        invokeRpc
      })
    ).resolves.toBe(0)

    expect(invokeRpc).toHaveBeenCalledWith(
      expect.objectContaining({
        method: 'providers.setCredential',
        params: {
          providerId: 'provider-1',
          action: 'set',
          kind: 'api-key',
          value: ' super-secret '
        }
      })
    )
    expect(stdout.read()).toBe('Stored api-key credential for provider-1\n')
    expect(stdout.read()).not.toContain('super-secret')
    expect(stderr.read()).toBe('')
  })

  it('injects bounded MCP configuration JSON under the typed route field', async () => {
    const stdout = captureOutput()
    const stderr = captureOutput()
    const config = {
      type: 'stdio',
      command: 'npx',
      args: ['server-package'],
      environment: { SERVER_TOKEN: 'private-value' }
    }
    const invokeRpc = vi.fn(async (invocation) =>
      LocalControlRpcResponseSchema.parse({
        protocolVersion: 1,
        surfaceVersion: 2,
        id: invocation.id,
        ok: true,
        result: {
          server: {
            name: 'local-server',
            type: 'stdio',
            enabled: false,
            running: false,
            managedBy: 'user',
            editable: true,
            removable: true,
            description: '',
            commandName: 'npx',
            endpoint: null,
            argumentCount: 1,
            environmentEntryCount: 1,
            headerEntryCount: 0,
            authorizationMode: null,
            metadataTruncated: false
          }
        }
      })
    )

    await expect(
      runCli(['mcp', 'add', '--name', 'local-server', '--stdin'], {
        env: {},
        stdin: Readable.from([JSON.stringify(config)]),
        stdout: stdout.stream,
        stderr: stderr.stream,
        randomId: () => 'request-1',
        loadDescriptor: async () => testDescriptor,
        invokeRpc
      })
    ).resolves.toBe(0)

    expect(invokeRpc).toHaveBeenCalledWith(
      expect.objectContaining({
        method: 'mcp.addPublic',
        params: {
          serverName: 'local-server',
          config: {
            ...config,
            description: '',
            icon: '',
            inheritEnv: 'minimal'
          }
        }
      })
    )
    expect(stdout.read()).toBe('local-server added; disabled; runtime stopped\n')
    expect(stdout.read()).not.toContain('private-value')
    expect(stderr.read()).toBe('')
  })
})
