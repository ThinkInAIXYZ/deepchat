import { spawn, type ChildProcess } from 'node:child_process'
import { randomBytes } from 'node:crypto'
import * as fs from 'node:fs'
import * as net from 'node:net'
import * as os from 'node:os'
import * as path from 'node:path'
import { afterEach, describe, expect, it, vi } from 'vitest'
import {
  encodeFrame,
  HEADLESS_PROTOCOL_VERSION,
  HeadlessFrameDecoder,
  verifyAuthToken,
  type HeadlessEventFrame,
  type HeadlessFrame,
  type HeadlessHelloAckFrame,
  type HeadlessRpcResponseFrame
} from '@/headless/protocol'
import { createAesGcmSecretCrypto } from '@/headless/secretCrypto'

vi.unmock('fs')
vi.unmock('node:fs')
vi.unmock('path')
vi.unmock('node:path')

const HEADLESS_ENTRY = path.resolve(process.cwd(), 'out', 'headless', 'index.js')
const tempDirs: string[] = []
const spawnedChildren: ChildProcess[] = []

function makeTempDir(prefix: string): string {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), prefix))
  tempDirs.push(dir)
  return dir
}

afterEach(async () => {
  while (spawnedChildren.length > 0) {
    const child = spawnedChildren.pop()!
    if (child.exitCode === null && !child.killed) {
      child.kill('SIGKILL')
    }
  }
  while (tempDirs.length > 0) {
    const dir = tempDirs.pop()!
    fs.rmSync(dir, { recursive: true, force: true })
  }
})

class TestHeadlessClient {
  private readonly pending = new Map<
    string,
    { resolve: (frame: HeadlessRpcResponseFrame) => void; reject: (error: Error) => void }
  >()
  readonly events: HeadlessEventFrame[] = []
  private helloResolve: ((ack: HeadlessHelloAckFrame) => void) | null = null
  private helloReject: ((error: Error) => void) | null = null
  private shutdownResolve: (() => void) | null = null
  private readonly socket: net.Socket
  private seqCounter = 0

  constructor(socketPath: string) {
    this.socket = net.createConnection(socketPath)
    const decoder = new HeadlessFrameDecoder(
      (raw) => this.handleFrame(raw as HeadlessFrame),
      (error) => this.socket.destroy(error)
    )
    this.socket.on('data', (chunk) => decoder.push(chunk))
    this.socket.on('close', () => {
      const err = new Error('Socket closed')
      this.helloReject?.(err)
      this.helloReject = null
      this.helloResolve = null
      for (const entry of this.pending.values()) {
        entry.reject(err)
      }
      this.pending.clear()
    })
  }

  private handleFrame(frame: HeadlessFrame): void {
    if (frame.type === 'hello_ack') {
      this.helloResolve?.(frame)
      this.helloResolve = null
      this.helloReject = null
      return
    }
    if (frame.type === 'res') {
      const entry = this.pending.get(frame.id)
      if (entry) {
        this.pending.delete(frame.id)
        entry.resolve(frame)
      }
      return
    }
    if (frame.type === 'event') {
      this.events.push(frame)
      return
    }
    if (frame.type === 'ping') {
      this.send({ type: 'pong', ts: frame.ts })
      return
    }
    if (frame.type === 'shutdown_ack') {
      this.shutdownResolve?.()
      this.shutdownResolve = null
    }
  }

  send(frame: HeadlessFrame): void {
    this.socket.write(encodeFrame(frame))
  }

  async hello(token: string, clientId = 'test-client'): Promise<HeadlessHelloAckFrame> {
    return await new Promise((resolve, reject) => {
      this.helloResolve = resolve
      this.helloReject = reject
      this.send({
        type: 'hello',
        token,
        protocolVersion: HEADLESS_PROTOCOL_VERSION,
        clientId,
        windowId: 1,
        windowKind: 'main',
        capabilities: ['host_callbacks']
      })
    })
  }

  async invoke<TOutput = unknown>(route: string, input: unknown = {}): Promise<TOutput> {
    const id = `req-${++this.seqCounter}`
    const response = await new Promise<HeadlessRpcResponseFrame>((resolve, reject) => {
      this.pending.set(id, { resolve, reject })
      this.send({ type: 'req', id, route, input, windowId: 1 })
    })
    if (!response.ok) {
      throw new Error(`${response.error.code}: ${response.error.message}`)
    }
    return response.output as TOutput
  }

  async shutdown(reason = 'test-complete'): Promise<void> {
    await new Promise<void>((resolve) => {
      this.shutdownResolve = resolve
      this.send({ type: 'shutdown', reason })
      setTimeout(resolve, 2_000)
    })
  }

