import fs from 'node:fs'
import path from 'node:path'
import { coalesceWatcherEvents } from './eventCoalescer'
import type {
  FileWatcherHostEvent,
  WatcherEvent,
  WatcherEventBatch,
  WatchMode,
  WatchRequest,
  WatcherStatus
} from './watcherTypes'

const FILE_CHANGES_HANDLER_DELAY_MS = 75
const MAX_BUFFERED_EVENTS = 30000
const MAX_EVENT_CHUNK_SIZE = 500
const EVENT_CHUNK_DELAY_MS = 200
export const SNAPSHOT_POLL_INTERVAL_MS = 5007

type HostTransport = {
  postMessage(message: FileWatcherHostEvent): void
}

type ActiveWatch = {
  request: WatchRequest
  mode: WatchMode
  fsWatcher: fs.FSWatcher | null
  buffer: WatcherEvent[]
  flushTimer: NodeJS.Timeout | null
  chunkTimer: NodeJS.Timeout | null
  pollTimer: NodeJS.Timeout | null
  disposed: boolean
}

const serializeErrorMessage = (error: unknown): string =>
  error instanceof Error ? error.message : String(error)

const readPathSignatures = (targetPaths: string[]): Map<string, string> => {
  const signatures = new Map<string, string>()
  const visit = (targetPath: string, depth = 0) => {
    if (depth > 6) return
    try {
      const stat = fs.statSync(targetPath)
      signatures.set(targetPath, `${stat.mtimeMs}:${stat.size}`)
      if (!stat.isDirectory()) return
      for (const entry of fs.readdirSync(targetPath, { withFileTypes: true })) {
        if (entry.isDirectory()) {
          visit(path.join(targetPath, entry.name), depth + 1)
        }
      }
    } catch {}
  }
  targetPaths.forEach((p) => visit(p, 0))
  return signatures
}

/**
 * In-process Node `fs.watch` + polling fallback host (zero `@parcel/watcher`, zero worker fork).
 * Primary file watching in production runs natively inside Rust `deepchat-infra` (`notify`).
 */
export class FileWatcherHost {
  private readonly watches = new Map<string, ActiveWatch>()

  constructor(private readonly transport: HostTransport) {}

  async watch(request: WatchRequest): Promise<void> {
    await this.unwatch(request.id)

    const activeWatch: ActiveWatch = {
      request,
      mode: 'native',
      fsWatcher: null,
      buffer: [],
      flushTimer: null,
      chunkTimer: null,
      pollTimer: null,
      disposed: false
    }

    this.watches.set(request.id, activeWatch)

    try {
      this.subscribeNative(activeWatch)
    } catch (error) {
      this.startFallback(activeWatch, serializeErrorMessage(error))
    }
  }

  async unwatch(watchId: string): Promise<void> {
    const activeWatch = this.watches.get(watchId)
    if (!activeWatch) return
    this.watches.delete(watchId)
    this.disposeActiveWatch(activeWatch)
  }

  async shutdown(): Promise<void> {
    const activeWatches = Array.from(this.watches.values())
    this.watches.clear()
    activeWatches.forEach((w) => this.disposeActiveWatch(w))
  }

  private subscribeNative(activeWatch: ActiveWatch): void {
    const watcher = fs.watch(
      activeWatch.request.rootPath,
      { recursive: activeWatch.request.recursive },
      (eventType, filename) => {
        if (activeWatch.disposed || !filename) return
        const fullPath = path.join(activeWatch.request.rootPath, filename.toString())
        const exists = fs.existsSync(fullPath)
        const type: WatcherEvent['type'] =
          eventType === 'rename' ? (exists ? 'create' : 'delete') : 'update'
        this.enqueueEvents(activeWatch, [{ path: fullPath, type }])
      }
    )
    watcher.on('error', (err) => {
      if (!activeWatch.disposed) {
        this.startFallback(activeWatch, serializeErrorMessage(err))
      }
    })
    activeWatch.fsWatcher = watcher
    this.sendStatus(activeWatch, { health: 'healthy', mode: 'native', reason: 'ready' })
  }

