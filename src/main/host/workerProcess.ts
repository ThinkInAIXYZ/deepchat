import { fork as nodeFork, type ChildProcess } from 'node:child_process'
import type { ManagedWorker, WorkerForkOptions, WorkerForkPort } from './ports'

export interface WorkerParentPort {
  postMessage(message: unknown): void
  on(event: 'message', listener: (message: unknown) => void): void
  start?(): void
}

/**
 * Resolves the parent IPC channel for utility worker entrypoints.
 * Supports both Electron `utilityProcess` (`process.parentPort`) and
 * standard Node.js `child_process.fork()` (`process.send` / `process.on('message')`).
 */
export function resolveWorkerParentPort(): WorkerParentPort | null {
  const maybeProcess = process as NodeJS.Process & {
    parentPort?: WorkerParentPort
  }
  if (maybeProcess.parentPort) {
    return maybeProcess.parentPort
  }
  if (typeof process.send === 'function') {
    return {
      postMessage(message: unknown) {
        process.send?.(message)
      },
      on(event: 'message', listener: (message: unknown) => void) {
        process.on(event, listener)
      }
    }
  }
  return null
}

class NodeChildManagedWorker implements ManagedWorker {
  private readonly spawnListeners = new Set<() => void>()
  private readonly exitOnceListeners = new Set<(code: number) => void>()
  private readonly errorListeners = new Set<(type: string, location: string) => void>()

  constructor(private readonly child: ChildProcess) {
    child.on('error', (error) => {
      for (const listener of this.errorListeners) {
        listener('ChildProcessError', error.message)
      }
    })
  }

  get pid(): number | undefined {
    return this.child.pid
  }

  postMessage(message: unknown): void {
    if (!this.child.connected) {
      throw new Error('Worker IPC channel is disconnected')
    }
    this.child.send(message as Parameters<ChildProcess['send']>[0])
  }

  kill(): boolean {
    return this.child.kill()
  }

  on(event: 'message', listener: (message: unknown) => void): this
  on(event: 'exit', listener: (code: number) => void): this
  on(event: 'error', listener: (type: string, location: string) => void): this
  on(
    event: 'message' | 'exit' | 'error',
    listener:
      | ((message: unknown) => void)
      | ((code: number) => void)
      | ((type: string, location: string) => void)
  ): this {
    if (event === 'message') {
      this.child.on('message', listener as (message: unknown) => void)
    } else if (event === 'exit') {
      this.child.on('exit', (code) => {
        ;(listener as (code: number) => void)(code ?? 1)
      })
    } else if (event === 'error') {
      this.errorListeners.add(listener as (type: string, location: string) => void)
    }
    return this
  }

  once(event: 'spawn', listener: () => void): this
  once(event: 'exit', listener: (code: number) => void): this
  once(event: 'spawn' | 'exit', listener: (() => void) | ((code: number) => void)): this {
    if (event === 'spawn') {
      const fn = listener as () => void
      this.spawnListeners.add(fn)
      this.child.once('spawn', fn)
    } else if (event === 'exit') {
      const fn = listener as (code: number) => void
      const wrapped = (code: number | null) => {
        this.exitOnceListeners.delete(fn)
        fn(code ?? 1)
      }
      this.exitOnceListeners.add(fn)
      this.child.once('exit', wrapped)
    }
    return this
  }

  off(event: 'spawn', listener: () => void): this
  off(event: 'exit', listener: (code: number) => void): this
  off(event: 'spawn' | 'exit', listener: (() => void) | ((code: number) => void)): this {
    if (event === 'spawn') {
      const fn = listener as () => void
      this.spawnListeners.delete(fn)
      this.child.off('spawn', fn)
    } else if (event === 'exit') {
      this.exitOnceListeners.delete(listener as (code: number) => void)
    }
    return this
  }
}

export function createNodeWorkerForkPort(): WorkerForkPort {
  return {
    fork(modulePath: string, args: string[], options?: WorkerForkOptions): ManagedWorker {
      const child = nodeFork(modulePath, args, {
        cwd: options?.cwd,
        env: options?.env,
        silent: options?.stdio === 'ignore' || options?.stdio === 'pipe',
        stdio: options?.stdio === 'ignore' ? ['ignore', 'ignore', 'ignore', 'ipc'] : undefined
      })
      return new NodeChildManagedWorker(child)
    }
  }
}