  close(): void {
    this.socket.destroy()
  }
}

async function spawnHeadlessDaemon(options: {
  socketPath: string
  userDataPath: string
  authToken: string
  secretKeyBase64: string
}): Promise<{ child: ChildProcess; ready: Record<string, unknown> }> {
  const child = spawn(
    process.execPath,
    [
      HEADLESS_ENTRY,
      '--socket',
      options.socketPath,
      '--user-data',
      options.userDataPath,
      '--app-path',
      process.cwd(),
      '--watch-stdin'
    ],
    {
      stdio: ['pipe', 'pipe', 'pipe'],
      env: {
        ...process.env,
        DEEPCHAT_CORE_AUTH_TOKEN: options.authToken,
        DEEPCHAT_HOST_SECRET_KEY: options.secretKeyBase64,
        DEEPCHAT_HOST_SECRET_BACKEND: 'keychain'
      }
    }
  )
  spawnedChildren.push(child)

  let stderr = ''
  child.stderr?.on('data', (chunk) => {
    stderr += chunk.toString('utf8')
  })

  const ready = await new Promise<Record<string, unknown>>((resolve, reject) => {
    let stdoutBuf = ''
    const timer = setTimeout(() => {
      reject(new Error(`Timed out waiting for headless daemon ready. stderr:\n${stderr}`))
    }, 25_000)
    const onExit = (code: number | null, signal: NodeJS.Signals | null) => {
      clearTimeout(timer)
      reject(
        new Error(
          `Headless daemon exited before ready (code=${code}, signal=${signal}). stderr:\n${stderr}`
        )
      )
    }
    child.once('exit', onExit)
    child.stdout?.on('data', (chunk) => {
      stdoutBuf += chunk.toString('utf8')
      const lines = stdoutBuf.split('\n')
      stdoutBuf = lines.pop() ?? ''
      for (const line of lines) {
        const trimmed = line.trim()
        if (!trimmed.startsWith('{')) continue
        try {
          const parsed = JSON.parse(trimmed) as Record<string, unknown>
          if (parsed.type === 'ready') {
            clearTimeout(timer)
            child.off('exit', onExit)
            resolve(parsed)
          }
        } catch {
          // ignore non-JSON stdout lines
        }
      }
    })
  })

  return { child, ready }
}

describe('Headless Core protocol and secret envelope', () => {
  it('reassembles fragmented frames and rejects oversized lengths', () => {
    const received: unknown[] = []
    const errors: Error[] = []
    const decoder = new HeadlessFrameDecoder(
      (frame) => received.push(frame),
      (err) => errors.push(err),
      1024
    )

    const encoded = encodeFrame({ type: 'ping', ts: 12345 })
    decoder.push(encoded.subarray(0, 2))
    decoder.push(encoded.subarray(2, 7))
    decoder.push(encoded.subarray(7))
    expect(received).toEqual([{ type: 'ping', ts: 12345 }])
    expect(errors).toHaveLength(0)

    const badHeader = Buffer.alloc(4)
    badHeader.writeUInt32BE(2048, 0)
    decoder.push(badHeader)
    expect(errors).toHaveLength(1)
  })

  it('verifies auth tokens in constant time and round-trips dcn1 AES-256-GCM secrets', () => {
    expect(verifyAuthToken('secret-token-123', 'secret-token-123')).toBe(true)
    expect(verifyAuthToken('secret-token-123', 'secret-token-124')).toBe(false)
    expect(verifyAuthToken('secret-token-123', 'short')).toBe(false)

    const keyBase64 = randomBytes(32).toString('base64')
    const cryptoPort = createAesGcmSecretCrypto(keyBase64, 'keychain')
    expect(cryptoPort.isEncryptionAvailable()).toBe(true)
    expect(cryptoPort.getSelectedStorageBackend()).toBe('keychain')

    const encrypted = cryptoPort.encryptString('sk-live-secret-value')
    expect(encrypted.subarray(0, 4).toString('ascii')).toBe('dcn1')
    expect(cryptoPort.decryptString(encrypted)).toBe('sk-live-secret-value')

    const tampered = Buffer.from(encrypted)
    tampered[tampered.length - 1] ^= 0xff
    expect(() => cryptoPort.decryptString(tampered)).toThrow()
  })
})

