export interface ParentWatchdogOptions {
  parentPid?: number
  watchStdin?: boolean
  heartbeatIntervalMs?: number
  maxMissedHeartbeats?: number
  parentPollIntervalMs?: number
  hardExitTimeoutMs?: number
  sendPing?: () => void
  hasActiveClients?: () => boolean
  onShutdown: (reason: string) => Promise<void> | void
}

function isProcessAlive(pid: number): boolean {
  try {
    process.kill(pid, 0)
    return true
  } catch (error) {
    const code = (error as NodeJS.ErrnoException | undefined)?.code
    // EPERM means the process exists even though we cannot signal it.
    return code === 'EPERM'
  }
}

export class ParentWatchdog {
  private parentTimer: ReturnType<typeof setInterval> | null = null
  private heartbeatTimer: ReturnType<typeof setInterval> | null = null
  private hardExitTimer: ReturnType<typeof setTimeout> | null = null
  private missedHeartbeats = 0
  private everHadClient = false
  private triggered = false
  private readonly sigTermHandler = () => {
    this.trigger('sigterm')
  }
  private readonly sigIntHandler = () => {
    this.trigger('sigint')
  }
  private readonly stdinEndHandler = () => {
    this.trigger('stdin-eof')
  }

  constructor(private readonly options: ParentWatchdogOptions) {}

  start(): void {
    process.on('SIGTERM', this.sigTermHandler)
    process.on('SIGINT', this.sigIntHandler)

    if (this.options.watchStdin) {
      process.stdin.resume()
      process.stdin.once('end', this.stdinEndHandler)
      process.stdin.once('close', this.stdinEndHandler)
    }

    if (
      typeof this.options.parentPid === 'number' &&
      Number.isInteger(this.options.parentPid) &&
      this.options.parentPid > 1
    ) {
      const parentPid = this.options.parentPid
      const pollMs = this.options.parentPollIntervalMs ?? 2_000
      this.parentTimer = setInterval(() => {
        if (!isProcessAlive(parentPid)) {
          this.trigger(`parent-pid-gone:${parentPid}`)
        }
      }, pollMs)
      this.parentTimer.unref?.()
    }

    const heartbeatIntervalMs = this.options.heartbeatIntervalMs ?? 5_000
    const maxMissed = this.options.maxMissedHeartbeats ?? 3
    if (heartbeatIntervalMs > 0 && this.options.sendPing) {
      this.heartbeatTimer = setInterval(() => {
        const active = this.options.hasActiveClients?.() ?? false
        if (!active) {
          if (this.everHadClient && this.options.watchStdin) {
            this.missedHeartbeats += 1
            if (this.missedHeartbeats >= maxMissed) {
              this.trigger('all-clients-disconnected')
            }
          }
          return
        }
        this.everHadClient = true
        this.missedHeartbeats += 1
        if (this.missedHeartbeats > maxMissed) {
          this.trigger('heartbeat-timeout')
          return
        }
        this.options.sendPing?.()
      }, heartbeatIntervalMs)
      this.heartbeatTimer.unref?.()
    }
  }

  noteClientAuthenticated(): void {
    this.everHadClient = true
    this.missedHeartbeats = 0
  }

  notePong(): void {
    this.missedHeartbeats = 0
  }

  trigger(reason: string): void {
    if (this.triggered) {
      return
    }
    this.triggered = true
    this.stopMonitoringTimers()

    const hardExitMs = this.options.hardExitTimeoutMs ?? 30_000
    if (hardExitMs > 0) {
      this.hardExitTimer = setTimeout(() => {
        process.exit(1)
      }, hardExitMs)
      this.hardExitTimer.unref?.()
    }

    void Promise.resolve(this.options.onShutdown(reason)).finally(() => {
      if (this.hardExitTimer) {
        clearTimeout(this.hardExitTimer)
        this.hardExitTimer = null
      }
    })
  }

  stop(): void {
    this.stopMonitoringTimers()
    if (this.hardExitTimer) {
      clearTimeout(this.hardExitTimer)
      this.hardExitTimer = null
    }
  }

  private stopMonitoringTimers(): void {
    if (this.parentTimer) {
      clearInterval(this.parentTimer)
      this.parentTimer = null
    }
    if (this.heartbeatTimer) {
      clearInterval(this.heartbeatTimer)
      this.heartbeatTimer = null
    }
    process.off('SIGTERM', this.sigTermHandler)
    process.off('SIGINT', this.sigIntHandler)
    if (this.options.watchStdin) {
      process.stdin.off('end', this.stdinEndHandler)
      process.stdin.off('close', this.stdinEndHandler)
    }
  }
}
