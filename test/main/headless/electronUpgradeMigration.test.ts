import { spawn, type ChildProcess } from 'node:child_process'
import { randomBytes } from 'node:crypto'
import * as fs from 'node:fs'
import * as net from 'node:net'
import * as os from 'node:os'
import * as path from 'node:path'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { resolveDefaultUserDataDir } from '@/host/runtime'
import { encodeFrame, HEADLESS_PROTOCOL_VERSION, HeadlessFrameDecoder } from '@/headless/protocol'

vi.unmock('fs')
vi.unmock('node:fs')
vi.unmock('path')
vi.unmock('node:path')

const HEADLESS_ENTRY = path.resolve(process.cwd(), 'out/headless/index.js')

function createTempDir(prefix: string): string {
  return fs.mkdtempSync(path.join(os.tmpdir(), prefix))
}

async function waitForReadyLine(child: ChildProcess): Promise<void> {
  return await new Promise((resolve, reject) => {
    let stdout = ''
    let stderr = ''
    const timer = setTimeout(() => {
      reject(new Error(`Headless Core ready timeout.\nstdout=${stdout}\nstderr=${stderr}`))
    }, 15_000)

    const onOut = (chunk: Buffer | string) => {
      stdout += typeof chunk === 'string' ? chunk : chunk.toString('utf8')
      for (const line of stdout.split('\n')) {
        const trimmed = line.trim()
        if (!trimmed) continue
        try {
          const parsed = JSON.parse(trimmed) as { type?: string }
          if (parsed.type === 'ready') {
            clearTimeout(timer)
            child.stdout?.off('data', onOut)
            child.stderr?.off('data', onErr)
            resolve()
            return
          }
        } catch {
          // ignore non-JSON log lines
        }
      }
    }
    const onErr = (chunk: Buffer | string) => {
      stderr += typeof chunk === 'string' ? chunk : chunk.toString('utf8')
    }
    child.stdout?.on('data', onOut)
    child.stderr?.on('data', onErr)
    child.once('exit', (code) => {
      clearTimeout(timer)
      reject(new Error(`Headless Core exited early (${code ?? -1}): ${stderr}`))
    })
  })
}

async function rpcRequest(
  socket: net.Socket,
  frame: Record<string, unknown>,
  matchId: string
): Promise<Record<string, unknown>> {
  return await new Promise((resolve, reject) => {
    const timer = setTimeout(() => {
      socket.off('data', onData)
      reject(new Error(`Timed out waiting for response ${matchId}`))
    }, 10_000)

    const decoder = new HeadlessFrameDecoder((msg) => {
      if (msg.type === 'hello_ack' && matchId === 'hello') {
        clearTimeout(timer)
        socket.off('data', onData)
        resolve(msg as unknown as Record<string, unknown>)
      } else if (msg.type === 'res' && msg.id === matchId) {
        clearTimeout(timer)
        socket.off('data', onData)
        resolve(msg as unknown as Record<string, unknown>)
      }
    })

    const onData = (chunk: Buffer) => {
      decoder.push(chunk)
    }

    socket.on('data', onData)
    socket.write(encodeFrame(frame as never))
  })
}