describe.skipIf(!fs.existsSync(HEADLESS_ENTRY))('Headless Core standalone daemon', () => {
  it('rejects bad tokens, serves 10+ real routes, pushes events, and shuts down cleanly', async () => {
    const root = makeTempDir('deepchat-headless-e2e-')
    const socketPath =
      process.platform === 'win32'
        ? `\\\\.\\pipe\\deepchat-test-${randomBytes(8).toString('hex')}`
        : path.join(root, 'sock', 'core.sock')
    const userDataPath = path.join(root, 'userdata')
    const authToken = randomBytes(32).toString('hex')
    const secretKeyBase64 = randomBytes(32).toString('base64')

    const { child, ready } = await spawnHeadlessDaemon({
      socketPath,
      userDataPath,
      authToken,
      secretKeyBase64
    })
    expect(ready.type).toBe('ready')

    if (process.platform !== 'win32') {
      const mode = fs.statSync(socketPath).mode & 0o777
      expect(mode).toBe(0o600)
    }

    // 1. Wrong token must be rejected immediately.
    const badClient = new TestHeadlessClient(socketPath)
    await expect(badClient.hello('wrong-token', 'attacker')).rejects.toThrow()
    badClient.close()

    // 2. Valid handshake + 10+ representative routes.
    const client = new TestHeadlessClient(socketPath)
    const ack = await client.hello(authToken, 'nsh-main')
    expect(ack.ok).toBe(true)
    expect(ack.protocolVersion).toBe(HEADLESS_PROTOCOL_VERSION)

    const appVersion = await client.invoke<{ version: string }>('device.getAppVersion')
    expect(typeof appVersion.version).toBe('string')

    const lang = await client.invoke<{ locale: string }>('config.getLanguage')
    expect(typeof lang.locale).toBe('string')

    await client.invoke('config.setLanguage', { language: 'en-US' })
    const theme = await client.invoke<{ theme: string }>('config.getTheme')
    expect(['system', 'light', 'dark']).toContain(theme.theme)

    const floating = await client.invoke<{ enabled: boolean }>('config.getFloatingButton')
    expect(typeof floating.enabled).toBe('boolean')
    await expect(
      client.invoke('config.setFloatingButton', { enabled: true })
    ).resolves.toBeDefined()

    const sessions = await client.invoke<{ items: unknown[] }>('sessions.listLightweight')
    expect(Array.isArray(sessions.items)).toBe(true)

    const providers = await client.invoke<{ providers: unknown[] }>('providers.listSummaries')
    expect(Array.isArray(providers.providers)).toBe(true)

    const mcpEnabled = await client.invoke<{ enabled: boolean }>('mcp.getEnabled')
    expect(typeof mcpEnabled.enabled).toBe('boolean')

    const skills = await client.invoke<{ skills: unknown[] }>('skills.listMetadata', {
      agentId: 'deepchat'
    })
    expect(Array.isArray(skills.skills)).toBe(true)

    const dbSecurity = await client.invoke<{ status: { enabled: boolean } }>(
      'databaseSecurity.getStatus'
    )
    expect(dbSecurity.status.enabled).toBe(false)

    const winState = await client.invoke<{ state: { windowId: number | null } }>(
      'window.getCurrentState'
    )
    expect(winState.state.windowId).toBe(1)

    // Verify at least one real event was pushed with positive seq after mutations.
    await vi.waitFor(() => {
      expect(client.events.length).toBeGreaterThan(0)
    })
    for (let i = 1; i < client.events.length; i += 1) {
      expect(client.events[i].seq).toBeGreaterThan(client.events[i - 1].seq)
    }

    // 3. Clean shutdown and socket cleanup.
    const exitPromise = new Promise<number | null>((resolve) => {
      child.once('exit', (code) => resolve(code))
    })
    await client.shutdown('integration-test-done')
    client.close()
    const exitCode = await exitPromise
    expect(exitCode).toBe(0)
    if (process.platform !== 'win32') {
      expect(fs.existsSync(socketPath)).toBe(false)
    }
  }, 30_000)

  it('exits cleanly when parent stdin closes (orphan protection)', async () => {
    const root = makeTempDir('deepchat-headless-orphan-')
    const socketPath =
      process.platform === 'win32'
        ? `\\\\.\\pipe\\deepchat-orphan-${randomBytes(8).toString('hex')}`
        : path.join(root, 'sock', 'core.sock')
    const userDataPath = path.join(root, 'userdata')
    const authToken = randomBytes(32).toString('hex')
    const secretKeyBase64 = randomBytes(32).toString('base64')

    const { child } = await spawnHeadlessDaemon({
      socketPath,
      userDataPath,
      authToken,
      secretKeyBase64
    })

    const exitPromise = new Promise<number | null>((resolve) => {
      child.once('exit', (code) => resolve(code))
    })

    // Simulate abrupt parent pipe closure.
    child.stdin?.end()

    const exitCode = await exitPromise
    expect(exitCode).toBe(0)
    if (process.platform !== 'win32') {
      expect(fs.existsSync(socketPath)).toBe(false)
    }
  }, 30_000)
})
