import { createHash } from 'node:crypto'
import { EventEmitter } from 'node:events'
import { shell, webContents } from 'electron'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { OAuthService } from '@/provider/auth'
import { DEFAULT_PROVIDERS } from '@/provider/defaults'

vi.mock('@/provider/auth/chatgpt', () => ({ initializeGlobalChatGPTAuth: vi.fn() }))
vi.mock('@/provider/auth/xaiGrok', () => ({ initializeGlobalXaiGrokAuth: vi.fn() }))

describe('TokenDance key creation', () => {
  const preset = DEFAULT_PROVIDERS.find(({ id }) => id === 'tokendance')!
  const owner = Object.assign(new EventEmitter(), { isDestroyed: () => false })
  const save = vi.fn()
  const exchange = vi.fn<typeof fetch>()
  const loopback = global.fetch
  let service: OAuthService
  let provider = { ...preset }
  let opened: Promise<URL>

  beforeEach(() => {
    provider = { ...preset }
    save.mockReset()
    exchange.mockReset().mockResolvedValue(Response.json({ key: 'issued-test-key' }))
    vi.stubGlobal('fetch', exchange)
    vi.mocked(webContents.fromId).mockReturnValue(owner as unknown as Electron.WebContents)
    opened = new Promise((resolve) => {
      vi.spyOn(shell, 'openExternal').mockImplementation(async (url) => resolve(new URL(url)))
    })
    service = new OAuthService({ getProviderById: () => provider, setProviderById: save }, vi.fn())
  })

  afterEach(() => {
    service.cancelTokenDanceConnect(42)
    vi.restoreAllMocks()
    vi.mocked(webContents.fromId).mockReset()
    vi.unstubAllGlobals()
  })

  const callback = async () => new URL((await opened).searchParams.get('callback_url')!)

  it('binds the browser code to this attempt and saves only the issued API key', async () => {
    const result = service.connectTokenDance(42)
    const url = await opened
    expect(url.origin + url.pathname).toBe('https://tokendance.space/auth')
    expect(url.searchParams.get('key_name')).toBe('DeepChat')
    expect(url.searchParams.getAll('app_url')).toEqual(['https://deepchatai.cn'])
    expect(url.searchParams.get('code_challenge_method')).toBe('S256')
    expect(url.searchParams.has('code_verifier')).toBe(false)
    const redirect = await callback()
    expect(redirect.origin).toMatch(/^http:\/\/127\.0\.0\.1:\d+$/)
    expect(redirect.searchParams.get('state')).toBeTruthy()
    redirect.searchParams.set('code', 'single-use')
    expect((await loopback(redirect)).status).toBe(200)
    await expect(result).resolves.toBe(true)
    expect(exchange).toHaveBeenCalledOnce()
    expect(exchange).toHaveBeenCalledWith(
      'https://tokendance.space/portal/api/v1/auth/keys',
      expect.objectContaining({
        method: 'POST',
        redirect: 'error',
        headers: { 'Content-Type': 'application/json' }
      })
    )
    const body = JSON.parse(String(exchange.mock.calls[0][1]?.body))
    expect(body).toEqual({
      code: 'single-use',
      code_challenge_method: 'S256',
      code_verifier: expect.stringMatching(/^[\w-]{43}$/)
    })
    expect(createHash('sha256').update(body.code_verifier).digest('base64url')).toBe(
      url.searchParams.get('code_challenge')
    )
    expect(save).toHaveBeenCalledWith('tokendance', { ...preset, apiKey: 'issued-test-key' })
    expect(owner.listenerCount('destroyed')).toBe(0)
    expect(owner.listenerCount('did-start-navigation')).toBe(0)
  })

  it.each(['wrong state', 'refusal', 'duplicate code'])(
    'rejects %s before exchange',
    async (reason) => {
      const result = expect(service.connectTokenDance(42)).rejects.toThrow(
        /^TokenDance authorization failed$/
      )
      const redirect = await callback()
      redirect.searchParams.set('code', 'secret')
      if (reason === 'wrong state') redirect.searchParams.set('state', 'wrong')
      if (reason === 'refusal') redirect.searchParams.set('error', 'access_denied')
      if (reason === 'duplicate code') redirect.searchParams.append('code', 'second')
      expect((await loopback(redirect)).status).toBe(400)
      await result
      expect(exchange).not.toHaveBeenCalled()
      expect(save).not.toHaveBeenCalled()
    }
  )

  it.each(['cancel', 'destroy', 'reload'])('closes the listener on %s', async (reason) => {
    const result = service.connectTokenDance(42)
    const redirect = await callback()
    service.cancelTokenDanceConnect(43)
    await expect(service.connectTokenDance(43)).resolves.toBe(false)
    if (reason === 'cancel') service.cancelTokenDanceConnect(42)
    if (reason === 'destroy') owner.emit('destroyed')
    if (reason === 'reload')
      owner.emit('did-start-navigation', { isMainFrame: true, isSameDocument: false })
    await expect(result).resolves.toBe(false)
    await expect(loopback(redirect)).rejects.toThrow()
    expect(exchange).not.toHaveBeenCalled()
    expect(save).not.toHaveBeenCalled()
  })

  it('refuses a custom gateway without opening a browser', async () => {
    provider.baseUrl = 'https://example.invalid/v1'
    await expect(service.connectTokenDance(42)).rejects.toThrow('authorization failed')
    expect(shell.openExternal).not.toHaveBeenCalled()
    expect(save).not.toHaveBeenCalled()
  })

  it('does not create a key after an edit while the browser is open', async () => {
    const result = expect(service.connectTokenDance(42)).rejects.toThrow('authorization failed')
    const redirect = await callback()
    provider.apiKey = 'manual-key'
    redirect.searchParams.set('code', 'secret')
    await loopback(redirect)
    await result
    expect(exchange).not.toHaveBeenCalled()
    expect(save).not.toHaveBeenCalled()
  })

  it.each(['edit', 'cancel', 'empty key', '403'])(
    'discards an unsuccessful or stale exchange on %s',
    async (reason) => {
      exchange.mockImplementationOnce(async () => {
        if (reason === 'edit') provider.baseUrl = 'https://example.invalid/v1'
        if (reason === 'cancel') service.cancelTokenDanceConnect(42)
        if (reason === '403') return new Response('sensitive upstream text', { status: 403 })
        return Response.json({ key: reason === 'empty key' ? '  ' : 'stale-key' })
      })
      const result = service.connectTokenDance(42)
      const assertion =
        reason === 'cancel'
          ? expect(result).resolves.toBe(false)
          : expect(result).rejects.toThrow(/^TokenDance authorization failed$/)
      const redirect = await callback()
      redirect.searchParams.set('code', 'secret')
      await loopback(redirect)
      await assertion
      expect(exchange).toHaveBeenCalledOnce()
      expect(save).not.toHaveBeenCalled()
    }
  )
})
