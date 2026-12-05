import { randomBytes } from 'node:crypto'
import fs from 'node:fs'
import path from 'node:path'
import {
  SyncTunnelConfigSchema,
  type SyncTunnelConfig
} from '@shared/contracts/routes/syncHost.routes'
import type { SyncBackupInfo } from '@shared/types/sync'

const STATE_FILENAME = 'host-state.json'

export interface SyncHostDeviceRecord {
  deviceId: string
  name: string
  tokenHash: string
  createdAt: number
  lastSeenAt: number | null
  expiresAt: number | null
  revokedAt: number | null
  writable?: boolean
  requestedWrite?: boolean
  replicaId?: string | null
}

export interface SyncHostState {
  enabled: boolean
  allowWrites: boolean
  port: number
  consentAt: number | null
  consentVersion: number
  published: SyncBackupInfo | null
  tunnel: SyncTunnelConfig
  wrappedTunnelToken: string | null
  hostId: string | null
  devices: SyncHostDeviceRecord[]
}

const DEFAULT_STATE: SyncHostState = {
  enabled: false,
  allowWrites: false,
  port: 0,
  consentAt: null,
  consentVersion: 0,
  published: null,
  tunnel: { mode: 'external', publicUrl: '' },
  wrappedTunnelToken: null,
  hostId: null,
  devices: []
}

export class SyncHostStateStore {
  private state: SyncHostState = { ...DEFAULT_STATE }
  private loaded = false
  private loadChain: Promise<SyncHostState> | null = null
  private updateChain: Promise<void> = Promise.resolve()

  constructor(private readonly directory: string) {}

  get filePath(): string {
    return path.join(this.directory, STATE_FILENAME)
  }

  async load(): Promise<SyncHostState> {
    if (this.loaded) return this.snapshot()
    if (!this.loadChain) this.loadChain = this.loadFromDisk()
    return this.loadChain
  }

  private async loadFromDisk(): Promise<SyncHostState> {
    let parsed: unknown = null
    try {
      parsed = JSON.parse(await fs.promises.readFile(this.filePath, 'utf8')) as unknown
    } catch (error) {
      const code = (error as NodeJS.ErrnoException).code
      if (code !== 'ENOENT') {
        this.loadChain = null
        throw error
      }
    }
    this.state = this.normalize(parsed)
    this.loaded = true
    return this.snapshot()
  }

  isLoaded(): boolean {
    return this.loaded
  }

  snapshot(): SyncHostState {
    return {
      ...this.state,
      tunnel: { ...this.state.tunnel },
      devices: this.state.devices.map((record) => ({ ...record }))
    }
  }

  async update(mutator: (state: SyncHostState) => void): Promise<void> {
    const update = this.updateChain.then(async () => {
      if (!this.loaded) await this.load()
      const previous = this.state
      const next = this.snapshot()
      mutator(next)
      this.state = next
      try {
        await this.writeAtomic(`${JSON.stringify(next, null, 2)}\n`)
      } catch (error) {
        this.state = previous
        throw error
      }
    })
    this.updateChain = update.catch(() => undefined)
    return update
  }

  async flush(): Promise<void> {
    await this.updateChain
  }

  private async writeAtomic(payload: string): Promise<void> {
    await fs.promises.mkdir(this.directory, { recursive: true, mode: 0o700 })
    try {
      await fs.promises.chmod(this.directory, 0o700)
    } catch {}
    const tempPath = `${this.filePath}.${randomBytes(6).toString('hex')}.tmp`
    try {
      const handle = await fs.promises.open(tempPath, 'wx', 0o600)
      try {
        await handle.writeFile(payload, 'utf8')
        await handle.sync()
      } finally {
        await handle.close()
      }
      await fs.promises.chmod(tempPath, 0o600)
      await fs.promises.rename(tempPath, this.filePath)
    } catch (error) {
      await fs.promises.rm(tempPath, { force: true }).catch(() => undefined)
      throw error
    }
  }

  private normalize(parsed: unknown): SyncHostState {
    if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) return { ...DEFAULT_STATE }
    const record = parsed as Partial<SyncHostState>
    return {
      enabled: record.enabled === true,
      allowWrites: record.allowWrites === true,
      tunnel: SyncTunnelConfigSchema.safeParse(record.tunnel).data ?? {
        mode: 'external',
        publicUrl: ''
      },
      wrappedTunnelToken:
        typeof record.wrappedTunnelToken === 'string' ? record.wrappedTunnelToken : null,
      port:
        Number.isInteger(record.port) && record.port! >= 1 && record.port! <= 65535
          ? record.port!
          : 0,
      consentVersion: record.consentVersion === 2 ? 2 : 0,
      consentAt: typeof record.consentAt === 'number' ? record.consentAt : null,
      published:
        record.published &&
        /^backup-\d+\.zip$/.test(record.published.fileName) &&
        Number.isFinite(record.published.createdAt) &&
        Number.isFinite(record.published.size)
          ? record.published
          : null,
      hostId: typeof record.hostId === 'string' && record.hostId.length > 0 ? record.hostId : null,
      devices: Array.isArray(record.devices)
        ? record.devices.filter(
            (device): device is SyncHostDeviceRecord =>
              Boolean(device) &&
              typeof device.deviceId === 'string' &&
              typeof device.name === 'string' &&
              typeof device.tokenHash === 'string' &&
              typeof device.createdAt === 'number'
          )
        : []
    }
  }
}
