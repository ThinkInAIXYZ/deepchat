import { describe, expect, it, vi } from 'vitest'
import { YoBrowserToolHandler } from '@/desktop/browser/YoBrowserToolHandler'

vi.mock('@shared/logger', () => ({
  default: {
    warn: vi.fn(),
    error: vi.fn()
  }
}))

describe('YoBrowserToolHandler', () => {
  const readyStatus = {
    initialized: true,
    page: {
      id: 'page-1',
      url: 'https://example.com',
      status: 'ready',
      createdAt: 1,
      updatedAt: 2
    },
    canGoBack: false,
    canGoForward: false,
    visible: true,
    loading: false
  }

  const createPresenter = () =>
    ({
      getBrowserStatus: vi.fn().mockResolvedValue(readyStatus),
      loadUrl: vi.fn().mockResolvedValue({ initialized: true }),
      getBrowserPage: vi.fn().mockResolvedValue({
        id: 'page-1',
        url: 'https://example.com',
        status: 'ready'
      }),
      sendCdpCommand: vi.fn().mockResolvedValue({ ok: true })
    }) as any

  it('exposes only the simplified YoBrowser tool names', () => {
    const handler = new YoBrowserToolHandler(createPresenter())

    const toolNames = handler.getToolDefinitions().map((tool) => tool.function.name)

    expect(toolNames).toEqual(['get_browser_status', 'load_url', 'cdp_send'])
  })

  it('cancels browser status resolution without dispatching a delayed CDP command', async () => {
    const presenter = createPresenter()
    const controller = new AbortController()
    let finishStatus!: (status: typeof readyStatus) => void
    presenter.getBrowserStatus.mockImplementationOnce(
      () =>
        new Promise<typeof readyStatus>((resolve) => {
          finishStatus = resolve
        })
    )
    const handler = new YoBrowserToolHandler(presenter)
    const command = handler.callTool(
      'cdp_send',
      { method: 'Runtime.evaluate' },
      'session-a',
      'run-a',
      undefined,
      controller.signal
    )

    controller.abort()
    await expect(command).rejects.toMatchObject({ name: 'AbortError' })
    finishStatus(readyStatus)
    await new Promise((resolve) => setTimeout(resolve, 0))

    expect(presenter.sendCdpCommand).not.toHaveBeenCalled()
  })
})
