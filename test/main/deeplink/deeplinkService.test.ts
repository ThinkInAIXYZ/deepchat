import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { DEEPLINK_EVENTS } from '@/events'
import { DEEPCHAT_EVENT_CHANNEL } from '@shared/contracts/channels'
import logger from '@shared/logger'
import { storeStartupDeepLink } from '@/lib/startupDeepLink'

const browserWindowFromIdMock = vi.hoisted(() => vi.fn())
const electronAppMock = vi.hoisted(() => ({
  setAsDefaultProtocolClient: vi.fn()
}))

const presenterMock = vi.hoisted(() => ({
  windowPresenter: {
    createSettingsWindow: vi.fn().mockResolvedValue(9),
    createAppWindow: vi.fn().mockResolvedValue(1),
    sendToWindow: vi.fn().mockReturnValue(true),
    sendSettingsNavigation: vi.fn().mockReturnValue(true),
    setPendingSettingsProviderInstall: vi.fn(),
    getAllWindows: vi.fn().mockReturnValue([]),
    getFocusedWindow: vi.fn().mockReturnValue(null)
  },
  providerSettings: {
    getProviderById: vi.fn()
  },
  mcpService: {
    isReady: vi.fn().mockReturnValue(true)
  },
  semanticNotifications: {
    occur: vi.fn(),
    recover: vi.fn()
  }
}))

vi.mock('electron', () => ({
  app: electronAppMock,
  BrowserWindow: {
    fromId: browserWindowFromIdMock
  }
}))

