import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { LLM_PROVIDER } from '@shared/types/provider'
import type { AcpClientRuntime } from '@/agent/acp/client'
import { AcpRuntimeOwner } from '@/agent/acp/client/acpRuntimeOwner'
import { ProviderInstanceManager } from '@/provider/managers/providerInstanceManager'
import { RateLimitManager } from '@/provider/managers/rateLimitManager'

vi.mock('electron', () => ({
  app: {
    getVersion: vi.fn(() => '0.0.0-test'),
    getName: vi.fn(() => 'DeepChat'),
    getPath: vi.fn(() => '/tmp'),
    on: vi.fn()
  },
  ipcMain: { on: vi.fn(), handle: vi.fn() }
}))

const acpProviderInstances = vi.hoisted(
  () =>
    [] as Array<{
      owner: AcpRuntimeOwner
      cleanup: ReturnType<typeof vi.fn>
      updateConfig: ReturnType<typeof vi.fn>
    }>
)

vi.mock('@/provider/providers/acpProvider', () => ({
  AcpProvider: class {
    cleanup = vi.fn(async () => undefined)
    updateConfig = vi.fn()
    onProxyResolved = vi.fn()

    constructor(
      _provider: LLM_PROVIDER,
      _config: unknown,
      _locale: unknown,
      _agentSettings: unknown,
      readonly owner: AcpRuntimeOwner
    ) {
      owner.getOrCreate()
      acpProviderInstances.push(this)
    }
  }
}))

const provider: LLM_PROVIDER = {
  id: 'acp',
  name: 'ACP',
  apiType: 'acp',
  apiKey: '',
  baseUrl: '',
  enable: true
}

describe('ProviderInstanceManager ACP lifetime', () => {
  beforeEach(() => {
    acpProviderInstances.length = 0
  })

  afterEach(() => {
    vi.useRealTimers()
  })

  it.each([
    {
      name: 'rebuild',
      change: {
        operation: 'update' as const,
        providerId: 'acp',
        updates: { name: 'ACP rebuilt' },
        requiresRebuild: true
      }
    },
    {
      name: 'disable',
      change: {
        operation: 'update' as const,
        providerId: 'acp',
        updates: { enable: false },
        requiresRebuild: true
      }
    },
    {
      name: 'remove',
      change: {
        operation: 'remove' as const,
        providerId: 'acp',
        requiresRebuild: true
      }
    }
  ])('keeps direct admission alive through ACP provider $name', async ({ change }) => {
    vi.useFakeTimers()
    vi.setSystemTime(new Date('2026-07-13T00:00:00.000Z'))
    const configuredProvider = {
      ...provider,
      rateLimit: { enabled: true, qpsLimit: 1 }
    }
    const providers = new Map([[configuredProvider.id, configuredProvider]])
    const providerSettings = {
      getProviders: () => [...providers.values()]
    }
    const publishEvent = vi.fn()
    const rateLimitManager = new RateLimitManager(providerSettings as never, vi.fn(), publishEvent)
    rateLimitManager.initializeProviderRateLimitConfigs()
    const owner = new AcpRuntimeOwner(
      () =>
        ({
          sessionManager: { clearAllSessions: vi.fn() },
          processManager: { shutdown: vi.fn() }
        }) as unknown as AcpClientRuntime
    )
    const manager = new ProviderInstanceManager({
      providerSettings: providerSettings as never,
      locale: { getLanguage: () => 'en-US' },
      rateLimitManager,
      getCurrentProviderId: () => null,
      setCurrentProviderId: vi.fn(),
      acpRuntimeOwner: owner,
      publishEvent
    })
    manager.init()
    manager.getProviderInstance('acp')
    await rateLimitManager.executeWithRateLimit('acp')
    const direct = rateLimitManager.executeWithRateLimit('acp', { scope: 'acp-direct' })
    const compatibility = rateLimitManager.executeWithRateLimit('acp')
    await Promise.resolve()

    manager.handleProviderAtomicUpdate(change)

    await expect(compatibility).rejects.toThrow('Provider removed')
    expect(rateLimitManager.getQueueLength('acp')).toBe(1)
    await vi.advanceTimersByTimeAsync(1000)
    await expect(direct).resolves.toBeUndefined()
    expect(owner.peek()).toBeDefined()
  })
})
