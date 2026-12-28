import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

const electronMocks = vi.hoisted(() => ({
  setProxy: vi.fn(),
  resolveProxy: vi.fn()
}))

const { Agent, EnvHttpProxyAgent, setGlobalDispatcher } = vi.hoisted(() => ({
  Agent: vi.fn(function Agent() {
    return {}
  }),
  EnvHttpProxyAgent: vi.fn(function EnvHttpProxyAgent() {
    return {}
  }),
  setGlobalDispatcher: vi.fn()
}))

vi.mock('electron', () => ({
  session: {
    defaultSession: {
      setProxy: electronMocks.setProxy,
      resolveProxy: electronMocks.resolveProxy
    }
  }
}))

vi.mock('undici', () => ({
  Agent,
  EnvHttpProxyAgent,
  setGlobalDispatcher
}))

import {
  FETCH_DISPATCHER_TIMEOUTS,
  ProxyConfig,
  ProxyMode,
  createGlobalFetchDispatcher
} from '@/platform/proxy'

describe('ProxyConfig readiness', () => {
  beforeEach(() => {
    vi.clearAllMocks()
    electronMocks.setProxy.mockResolvedValue(undefined)
  })

  it('keeps the latest proxy mode when an earlier system resolution finishes late', async () => {
    let finishResolution!: (value: string) => void
    electronMocks.resolveProxy.mockReturnValueOnce(
      new Promise<string>((resolve) => {
        finishResolution = resolve
      })
    )
    const config = new ProxyConfig()

    config.setProxyMode(ProxyMode.SYSTEM)
    const systemResolution = config.resolveProxy()
    await vi.waitFor(() => {
      expect(electronMocks.resolveProxy).toHaveBeenCalledTimes(1)
    })

    config.setProxyMode(ProxyMode.NONE)
    const directResolution = config.resolveProxy()
    expect(electronMocks.setProxy).not.toHaveBeenCalledWith({ mode: 'direct' })

    finishResolution('PROXY stale.example:8080')
    await Promise.all([systemResolution, directResolution])

    expect(config.getProxyUrl()).toBeNull()
    expect(electronMocks.setProxy).toHaveBeenLastCalledWith({ mode: 'direct' })
  })
})

const PROXY_ENV_KEYS = [
  'http_proxy',
  'https_proxy',
  'HTTP_PROXY',
  'HTTPS_PROXY',
  'GRPC_PROXY',
  'grpc_proxy',
  'no_proxy',
  'NO_PROXY'
] as const

describe('process-wide fetch dispatcher', () => {
  const previousEnv: Partial<Record<(typeof PROXY_ENV_KEYS)[number], string | undefined>> = {}

  beforeEach(() => {
    for (const key of PROXY_ENV_KEYS) {
      previousEnv[key] = process.env[key]
    }
    vi.clearAllMocks()
    electronMocks.setProxy.mockResolvedValue(undefined)
    electronMocks.resolveProxy.mockResolvedValue('DIRECT')
  })

  afterEach(() => {
    for (const key of PROXY_ENV_KEYS) {
      if (previousEnv[key] === undefined) {
        delete process.env[key]
      } else {
        process.env[key] = previousEnv[key]
      }
    }
  })

  it('disables undici 300s headersTimeout and bodyTimeout', () => {
    expect(FETCH_DISPATCHER_TIMEOUTS).toEqual({
      headersTimeout: 0,
      bodyTimeout: 0
    })

    createGlobalFetchDispatcher()
    expect(Agent).toHaveBeenCalledWith({
      headersTimeout: 0,
      bodyTimeout: 0
    })

    createGlobalFetchDispatcher({
      httpProxy: 'http://127.0.0.1:7890',
      httpsProxy: 'http://127.0.0.1:7890',
      noProxy: 'localhost, 127.0.0.1'
    })
    expect(EnvHttpProxyAgent).toHaveBeenCalledWith({
      httpProxy: 'http://127.0.0.1:7890',
      httpsProxy: 'http://127.0.0.1:7890',
      noProxy: 'localhost, 127.0.0.1',
      headersTimeout: 0,
      bodyTimeout: 0
    })
  })

  it('preserves inherited NO_PROXY after a DIRECT to proxy transition', async () => {
    process.env.NO_PROXY = 'corp.internal'
    electronMocks.resolveProxy
      .mockResolvedValueOnce('DIRECT')
      .mockResolvedValueOnce('PROXY 127.0.0.1:7890')
    const config = new ProxyConfig()
    await config.resolveProxy()
    expect(process.env.NO_PROXY).toBeUndefined()

    await expect(config.resolveProxy()).resolves.toBe(true)
    const noProxy = (EnvHttpProxyAgent.mock.calls.at(-1)?.[0] as { noProxy?: string } | undefined)
      ?.noProxy
    expect(noProxy).toContain('corp.internal')
    expect(noProxy).toContain('localhost')
  })

  it('does not stall later resolves when dispatcher setup fails', async () => {
    electronMocks.resolveProxy
      .mockResolvedValueOnce('PROXY 127.0.0.1:7890')
      .mockResolvedValueOnce('PROXY 127.0.0.1:9999')
      .mockResolvedValueOnce('PROXY 127.0.0.1:7891')
    const config = new ProxyConfig()
    await config.resolveProxy()
    expect(config.getProxyUrl()).toBe('http://127.0.0.1:7890')

    EnvHttpProxyAgent.mockImplementationOnce(function () {
      throw new Error('invalid proxy')
    })
    await expect(config.resolveProxy()).resolves.toBe(false)
    expect(config.getProxyUrl()).toBe('http://127.0.0.1:7890')

    await expect(config.resolveProxy()).resolves.toBe(true)
    expect(config.getProxyUrl()).toBe('http://127.0.0.1:7891')
  })
})