describe('DeeplinkService', () => {
  const createProviderInstallBase64 = (payload: Record<string, string>) =>
    Buffer.from(JSON.stringify(payload)).toString('base64')

  const createDeeplinkService = async () => {
    const { createDeeplinkActions } = await import('@/deeplink/actions')
    const { DeeplinkService } = await import('@/deeplink')
    const actions = createDeeplinkActions({
      window: presenterMock.windowPresenter as any,
      config: presenterMock.providerSettings as any,
      mcp: presenterMock.mcpService as any,
      notifications: presenterMock.semanticNotifications
    })
    return new DeeplinkService(actions.desktop, actions.mcp, actions.provider)
  }

  beforeEach(async () => {
    vi.restoreAllMocks()
    presenterMock.windowPresenter.createSettingsWindow.mockResolvedValue(9)
    presenterMock.windowPresenter.createAppWindow.mockResolvedValue(1)
    presenterMock.windowPresenter.sendToWindow.mockReturnValue(true)
    presenterMock.semanticNotifications.occur.mockReset()
    presenterMock.semanticNotifications.recover.mockReset()
    presenterMock.windowPresenter.sendSettingsNavigation.mockReturnValue(true)
    presenterMock.windowPresenter.setPendingSettingsProviderInstall.mockReset()
    presenterMock.windowPresenter.getAllWindows.mockReturnValue([])
    presenterMock.windowPresenter.getFocusedWindow.mockReturnValue(null)
    presenterMock.mcpService.isReady.mockReturnValue(true)
    presenterMock.providerSettings.getProviderById.mockImplementation((providerId: string) => {
      if (providerId === 'openai') {
        return {
          id: 'openai',
          name: 'OpenAI',
          apiType: 'openai',
          apiKey: '',
          baseUrl: 'https://api.openai.com/v1',
          enable: false
        }
      }

      return undefined
    })
  })

  afterEach(() => {
    vi.restoreAllMocks()
  })

  it('processes the startup deeplink only when the app reports first content loaded', async () => {
    const deeplinkService = await createDeeplinkService()
    const handleDeepLink = vi.spyOn(deeplinkService, 'handleDeepLink').mockResolvedValue()
    storeStartupDeepLink('deepchat://start?msg=hello')

    deeplinkService.init()

    expect(handleDeepLink).not.toHaveBeenCalled()

    deeplinkService.processStartupUrl()
    deeplinkService.processStartupUrl()

    expect(handleDeepLink).toHaveBeenCalledTimes(1)
    expect(handleDeepLink).toHaveBeenCalledWith('deepchat://start?msg=hello')
  })

  it('routes start deeplink to a chat window even when settings is focused', async () => {
    const deeplinkService = await createDeeplinkService()
    const chatWindow = {
      id: 1,
      isDestroyed: () => false,
      isMinimized: () => false,
      show: vi.fn(),
      focus: vi.fn(),
      webContents: {
        isLoadingMainFrame: () => false,
        once: vi.fn()
      }
    }
    const settingsWindow = {
      id: 99,
      isDestroyed: () => false
    }

    presenterMock.windowPresenter.getAllWindows.mockReturnValue([chatWindow as any])
    presenterMock.windowPresenter.getFocusedWindow.mockReturnValue(settingsWindow as any)
    browserWindowFromIdMock.mockReturnValue(chatWindow)

    await deeplinkService.handleDeepLink(
      'deepchat://start?msg=%E4%BD%A0%E5%A5%BD&model=deepseek-chat&system=Be%20concise&mentions=README.md,docs%2Fspec.md'
    )

    expect(chatWindow.show).toHaveBeenCalledTimes(1)
    expect(chatWindow.focus).toHaveBeenCalledTimes(1)
    expect(presenterMock.windowPresenter.sendToWindow).toHaveBeenCalledWith(
      1,
      DEEPLINK_EVENTS.START,
      {
        msg: '你好',
        modelId: 'deepseek-chat',
        systemPrompt: 'Be concise',
        mentions: ['README.md', 'docs/spec.md'],
        autoSend: false
      }
    )
  })

  it('routes no-slash start deeplinks to a chat window', async () => {
    const deeplinkService = await createDeeplinkService()
    const chatWindow = {
      id: 1,
      isDestroyed: () => false,
      isMinimized: () => false,
      show: vi.fn(),
      focus: vi.fn(),
      webContents: {
        isLoadingMainFrame: () => false,
        once: vi.fn()
      }
    }

    presenterMock.windowPresenter.getAllWindows.mockReturnValue([chatWindow as any])
    browserWindowFromIdMock.mockReturnValue(chatWindow)

    await deeplinkService.handleDeepLink('deepchat:start?msg=%E4%BD%A0%E5%A5%BD')

    expect(presenterMock.windowPresenter.sendToWindow).toHaveBeenCalledWith(
      1,
      DEEPLINK_EVENTS.START,
      expect.objectContaining({
        msg: '你好',
        autoSend: false
      })
    )
  })

  it('decodes the start parameters once, so a literal percent sign survives', async () => {
    const deeplinkService = await createDeeplinkService()
    const chatWindow = {
      id: 1,
      isDestroyed: () => false,
      isMinimized: () => false,
      show: vi.fn(),
      focus: vi.fn(),
      webContents: {
        isLoadingMainFrame: () => false,
        once: vi.fn()
      }
    }

    presenterMock.windowPresenter.getAllWindows.mockReturnValue([chatWindow as any])
    browserWindowFromIdMock.mockReturnValue(chatWindow)

    const link = (params: Record<string, string>) =>
      `deepchat://start?${new URLSearchParams(params).toString()}`
    const start = (msg: string, system = '', mentions = '') => ({
      msg,
      modelId: null,
      systemPrompt: system,
      mentions: mentions ? mentions.split(',') : [],
      autoSend: false
    })

    await deeplinkService.handleDeepLink(
      `deepchat://start?msg=${encodeURIComponent('Is 100% of 50 enough?')}`
    )
    await deeplinkService.handleDeepLink(
      `deepchat://start?msg=${encodeURIComponent('Type %41 literally')}&system=${encodeURIComponent('50% shorter')}&mentions=${encodeURIComponent('100%.md')}`
    )
    await deeplinkService.handleDeepLink(link({ msg: 'Unfinished 50%' }))

    const sent = presenterMock.windowPresenter.sendToWindow.mock.calls.map((call) => call[2])
    expect(sent).toEqual([
      start('Is 100% of 50 enough?'),
      start('Type %41 literally', '50% shorter', '100%.md'),
      start('Unfinished 50%')
    ])
  })

  it('sanitizes a start parameter that is cut to 1000 characters', async () => {
    const deeplinkService = await createDeeplinkService()
    const chatWindow = {
      id: 1,
      isDestroyed: () => false,
      isMinimized: () => false,
      show: vi.fn(),
      focus: vi.fn(),
      webContents: {
        isLoadingMainFrame: () => false,
        once: vi.fn()
      }
    }

    presenterMock.windowPresenter.getAllWindows.mockReturnValue([chatWindow as any])
    browserWindowFromIdMock.mockReturnValue(chatWindow)

    const system = `<b>javascript:x</b>${'a'.repeat(1200)}`
    await deeplinkService.handleDeepLink(
      `deepchat://start?msg=hi&system=${encodeURIComponent(system)}`
    )

    const sent = presenterMock.windowPresenter.sendToWindow.mock.calls.map((call) => call[2])
    expect(sent).toHaveLength(1)
    expect(sent[0].systemPrompt).not.toMatch(/[<>]|javascript\s*:/i)
    expect(sent[0].systemPrompt.length).toBeLessThanOrEqual(1000)
  })

  describe('start link event-handler filter', () => {
    const prepareChatWindow = async () => {
      const deeplinkService = await createDeeplinkService()
      const chatWindow = {
        id: 1,
        isDestroyed: () => false,
        isMinimized: () => false,
        show: vi.fn(),
        focus: vi.fn(),
        webContents: {
          isLoadingMainFrame: () => false,
          once: vi.fn()
        }
      }

      presenterMock.windowPresenter.getAllWindows.mockReturnValue([chatWindow as any])
      browserWindowFromIdMock.mockReturnValue(chatWindow)
      vi.spyOn(console, 'warn').mockImplementation(() => {})
      return deeplinkService
    }

    const link = (params: Record<string, string>) =>
      `deepchat://start?${new URLSearchParams(params).toString()}`

    const sentStarts = () =>
      presenterMock.windowPresenter.sendToWindow.mock.calls.map((call) => call[2])

    it.each([
      "Set one = 'x' in the config",
      "Check only = 'a' here",
      'Run it once = "now"',
      "Set online = 'true'",
      "The phone = 'x' is off",
      "button = '1'",
      'option = true',
      'json = {}'
    ])('keeps ordinary text in the message: %s', async (msg) => {
      const deeplinkService = await prepareChatWindow()

      await deeplinkService.handleDeepLink(link({ msg }))

      expect(sentStarts()).toEqual([expect.objectContaining({ msg })])
    })

    it.each([
      'onclick="alert(1)"',
      "<img src=x onerror = 'alert(1)'>",
      '<svg/onload="alert(1)">',
      'ONCLICK="alert(1)"',
      'data-onclick="alert(1)"'
    ])('still rejects a quoted inline event handler in the message: %s', async (msg) => {
      const deeplinkService = await prepareChatWindow()

      await deeplinkService.handleDeepLink(link({ msg }))

      expect(sentStarts()).toEqual([])
    })

    it('keeps ordinary text inside an antArtifact block', async () => {
      const deeplinkService = await prepareChatWindow()
      const msg = "<antArtifact type=\"text/markdown\">Set one = 'x' and only = 'y'</antArtifact>"

      await deeplinkService.handleDeepLink(link({ msg }))

      expect(sentStarts()).toEqual([expect.objectContaining({ msg })])
    })

    it.each(['<div onclick=alert(1)>x</div>', '<img src=x onerror = foo>'])(
      'still rejects an inline event handler inside an antArtifact block: %s',
      async (artifact) => {
        const deeplinkService = await prepareChatWindow()
        const msg = `<antArtifact type="text/html">${artifact}</antArtifact>`

        await deeplinkService.handleDeepLink(link({ msg }))

        expect(sentStarts()).toEqual([])
      }
    )

    it('keeps ordinary words in the system prompt, model and mentions', async () => {
      const deeplinkService = await prepareChatWindow()

      await deeplinkService.handleDeepLink(
        link({
          msg: 'hi',
          system: 'Set one = x and only = y',
          model: 'phone = x',
          mentions: 'one = x.md,online = y.md'
        })
      )

      expect(sentStarts()).toEqual([
        expect.objectContaining({
          msg: 'hi',
          modelId: 'phone = x',
          systemPrompt: 'Set one = x and only = y',
          mentions: ['one = x.md', 'online = y.md']
        })
      ])
    })

    it('still strips inline event handlers from the system prompt', async () => {
      const deeplinkService = await prepareChatWindow()

      await deeplinkService.handleDeepLink(
        link({ msg: 'hi', system: 'Be nice onclick=alert(1) onmouseover = x <img onload=x>' })
      )

      const sent = sentStarts()
      expect(sent).toHaveLength(1)
      expect(sent[0].systemPrompt).not.toMatch(/\bon(?:click|mouseover|load)\s*=/i)
      expect(sent[0].systemPrompt).toContain('alert(1)')
    })
  })

  it('opens MCP imports in global settings with the server configuration', async () => {
    const deeplinkService = await createDeeplinkService()
    const payload = {
      mcpServers: {
        demo: {
          enabled: true,
          command: 'npx',
          args: ['-y', '@modelcontextprotocol/server-filesystem']
        }
      }
    }
    const url = `deepchat://mcp/install?code=${Buffer.from(JSON.stringify(payload)).toString('base64')}`

    await deeplinkService.handleDeepLink(url)

    expect(presenterMock.windowPresenter.createSettingsWindow).toHaveBeenCalledWith({
      routeName: 'settings-mcp'
    })
    expect(presenterMock.windowPresenter.sendToWindow).toHaveBeenCalledWith(
      9,
      DEEPLINK_EVENTS.MCP_INSTALL,
      {
        mcpConfig: JSON.stringify({
          mcpServers: {
            demo: {
              env: {},
              descriptions: 'demo MCP Service',
              icons: '🔌',
              enabled: false,
              disable: false,
              args: ['-y', '@modelcontextprotocol/server-filesystem'],
              type: 'stdio',
              command: 'npx',
              baseUrl: ''
            }
          }
        })
      }
    )
  })

  it.each([
    ['http', 'headers'],
    ['sse', 'customHeaders']
  ])('opens %s MCP imports with their address and %s', async (type, headersKey) => {
    const info = vi.spyOn(logger, 'info')
    const deeplinkService = await createDeeplinkService()
    const url = 'https://mcp.example.com/mcp'
    const headers = { Authorization: 'Bearer secret-value' }
    const payload = { mcpServers: { demo: { type, url, [headersKey]: headers } } }
    const code = encodeURIComponent(Buffer.from(JSON.stringify(payload)).toString('base64'))

    await deeplinkService.handleDeepLink(`deepchat://mcp/install?code=${code}`)

    const [, , message] = presenterMock.windowPresenter.sendToWindow.mock.calls[0]
    expect(JSON.parse(message.mcpConfig).mcpServers.demo).toMatchObject({
      type,
      baseUrl: url,
      command: '',
      customHeaders: headers
    })
    expect(JSON.stringify(info.mock.calls)).not.toContain('secret-value')
  })

  it('opens MCP imports whose code has an unescaped plus sign', async () => {
    const deeplinkService = await createDeeplinkService()
    const payload = { mcpServers: { demo: { command: 'npx', descriptions: '本地文件工具' } } }
    const code = Buffer.from(JSON.stringify(payload)).toString('base64')
    expect(code).toContain('+')

    await deeplinkService.handleDeepLink(`deepchat://mcp/install?code=${code}`)

    const [, , message] = presenterMock.windowPresenter.sendToWindow.mock.calls[0]
    expect(JSON.parse(message.mcpConfig).mcpServers.demo.descriptions).toBe('本地文件工具')
  })

  it('opens provider imports whose data has an escaped space', async () => {
    const deeplinkService = await createDeeplinkService()
    const payload = {
      name: 'Proxy',
      type: 'openai-completions',
      baseUrl: 'https://proxy.example.com/v1',
      apiKey: 'sk-import-1234'
    }
    const data = Buffer.from(JSON.stringify(payload)).toString('base64')

    await deeplinkService.handleDeepLink(
      `deepchat://provider/install?v=1&data=${data.slice(0, 20)}%20${data.slice(20)}`
    )

    expect(presenterMock.windowPresenter.setPendingSettingsProviderInstall).toHaveBeenCalledWith(
      expect.objectContaining({ kind: 'custom', name: payload.name })
    )
  })

  it('stores no-slash MCP install deeplinks until MCP is ready', async () => {
    const deeplinkService = await createDeeplinkService()
    const handleDeepLink = vi.spyOn(deeplinkService, 'handleDeepLink')
    const payload = {
      mcpServers: {
        demo: {
          command: 'npx',
          args: ['-y', '@modelcontextprotocol/server-filesystem']
        }
      }
    }
    const url = `deepchat:mcp/install?code=${Buffer.from(JSON.stringify(payload)).toString('base64')}`
    presenterMock.mcpService.isReady.mockReturnValue(false)

    await deeplinkService.handleDeepLink(url)

    expect((deeplinkService as any).pendingMcpInstallUrl).toBe(url)
    expect(presenterMock.windowPresenter.createSettingsWindow).not.toHaveBeenCalled()

    presenterMock.mcpService.isReady.mockReturnValue(true)
    deeplinkService.processPendingMcpInstall()

    expect(handleDeepLink).toHaveBeenNthCalledWith(2, url)
    expect((deeplinkService as any).pendingMcpInstallUrl).toBeNull()
  })

  it('routes built-in provider imports to settings and stores the preview for replay', async () => {
    const deeplinkService = await createDeeplinkService()
    const payload = {
      id: 'openai',
      baseUrl: 'https://proxy.example.com/v1',
      apiKey: 'sk-import-1234'
    }
    const url = `deepchat://provider/install?v=1&data=${Buffer.from(JSON.stringify(payload)).toString('base64')}`

    await deeplinkService.handleDeepLink(url)

    expect(presenterMock.windowPresenter.createSettingsWindow).toHaveBeenCalledTimes(1)
    expect(presenterMock.windowPresenter.setPendingSettingsProviderInstall).toHaveBeenCalledWith(
      expect.objectContaining({
        kind: 'builtin',
        id: 'openai',
        baseUrl: 'https://proxy.example.com/v1',
        apiKey: 'sk-import-1234',
        iconModelId: 'openai',
        willOverwrite: true
      })
    )
    expect(presenterMock.windowPresenter.sendSettingsNavigation).toHaveBeenCalledWith(9, {
      routeName: 'settings-provider'
    })
    expect(presenterMock.windowPresenter.sendToWindow).toHaveBeenCalledWith(
      9,
      DEEPCHAT_EVENT_CHANNEL,
      expect.objectContaining({
        name: 'settings.providerInstallRequested'
      })
    )
  })

  it('opens provider imports whose data has an unescaped plus sign', async () => {
    const deeplinkService = await createDeeplinkService()
    const payload = {
      name: '硅基流动',
      type: 'openai-completions',
      baseUrl: 'https://proxy.example.com/v1',
      apiKey: 'sk-import-1234'
    }
    const data = Buffer.from(JSON.stringify(payload)).toString('base64')
    expect(data).toContain('+')

    await deeplinkService.handleDeepLink(`deepchat://provider/install?v=1&data=${data}`)

    expect(presenterMock.windowPresenter.setPendingSettingsProviderInstall).toHaveBeenCalledWith(
      expect.objectContaining({ kind: 'custom', name: payload.name })
    )
  })

  it('routes custom provider imports to settings and stores the preview for replay', async () => {
    const deeplinkService = await createDeeplinkService()
    const payload = {
      name: 'My Proxy',
      type: 'openai-completions',
      baseUrl: 'https://custom.example.com/v1',
      apiKey: 'sk-custom-5678'
    }
    const url = `deepchat://provider/install?v=1&data=${Buffer.from(JSON.stringify(payload)).toString('base64')}`

    await deeplinkService.handleDeepLink(url)

    expect(presenterMock.windowPresenter.setPendingSettingsProviderInstall).toHaveBeenCalledWith(
      expect.objectContaining({
        kind: 'custom',
        name: 'My Proxy',
        type: 'openai-completions',
        baseUrl: 'https://custom.example.com/v1',
        apiKey: 'sk-custom-5678',
        iconModelId: 'openai-completions'
      })
    )
    expect(presenterMock.windowPresenter.sendSettingsNavigation).toHaveBeenCalledWith(9, {
      routeName: 'settings-provider'
    })
    expect(presenterMock.windowPresenter.sendToWindow).toHaveBeenCalledWith(
      9,
      DEEPCHAT_EVENT_CHANNEL,
      expect.objectContaining({
        name: 'settings.providerInstallRequested'
      })
    )
  })

  it('routes no-slash provider imports to settings and stores the preview for replay', async () => {
    const deeplinkService = await createDeeplinkService()
    const payload = {
      name: 'My Proxy',
      type: 'openai-completions',
      baseUrl: 'https://custom.example.com/v1',
      apiKey: 'sk-custom-5678'
    }
    const url = `deepchat:provider/install?v=1&data=${Buffer.from(JSON.stringify(payload)).toString('base64')}`

    await deeplinkService.handleDeepLink(url)

    expect(presenterMock.windowPresenter.setPendingSettingsProviderInstall).toHaveBeenCalledWith(
      expect.objectContaining({
        kind: 'custom',
        name: 'My Proxy',
        type: 'openai-completions'
      })
    )
    expect(presenterMock.windowPresenter.sendSettingsNavigation).toHaveBeenCalledWith(9, {
      routeName: 'settings-provider'
    })
    expect(presenterMock.windowPresenter.sendToWindow).toHaveBeenCalledWith(
      9,
      DEEPCHAT_EVENT_CHANNEL,
      expect.objectContaining({
        name: 'settings.providerInstallRequested'
      })
    )
  })

  it('classifies invalid provider payloads without forwarding exception copy', async () => {
    const deeplinkService = await createDeeplinkService()
    const payload = {
      id: 'openai',
      type: 'openai-completions',
      name: 'invalid',
      baseUrl: 'https://invalid.example.com/v1',
      apiKey: 'sk-invalid'
    }
    const url = `deepchat://provider/install?v=1&data=${Buffer.from(JSON.stringify(payload)).toString('base64')}`

    await deeplinkService.handleDeepLink(url)

    expect(presenterMock.windowPresenter.createSettingsWindow).not.toHaveBeenCalled()
    expect(presenterMock.semanticNotifications.occur).toHaveBeenCalledWith({
      code: 'providerDeeplink.failed',
      reason: 'invalid-payload'
    })
  })

  it('classifies unsupported provider deeplink versions', async () => {
    const deeplinkService = await createDeeplinkService()

    await deeplinkService.handleDeepLink('deepchat://provider/install?v=2&data=ignored')

    expect(presenterMock.semanticNotifications.occur).toHaveBeenCalledWith({
      code: 'providerDeeplink.failed',
      reason: 'unsupported-version'
    })
  })

  it('classifies provider ids that are absent from the catalog', async () => {
    const deeplinkService = await createDeeplinkService()
    const consoleError = vi.spyOn(console, 'error').mockImplementation(() => undefined)
    const data = createProviderInstallBase64({
      id: 'missing-provider',
      baseUrl: 'https://proxy.example.com/v1',
      apiKey: 'sk1'
    })

    await deeplinkService.handleDeepLink(`deepchat://provider/install?v=1&data=${data}`)

    expect(presenterMock.semanticNotifications.occur).toHaveBeenCalledWith({
      code: 'providerDeeplink.failed',
      reason: 'provider-not-found'
    })
    expect(consoleError).toHaveBeenCalledWith('Rejected provider install deeplink:', {
      reason: 'provider-not-found'
    })
    expect(JSON.stringify(consoleError.mock.calls)).not.toContain('missing-provider')
  })

  it('classifies provider kinds that cannot be imported', async () => {
    const deeplinkService = await createDeeplinkService()
    const data = createProviderInstallBase64({
      name: 'ACP',
      type: 'acp',
      baseUrl: '',
      apiKey: ''
    })

    await deeplinkService.handleDeepLink(`deepchat://provider/install?v=1&data=${data}`)

    expect(presenterMock.semanticNotifications.occur).toHaveBeenCalledWith({
      code: 'providerDeeplink.failed',
      reason: 'unsupported-provider'
    })
  })

  it('classifies a missing settings target separately from payload failures', async () => {
    const deeplinkService = await createDeeplinkService()
    presenterMock.windowPresenter.createSettingsWindow.mockResolvedValue(null)
    const data = createProviderInstallBase64({
      id: 'openai',
      baseUrl: 'https://proxy.example.com/v1',
      apiKey: 'sk1'
    })

    await deeplinkService.handleDeepLink(`deepchat://provider/install?v=1&data=${data}`)

    expect(presenterMock.semanticNotifications.occur).toHaveBeenCalledWith({
      code: 'providerDeeplink.failed',
      reason: 'settings-unavailable'
    })
  })

  it('classifies an unexpected settings failure separately from payload failures', async () => {
    const deeplinkService = await createDeeplinkService()
    presenterMock.windowPresenter.createSettingsWindow.mockRejectedValue(
      new Error('window creation failed')
    )
    const data = createProviderInstallBase64({
      id: 'openai',
      baseUrl: 'https://proxy.example.com/v1',
      apiKey: 'sk1'
    })

    await deeplinkService.handleDeepLink(`deepchat://provider/install?v=1&data=${data}`)

    expect(presenterMock.semanticNotifications.occur).toHaveBeenCalledWith({
      code: 'providerDeeplink.failed',
      reason: 'settings-unavailable'
    })
  })

  it('rejects provider payloads with missing base64 padding', async () => {
    const deeplinkService = await createDeeplinkService()
    const validBase64 = createProviderInstallBase64({
      id: 'openai',
      baseUrl: 'https://proxy.example.com/v1',
      apiKey: 'sk1'
    })
    const missingPadding = validBase64.replace(/=+$/, '')

    expect(() => (deeplinkService as any).parseProviderInstallPayload(missingPadding)).toThrow(
      'Invalid base64 payload.'
    )
  })

  it('rejects provider payloads with invalid base64 characters', async () => {
    const deeplinkService = await createDeeplinkService()
    const validBase64 = createProviderInstallBase64({
      id: 'openai',
      baseUrl: 'https://proxy.example.com/v1',
      apiKey: 'sk1'
    })
    const invalidCharacters = `${validBase64.slice(0, -2)}@#`

    expect(() => (deeplinkService as any).parseProviderInstallPayload(invalidCharacters)).toThrow(
      'Invalid base64 payload.'
    )
  })

  it('rejects truncated provider base64 payloads before JSON parsing', async () => {
    const deeplinkService = await createDeeplinkService()
    const validBase64 = createProviderInstallBase64({
      id: 'openai',
      baseUrl: 'https://proxy.example.com/v1',
      apiKey: 'sk1'
    })
    const truncatedPayload = validBase64.slice(0, -3)

    expect(() => (deeplinkService as any).parseProviderInstallPayload(truncatedPayload)).toThrow(
      'Invalid base64 payload.'
    )
  })

  it('redacts sensitive provider deeplink values in logs', async () => {
    const deeplinkService = await createDeeplinkService()
    const payload = {
      id: 'openai',
      baseUrl: 'https://proxy.example.com/v1',
      apiKey: 'sk-secret-value'
    }
    const rawData = Buffer.from(JSON.stringify(payload)).toString('base64')
    const url = `deepchat:provider/install?v=1&data=${rawData}`
    const loggerInfoMock = vi.mocked(logger.info)

    await deeplinkService.handleDeepLink(url)

    expect(loggerInfoMock).toHaveBeenCalledWith(
      'Received DeepLink:',
      'deepchat:provider/install?v=1&data=%5BREDACTED%5D'
    )
    expect(loggerInfoMock).toHaveBeenCalledWith(
      'Processing provider/install command, parameters:',
      {
        v: '1',
        data: '[REDACTED]'
      }
    )
    const serializedLogs = loggerInfoMock.mock.calls
      .flatMap((call) =>
        call.map((value) => (typeof value === 'string' ? value : JSON.stringify(value)))
      )
      .join(' ')
    expect(serializedLogs).not.toContain(rawData)
    expect(serializedLogs).not.toContain('sk-secret-value')
  })
})
