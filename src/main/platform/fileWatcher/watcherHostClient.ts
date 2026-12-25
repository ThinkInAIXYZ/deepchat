import { getHostPorts } from '@/host/runtime'
import { FileWatcherHost } from './watcherHost'
import type {
  FileWatcherHostEvent,
  WatchBatchListener,
  WatcherHostKind,
  WatchRequest,
  WatchStatusListener
} from './watcherTypes'

/**
 * File watcher client delegating to Rust `deepchat-infra` (`notify`) via `HostPorts.nativeBridge`,
 * with an in-process Node `FileWatcherHost` fallback for standalone tests.
 * Retires the `fileWatcherUtilityHost` Node child process completely.
 */
export class WatcherHostClient {
  private readonly activeIds = new Set<string>()
  private readonly batchListeners = new Set<WatchBatchListener>()
  private readonly statusListeners = new Set<WatchStatusListener>()
  private localHost: FileWatcherHost | null = null
  private pollTimer: ReturnType<typeof setInterval> | null = null
  private lastSeq = 0
  private pollInFlight = false

  constructor(private readonly hostKind: WatcherHostKind) {}

  onBatch(listener: WatchBatchListener): () => void {
    this.batchListeners.add(listener)
    return () => {
      this.batchListeners.delete(listener)
    }
  }

  onStatus(listener: WatchStatusListener): () => void {
    this.statusListeners.add(listener)
    return () => {
      this.statusListeners.delete(listener)
    }
  }

  async watch(request: WatchRequest): Promise<void> {
    this.activeIds.add(request.id)
    const bridge = getHostPorts().nativeBridge
    if (bridge?.isAvailable('infra_watcher')) {
      try {
        await bridge.request('watcher.watch', request, { capability: 'infra_watcher' })
        this.ensureNativePolling()
        return
      } catch (error) {
        this.activeIds.delete(request.id)
        throw error
      }
    }

    try {
      await this.ensureLocalHost().watch(request)
    } catch (error) {
      this.activeIds.delete(request.id)
      throw error
    }
  }

  async unwatch(watchId: string): Promise<void> {
    this.activeIds.delete(watchId)
    const bridge = getHostPorts().nativeBridge
    if (bridge?.isAvailable('infra_watcher')) {
      await bridge
        .request('watcher.unwatch', { watchId }, { capability: 'infra_watcher' })
        .catch(() => {})
      if (this.activeIds.size === 0) {
        this.stopNativePolling()
      }
      return
    }
    if (this.localHost) {
      await this.localHost.unwatch(watchId).catch(() => {})
    }
  }

  async shutdown(): Promise<void> {
    this.stopNativePolling()
    const ids = Array.from(this.activeIds)
    this.activeIds.clear()
    const bridge = getHostPorts().nativeBridge
    if (bridge?.isAvailable('infra_watcher')) {
      await Promise.all(
        ids.map((watchId) =>
          bridge
            .request('watcher.unwatch', { watchId }, { capability: 'infra_watcher' })
            .catch(() => {})
        )
      )
    }
    if (this.localHost) {
      await this.localHost.shutdown().catch(() => {})
      this.localHost = null
    }
  }

  private ensureLocalHost(): FileWatcherHost {
    if (!this.localHost) {
      this.localHost = new FileWatcherHost({
        postMessage: (event) => this.dispatchEvent(event)
      })
    }
    return this.localHost
  }

  private ensureNativePolling(): void {
    if (this.pollTimer) return
    this.pollTimer = setInterval(() => {
      if (this.pollInFlight || this.activeIds.size === 0) return
      const bridge = getHostPorts().nativeBridge
      if (!bridge?.isAvailable('infra_watcher')) return
      this.pollInFlight = true
      void bridge
        .request<{ latestSeq: number; notifications: FileWatcherHostEvent[] }>(
          'watcher.poll',
          { sinceSeq: this.lastSeq },
          { capability: 'infra_watcher' }
        )
        .then((res) => {
          if (typeof res?.latestSeq === 'number' && res.latestSeq > this.lastSeq) {
            this.lastSeq = res.latestSeq
          }
          if (Array.isArray(res?.notifications)) {
            for (const notif of res.notifications) {
              this.dispatchEvent(notif)
            }
          }
        })
        .catch(() => {})
        .finally(() => {
          this.pollInFlight = false
        })
    }, 100)
    this.pollTimer.unref?.()
  }

  private stopNativePolling(): void {
    if (this.pollTimer) {
      clearInterval(this.pollTimer)
      this.pollTimer = null
    }
  }

  private dispatchEvent(event: FileWatcherHostEvent): void {
    if (event.type === 'file-watcher:event-batch') {
      if (event.batch.hostKind !== this.hostKind) return
      for (const listener of this.batchListeners) {
        listener(event.batch)
      }
      return
    }
    if (event.type === 'file-watcher:status') {
      if (event.status.hostKind !== this.hostKind) return
      for (const listener of this.statusListeners) {
        listener(event.status)
      }
    }
  }
}
