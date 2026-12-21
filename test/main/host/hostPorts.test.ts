import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { JsonFileStore } from '@/host/jsonFileStore'
import { createNodeWorkerForkPort } from '@/host/workerProcess'

vi.unmock('fs')
vi.unmock('node:fs')
vi.unmock('path')
vi.unmock('node:path')

const tempDirs: string[] = []

function makeTempDir(prefix: string): string {
  const dir = mkdtempSync(path.join(os.tmpdir(), prefix))
  tempDirs.push(dir)
  return dir
}

afterEach(() => {
  while (tempDirs.length > 0) {
    const dir = tempDirs.pop()!
    rmSync(dir, { recursive: true, force: true })
  }
})

describe('JsonFileStore', () => {
  it('persists atomic JSON compatible with electron-store dot notation and defaults', () => {
    const cwd = makeTempDir('deepchat-json-store-')
    const store = new JsonFileStore<{ count?: number; nested?: { flag?: boolean } }>({
      name: 'app-settings',
      cwd,
      defaults: { count: 1 }
    })

    expect(store.path).toBe(path.join(cwd, 'app-settings.json'))
    expect(store.get('count')).toBe(1)

    store.set('nested.flag', true)
    store.set('count', 42)
    expect(store.has('nested.flag')).toBe(true)
    expect(store.get('nested.flag')).toBe(true)

    const raw = JSON.parse(readFileSync(store.path, 'utf8')) as Record<string, unknown>
    expect(raw).toEqual({ count: 42, nested: { flag: true } })

    const reopened = new JsonFileStore<{ count?: number; nested?: { flag?: boolean } }>({
      name: 'app-settings',
      cwd,
      defaults: { count: 1 }
    })
    expect(reopened.get('count')).toBe(42)
    expect(reopened.get('nested.flag')).toBe(true)

    reopened.delete('nested.flag')
    expect(reopened.has('nested.flag')).toBe(false)
  })

  it('falls back to defaults when the persisted JSON file is corrupted', () => {
    const cwd = makeTempDir('deepchat-json-store-corrupt-')
    writeFileSync(path.join(cwd, 'broken.json'), '{not-valid-json', 'utf8')
    const store = new JsonFileStore<{ ok: boolean }>({
      name: 'broken',
      cwd,
      defaults: { ok: true }
    })
    expect(store.get('ok')).toBe(true)
  })
})

describe('createNodeWorkerForkPort', () => {
  it('forks a pure Node.js worker script with bidirectional IPC and clean termination', async () => {
    const dir = makeTempDir('deepchat-node-worker-')
    const workerScript = path.join(dir, 'echo-worker.cjs')
    writeFileSync(
      workerScript,
      [
        'process.on("message", (msg) => {',
        '  if (msg && msg.type === "ping") {',
        '    process.send({ type: "pong", echo: msg.value, arg: process.argv[2] })',
        '  } else if (msg && msg.type === "shutdown") {',
        '    process.exit(0)',
        '  }',
        '})',
        'process.send({ type: "ready" })'
      ].join('\n'),
      'utf8'
    )

    const forkPort = createNodeWorkerForkPort()
    const worker = forkPort.fork(workerScript, ['--worker-arg'], { stdio: 'ignore' })

    const messages: unknown[] = []
    const pongPromise = new Promise<Record<string, unknown>>((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error('Timed out waiting for worker pong')), 5000)
      worker.on('message', (msg) => {
        messages.push(msg)
        const record = msg as Record<string, unknown>
        if (record.type === 'ready') {
          worker.postMessage({ type: 'ping', value: 'hello-node' })
        } else if (record.type === 'pong') {
          clearTimeout(timer)
          resolve(record)
        }
      })
    })

    const pong = await pongPromise
    expect(pong).toEqual({ type: 'pong', echo: 'hello-node', arg: '--worker-arg' })

    const exitCode = await new Promise<number>((resolve) => {
      worker.once('exit', (code) => resolve(code))
      worker.postMessage({ type: 'shutdown' })
    })
    expect(exitCode).toBe(0)
  })
})