describe('custom proxy URL validation', () => {
  beforeEach(() => {
    vi.clearAllMocks()
    electronMocks.setProxy.mockResolvedValue(undefined)
    electronMocks.resolveProxy.mockResolvedValue('DIRECT')
  })

  it.each([
    'http://localhost:7890',
    'https://localhost:8443',
    'http://localhost',
    'http://localhost:80',
    'https://localhost:443',
    'http://user:pass@localhost:7890',
    'http://[::1]',
    'http://[::1]:7890',
    'https://[2001:db8::1]:8080',
    'http://user:pass@[::1]:7890',
    'http://proxy:8080',
    'http://127.0.0.1:7890',
    'http://proxy.example.com:8080'
  ])('accepts valid proxy URL %s', (url) => {
    const config = new ProxyConfig()
    expect(config.isValidProxyUrl(url)).toBe(true)
  })

  it.each([
    '',
    '   ',
    'ftp://localhost:7890',
    'socks5://127.0.0.1:1080',
    'http:localhost:7890',
    'http:/localhost:7890',
    'https:proxy.example:8080',
    'https:/proxy.example:8080',
    'http:///localhost:7890',
    'http://\\localhost:7890',
    'http://localhost:',
    'http://localhost:/',
    'http://[::1]:',
    'http://user:pass@localhost:',
    'http://localhost:7890 extra',
    'http://localhost:7890?x=1',
    'http://localhost:7890/#part',
    'http://[::1]:7890/path',
    'http://localhost:7890//',
    'http://:7890',
    'http://-invalid:7890',
    'http://localhost:99999',
    'http://localhost:0',
    'not-a-url'
  ])('rejects invalid proxy URL %s', (url) => {
    const config = new ProxyConfig()
    expect(config.isValidProxyUrl(url)).toBe(false)
  })

  it('uses only the proxy origin in Chromium rules and keeps credentials for the dispatcher', async () => {
    const config = new ProxyConfig()
    const url = 'http://user:pass@[::1]:7890/'
    config.initFromConfig(ProxyMode.CUSTOM, url)
    await config.whenReady()
    expect(electronMocks.setProxy).toHaveBeenCalledWith({ proxyRules: 'http://[::1]:7890' })
    expect(config.getProxyUrl()).toBe(url)
  })

  it('keeps custom mode in initFromConfig for localhost and IPv6 proxy URLs', () => {
    for (const url of ['http://localhost:7890', 'http://[::1]:7890']) {
      const config = new ProxyConfig()
      config.initFromConfig(ProxyMode.CUSTOM, url)
      expect(config.getProxyMode()).toBe(ProxyMode.CUSTOM)
      expect(config.getCustomProxyUrl()).toBe(url)
    }
  })
})
