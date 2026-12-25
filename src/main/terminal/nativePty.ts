import { spawn as spawnChild, type ChildProcess } from 'node:child_process'
import { getHostPorts } from '@/host/runtime'

export interface IPty {
  write(data: string): void
  resize(cols: number, rows: number): void
  kill(signal?: string): void
  onData(listener: (data: string) => void): { dispose(): void }
  onExit(listener: (ev: { exitCode: number; signal?: number }) => void): { dispose(): void }
}

export interface NativePtySpawnOptions {
  name?: string
  cols?: number
  rows?: number
  cwd?: string
  env?: Record<string, string | undefined>
  maxOutputBytes?: number
}

interface RustPtyPollResponse {
  delta: string
  output: string
  truncated: boolean
  exited: boolean
  exitCode?: number | null
}

/**
 * Spawns a PTY via Rust `deepchat-infra` (`portable-pty`) when connected to the NSH host,
 * with a pure Node `child_process` pipe fallback for standalone tests.
 * Replaces `node-pty` across SessionTerminalService, AcpTerminalManager, and AcpTerminalAuthRunner.
 */
export function spawnPty(
  command: string,
  args: string[],
  options: NativePtySpawnOptions = {}
): IPty {
  const bridge = getHostPorts().nativeBridge
  if (bridge?.isAvailable('infra_pty')) {
    return createRustBridgedPty(bridge, command, args, options)
  }
  return createNodeFallbackPty(command, args, options)
}

function createRustBridgedPty(
  bridge: NonNullable<ReturnType<typeof getHostPorts>['nativeBridge']>,
  command: string,
  args: string[],
  options: NativePtySpawnOptions
): IPty {
  const dataListeners = new Set<(data: string) => void>()
  const exitListeners = new Set<(ev: { exitCode: number; signal?: number }) => void>()
  const pendingWrites: string[] = []
  let pendingResize: { cols: number; rows: number } | null = null
  let pendingKill = false
  let remoteId: string | null = null
  let closed = false
  let pollTimer: ReturnType<typeof setInterval> | null = null

  const cleanEnv: Record<string, string> = {}
  if (options.env) {
    for (const [k, v] of Object.entries(options.env)) {
      if (typeof v === 'string') cleanEnv[k] = v
    }
  }

  const emitExit = (exitCode: number) => {
    if (closed) return
    closed = true
    if (pollTimer) {
      clearInterval(pollTimer)
      pollTimer = null
    }
    for (const cb of exitListeners) {
      try {
        cb({ exitCode })
      } catch {
        // ignore listener error
      }
    }
    if (remoteId) {
      const idToRelease = remoteId
      remoteId = null
      void bridge
        .request('pty.release', { id: idToRelease }, { capability: 'infra_pty' })
        .catch(() => {})
    }
  }

  const startPolling = (id: string) => {
    let inFlight = false
    pollTimer = setInterval(() => {
      if (closed || inFlight) return
      inFlight = true
      void bridge
        .request<RustPtyPollResponse>('pty.poll', { id }, { capability: 'infra_pty' })
        .then((res) => {
          if (res.delta) {
            for (const cb of dataListeners) {
              try {
                cb(res.delta)
              } catch {
                // ignore
              }
            }
          }
          if (res.exited) {
            emitExit(typeof res.exitCode === 'number' ? res.exitCode : 0)
          }
        })
        .catch(() => {
          emitExit(-1)
        })
        .finally(() => {
          inFlight = false
        })
    }, 20)
    pollTimer.unref?.()
  }

  void bridge
    .request<{ id: string }>(
      'pty.spawn',
      {
        command,
        args,
        cwd: options.cwd ?? process.cwd(),
        cols: options.cols ?? 100,
        rows: options.rows ?? 30,
        env: cleanEnv,
        maxOutputBytes: options.maxOutputBytes ?? 1024 * 1024
      },
      { capability: 'infra_pty' }
    )
    .then((res) => {
      remoteId = res.id
      if (pendingKill) {
        void bridge
          .request('pty.kill', { id: remoteId }, { capability: 'infra_pty' })
          .catch(() => {})
      } else {
        if (pendingResize) {
          void bridge
            .request(
              'pty.resize',
              { id: remoteId, cols: pendingResize.cols, rows: pendingResize.rows },
              { capability: 'infra_pty' }
            )
            .catch(() => {})
          pendingResize = null
        }
        for (const chunk of pendingWrites.splice(0)) {
          void bridge
            .request('pty.write', { id: remoteId, data: chunk }, { capability: 'infra_pty' })
            .catch(() => {})
        }
      }
      startPolling(remoteId)
    })
    .catch(() => {
      emitExit(-1)
    })

  return {
    write(data: string) {
      if (closed) return
      if (!remoteId) {
        pendingWrites.push(data)
        return
      }
      void bridge
        .request('pty.write', { id: remoteId, data }, { capability: 'infra_pty' })
        .catch(() => {})
    },
    resize(cols: number, rows: number) {
      if (closed) return
      if (!remoteId) {
        pendingResize = { cols, rows }
        return
      }
      void bridge
        .request('pty.resize', { id: remoteId, cols, rows }, { capability: 'infra_pty' })
        .catch(() => {})
    },
    kill() {
      if (closed) return
      pendingKill = true
      if (remoteId) {
        void bridge
          .request('pty.kill', { id: remoteId }, { capability: 'infra_pty' })
          .catch(() => {})
      }
    },
    onData(listener) {
      dataListeners.add(listener)
      return {
        dispose() {
          dataListeners.delete(listener)
        }
      }
    },
    onExit(listener) {
      exitListeners.add(listener)
      return {
        dispose() {
          exitListeners.delete(listener)
        }
      }
    }
  }
}

