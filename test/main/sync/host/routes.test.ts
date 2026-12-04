import { describe, expect, it, vi } from 'vitest'
import { createRendererRouteContext } from '@/routes/routeRegistry'
import { syncHostCreatePairingCodeRoute, syncHostGetStatusRoute } from '@shared/contracts/routes'
import { createSyncHostRoutes, type SyncHostRoutePort } from '@/sync/host/routes'

const STATUS = {
  allowWrites: false,
  enabled: true,
  running: true,
  port: 43117,
  hostId: 'host-abc',
  deviceCount: 2,
  hasSnapshot: true,
  configuredPort: 43117,
  publishedAt: 1_700_000_000_000,
  preparing: false,
  tunnelConfig: { mode: 'external' as const, publicUrl: '' },
  hasTunnelToken: false,
  tunnel: { phase: 'stopped' as const, publicUrl: '', error: null }
}

const PAIRING = {
  code: 'ABCD2345',
  hostId: 'host-abc',
  expiresAt: 1_700_000_300_000
}

function createHostPort(overrides: Partial<SyncHostRoutePort> = {}): SyncHostRoutePort {
  return {
    publishSnapshot: vi.fn(async () => STATUS),
    getStatus: vi.fn(async () => STATUS),
    getPairingCode: vi.fn(() => null),
    setEnabled: vi.fn(async () => STATUS),
    createPairingCode: vi.fn(() => null),
    listDevices: vi.fn(() => []),
    revokeDevice: vi.fn(async () => true),
    renameDevice: vi.fn(async () => true),
    setDeviceWritable: vi.fn(async () => true),
    getAuditEntries: vi.fn(() => []),
    ...overrides
  }
}

const context = createRendererRouteContext(1, null)

describe('sync host routes', () => {
  it('returns the host status with the current pairing code', async () => {
    const host = createHostPort({ getPairingCode: () => PAIRING })
    const handler = createSyncHostRoutes({ host }).get(syncHostGetStatusRoute.name)!

    await expect(handler({}, context)).resolves.toEqual({ status: STATUS, pairing: PAIRING })
  })

  it('reports a null pairing when no code is outstanding', async () => {
    const host = createHostPort({ getPairingCode: () => null })
    const handler = createSyncHostRoutes({ host }).get(syncHostGetStatusRoute.name)!

    await expect(handler({}, context)).resolves.toEqual({ status: STATUS, pairing: null })
  })

  it('returns the freshly created pairing code', async () => {
    const host = createHostPort({
      createPairingCode: () => PAIRING,
      getPairingCode: () => ({ ...PAIRING, code: 'STALE234' })
    })
    const handler = createSyncHostRoutes({ host }).get(syncHostCreatePairingCodeRoute.name)!

    await expect(handler({}, context)).resolves.toEqual({ pairing: PAIRING })
  })

  it('falls back to the current pairing code when creation returns null', async () => {
    const host = createHostPort({ createPairingCode: () => null, getPairingCode: () => PAIRING })
    const handler = createSyncHostRoutes({ host }).get(syncHostCreatePairingCodeRoute.name)!

    await expect(handler({}, context)).resolves.toEqual({ pairing: PAIRING })
  })
})