  private startFallback(activeWatch: ActiveWatch, message?: string): void {
    if (activeWatch.disposed) return
    activeWatch.fsWatcher?.close()
    activeWatch.fsWatcher = null
    activeWatch.mode = activeWatch.request.fallbackMode ?? 'snapshot-polling'

    const targets = activeWatch.request.includes?.length
      ? activeWatch.request.includes
      : [activeWatch.request.rootPath]
    let previous = readPathSignatures(targets)
    let rootMissing = false

    this.sendStatus(activeWatch, {
      health: 'degraded',
      mode: activeWatch.mode,
      reason: 'fallback-started',
      message
    })

    const poll = () => {
      activeWatch.pollTimer = null
      if (activeWatch.disposed) return
      activeWatch.pollTimer = setTimeout(poll, SNAPSHOT_POLL_INTERVAL_MS)
      activeWatch.pollTimer.unref?.()

      if (!fs.existsSync(activeWatch.request.rootPath)) {
        if (!rootMissing) {
          rootMissing = true
          this.enqueueEvents(activeWatch, [
            { path: activeWatch.request.rootPath, type: 'root-deleted' }
          ])
          this.sendStatus(activeWatch, {
            health: 'failed',
            mode: activeWatch.mode,
            reason: 'root-deleted'
          })
        }
        return
      }

      const next = readPathSignatures(targets)
      if (rootMissing) {
        rootMissing = false
        previous = next
        this.enqueueEvents(activeWatch, [{ path: activeWatch.request.rootPath, type: 'overflow' }])
        return
      }

      const events: WatcherEvent[] = []
      for (const targetPath of new Set([...previous.keys(), ...next.keys()])) {
        if (previous.get(targetPath) === next.get(targetPath)) continue
        events.push({
          path: targetPath,
          type: !next.has(targetPath) ? 'delete' : previous.has(targetPath) ? 'update' : 'create'
        })
      }
      previous = next
      this.enqueueEvents(activeWatch, events)
    }

    activeWatch.pollTimer = setTimeout(poll, SNAPSHOT_POLL_INTERVAL_MS)
    activeWatch.pollTimer.unref?.()
  }

  private enqueueEvents(activeWatch: ActiveWatch, events: WatcherEvent[]): void {
    if (activeWatch.disposed || events.length === 0) return

    if (activeWatch.buffer.length + events.length <= MAX_BUFFERED_EVENTS) {
      activeWatch.buffer.push(...events)
    } else {
      activeWatch.buffer = [{ path: activeWatch.request.rootPath, type: 'overflow' }]
      this.sendStatus(activeWatch, {
        health: 'degraded',
        mode: activeWatch.mode,
        reason: 'overflow',
        message: `Buffered watcher events exceeded ${MAX_BUFFERED_EVENTS}.`
      })
    }

    if (activeWatch.flushTimer) return
    activeWatch.flushTimer = setTimeout(() => {
      activeWatch.flushTimer = null
      this.flushEvents(activeWatch)
    }, FILE_CHANGES_HANDLER_DELAY_MS)
  }

  private flushEvents(activeWatch: ActiveWatch): void {
    if (activeWatch.disposed || activeWatch.buffer.length === 0) return
    const events =
      activeWatch.request.purpose === 'workspace-git'
        ? activeWatch.buffer
        : coalesceWatcherEvents(activeWatch.buffer)
    activeWatch.buffer = []
    this.sendChunks(activeWatch, events)
  }

  private sendChunks(activeWatch: ActiveWatch, events: WatcherEvent[]): void {
    if (activeWatch.disposed || events.length === 0) return
    const chunk = events.slice(0, MAX_EVENT_CHUNK_SIZE)
    this.sendBatch(activeWatch, chunk)
    const rest = events.slice(MAX_EVENT_CHUNK_SIZE)
    if (rest.length === 0) return
    activeWatch.chunkTimer = setTimeout(() => {
      activeWatch.chunkTimer = null
      this.sendChunks(activeWatch, rest)
    }, EVENT_CHUNK_DELAY_MS)
  }

  private sendBatch(activeWatch: ActiveWatch, events: WatcherEvent[]): void {
    const batch: WatcherEventBatch = {
      watchId: activeWatch.request.id,
      rootPath: activeWatch.request.rootPath,
      purpose: activeWatch.request.purpose,
      hostKind: activeWatch.request.hostKind,
      mode: activeWatch.mode,
      events,
      version: Date.now()
    }
    this.transport.postMessage({ type: 'file-watcher:event-batch', batch })
  }

  private sendStatus(
    activeWatch: ActiveWatch,
    status: Pick<WatcherStatus, 'health' | 'mode' | 'reason' | 'message'>
  ): void {
    this.transport.postMessage({
      type: 'file-watcher:status',
      status: {
        watchId: activeWatch.request.id,
        rootPath: activeWatch.request.rootPath,
        purpose: activeWatch.request.purpose,
        hostKind: activeWatch.request.hostKind,
        health: status.health,
        mode: status.mode,
        reason: status.reason,
        message: status.message,
        version: Date.now()
      }
    })
  }

  private disposeActiveWatch(activeWatch: ActiveWatch): void {
    activeWatch.disposed = true
    if (activeWatch.flushTimer) clearTimeout(activeWatch.flushTimer)
    if (activeWatch.chunkTimer) clearTimeout(activeWatch.chunkTimer)
    if (activeWatch.pollTimer) clearTimeout(activeWatch.pollTimer)
    activeWatch.flushTimer = null
    activeWatch.chunkTimer = null
    activeWatch.pollTimer = null
    activeWatch.fsWatcher?.close()
    activeWatch.fsWatcher = null
  }
}