function createNodeFallbackPty(
  command: string,
  args: string[],
  options: NativePtySpawnOptions
): IPty {
  const dataListeners = new Set<(data: string) => void>()
  const exitListeners = new Set<(ev: { exitCode: number; signal?: number }) => void>()
  let child: ChildProcess
  try {
    child = spawnChild(command, args, {
      cwd: options.cwd,
      env: options.env as NodeJS.ProcessEnv,
      stdio: ['pipe', 'pipe', 'pipe']
    })
  } catch {
    setImmediate(() => {
      for (const cb of exitListeners) cb({ exitCode: -1 })
    })
    return {
      write() {},
      resize() {},
      kill() {},
      onData(cb) {
        dataListeners.add(cb)
        return { dispose: () => dataListeners.delete(cb) }
      },
      onExit(cb) {
        exitListeners.add(cb)
        return { dispose: () => exitListeners.delete(cb) }
      }
    }
  }

  const forward = (chunk: Buffer | string) => {
    const text = typeof chunk === 'string' ? chunk : chunk.toString('utf8')
    for (const cb of dataListeners) cb(text)
  }
  child.stdout?.on('data', forward)
  child.stderr?.on('data', forward)
  let exited = false
  const handleExit = (code: number | null) => {
    if (exited) return
    exited = true
    for (const cb of exitListeners) cb({ exitCode: code ?? -1 })
  }
  child.once('exit', (code) => handleExit(code))
  child.once('error', () => handleExit(-1))

  return {
    write(data: string) {
      if (!exited && child.stdin?.writable) {
        child.stdin.write(data)
      }
    },
    resize() {
      // Pipe fallback has no PTY ioctl; real PTY resizing runs in Rust portable-pty.
    },
    kill(signal?: string) {
      if (!exited) {
        try {
          child.kill((signal as NodeJS.Signals | undefined) ?? 'SIGTERM')
        } catch {
          // ignore
        }
      }
    },
    onData(listener) {
      dataListeners.add(listener)
      return {
        dispose() {
          dataListeners.delete(listener)
        }
      }
    },
    onExit(listener) {
      exitListeners.add(listener)
      return {
        dispose() {
          exitListeners.delete(listener)
        }
      }
    }
  }
}