describe('Electron 1.2.x -> NSH In-Place Upgrade Compatibility (M10)', () => {
  const children: ChildProcess[] = []
  const tempDirs: string[] = []

  afterEach(async () => {
    while (children.length > 0) {
      const child = children.pop()!
      if (child.exitCode === null) {
        child.kill('SIGTERM')
        await new Promise<void>((resolve) => {
          child.once('exit', () => resolve())
          setTimeout(resolve, 2000)
        })
      }
    }
    while (tempDirs.length > 0) {
      fs.rmSync(tempDirs.pop()!, { recursive: true, force: true })
    }
  })

  it('aligns default userData directory with Electron 1.2.x on the current platform', () => {
    const resolved = resolveDefaultUserDataDir()
    expect(path.basename(resolved)).toBe('DeepChat')
    if (process.platform === 'darwin') {
      expect(resolved).toContain(path.join('Library', 'Application Support', 'DeepChat'))
    } else {
      expect(resolved).toMatch(/DeepChat$/)
    }
  })

  it('boots bundled out/headless/index.js cleanly on a legacy Electron 1.2.x userData directory with floatingButtonEnabled=true', async () => {
    expect(fs.existsSync(HEADLESS_ENTRY)).toBe(true)

    const legacyUserData = createTempDir('deepchat-upgrade-12x-')
    const sockDir = createTempDir('deepchat-upgrade-sock-')
    tempDirs.push(legacyUserData, sockDir)

    // Seed Electron 1.2.x app-settings.json containing legacy floating button settings
    fs.writeFileSync(
      path.join(legacyUserData, 'app-settings.json'),
      JSON.stringify(
        {
          floatingButtonEnabled: true,
          floatingChatWindowBounds: { x: 120, y: 120, width: 420, height: 600 },
          theme: 'dark',
          language: 'zh-CN'
        },
        null,
        2
      ),
      'utf8'
    )

    const authToken = randomBytes(32).toString('hex')
    const secretKeyBase64 = randomBytes(32).toString('base64')
    const socketPath = path.join(sockDir, 'core.sock')

    const child = spawn(
      process.execPath,
      [HEADLESS_ENTRY, '--socket', socketPath, '--user-data', legacyUserData, '--watch-stdin'],
      {
        stdio: ['pipe', 'pipe', 'pipe'],
        env: {
          ...process.env,
          DEEPCHAT_CORE_AUTH_TOKEN: authToken,
          DEEPCHAT_HOST_SECRET_KEY: secretKeyBase64,
          DEEPCHAT_HOST_SECRET_BACKEND: 'nsh-keyring'
        }
      }
    )
    children.push(child)

    await waitForReadyLine(child)

    const client = await new Promise<net.Socket>((resolve, reject) => {
      const s = net.createConnection(socketPath, () => resolve(s))
      s.once('error', reject)
    })

    try {
      const hello = await rpcRequest(
        client,
        {
          type: 'hello',
          protocolVersion: HEADLESS_PROTOCOL_VERSION,
          token: authToken,
          clientId: 'upgrade-test',
          windowId: 1,
          windowKind: 'main',
          capabilities: ['host_callbacks']
        },
        'hello'
      )
      expect(hello.type).toBe('hello_ack')
      expect(hello.ok).toBe(true)

      // Legacy floatingButtonEnabled persisted key must not break config or session routes
      const themeRes = await rpcRequest(
        client,
        { type: 'req', id: 'theme-1', route: 'config.getTheme', input: {} },
        'theme-1'
      )
      expect(themeRes.ok).toBe(true)

      const langRes = await rpcRequest(
        client,
        { type: 'req', id: 'lang-1', route: 'config.getLanguage', input: {} },
        'lang-1'
      )
      expect(langRes.ok).toBe(true)

      const sessionsRes = await rpcRequest(
        client,
        { type: 'req', id: 'sess-1', route: 'sessions.listLightweight', input: { limit: 20 } },
        'sess-1'
      )
      expect(sessionsRes.ok).toBe(true)

      const floatRes = await rpcRequest(
        client,
        { type: 'req', id: 'float-1', route: 'config.getFloatingButton', input: {} },
        'float-1'
      )
      expect(floatRes.ok).toBe(true)
    } finally {
      client.destroy()
      child.stdin?.end()
    }
  })

  it('produces valid cross-platform post-packaging assembly plans for macOS, Windows, and Linux', async () => {
    const pkgScript = await import('../../../scripts/package-nsh.mjs')
    const macPlan = pkgScript.buildPackagePlan(
      pkgScript.parsePackageArgs(['--target', 'macos', '--arch', 'arm64', '--dry-run'])
    )
    expect(macPlan.coreRelativeDest).toContain(
      path.join('DeepChat.app', 'Contents', 'Resources', 'core')
    )

    const winPlan = pkgScript.buildPackagePlan(
      pkgScript.parsePackageArgs(['--target', 'windows', '--arch', 'x64', '--dry-run'])
    )
    expect(winPlan.coreRelativeDest).toContain(path.join('DeepChat', 'core'))

    const linuxPlan = pkgScript.buildPackagePlan(
      pkgScript.parsePackageArgs(['--target', 'linux', '--format', 'flatpak', '--dry-run'])
    )
    expect(linuxPlan.nshPackageArgs).toContain('--format')
    expect(linuxPlan.nshPackageArgs).toContain('flatpak')
  })
})
