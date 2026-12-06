import { EventEmitter } from 'events'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { BrowserTab } from '@/desktop/browser/BrowserTab'
import { CDPManager } from '@/desktop/browser/CDPManager'
import { BrowserPageStatus } from '@shared/types/browser'

class MockWebContents extends EventEmitter {
  url = 'about:blank'
  title = ''
  destroyed = false
  loading = false
  pendingLoad: {
    resolve: () => void
    reject: (error: Error) => void
  } | null = null
  debugger = Object.assign(new EventEmitter(), {
    isAttached: vi.fn(() => false),
    detach: vi.fn(),
    attach: vi.fn(),
    sendCommand: vi.fn(async () => ({}))
  })
  session = {}
  navigationHistory = {
    canGoBack: vi.fn(() => false),
    canGoForward: vi.fn(() => false)
  }
  loadURL = vi.fn((url: string) => {
    this.url = url
    this.loading = true
    this.emit('did-start-loading')

    return new Promise<void>((resolve, reject) => {
      this.pendingLoad = { resolve, reject }
    })
  })
  isLoading = vi.fn(() => this.loading)
  reload = vi.fn()
  goBack = vi.fn()
  goForward = vi.fn()
  sendInputEvent = vi.fn()

  getURL() {
    return this.url
  }

  getTitle() {
    return this.title
  }

  isDestroyed() {
    return this.destroyed
  }

  emitDomReady() {
    this.emit('dom-ready')
  }

  emitStartNavigation(
    url: string,
    options?: {
      isSameDocument?: boolean
      isMainFrame?: boolean
    }
  ) {
    this.url = url
    this.emit('did-start-navigation', {
      url,
      isSameDocument: options?.isSameDocument ?? false,
      isMainFrame: options?.isMainFrame ?? true
    })
  }

  emitInPageNavigation(
    url: string,
    options?: {
      isMainFrame?: boolean
    }
  ) {
    this.url = url
    this.emit('did-navigate-in-page', {}, url, options?.isMainFrame ?? true)
  }

  finishLoad() {
    this.emitDomReady()
    this.loading = false
    this.emit('did-finish-load')
    this.emit('did-stop-loading')
    this.pendingLoad?.resolve()
    this.pendingLoad = null
  }
}

describe('BrowserTab', () => {
  beforeEach(() => {
    vi.useFakeTimers()
  })

  afterEach(() => {
    vi.useRealTimers()
  })

  const createTab = () => {
    const webContents = new MockWebContents()
    const cdpManager = {
      createSession: vi.fn(async () => undefined),
      getDOM: vi.fn(async () => '<html></html>'),
      evaluateScript: vi.fn(async () => 1)
    }
    const screenshotManager = {
      captureScreenshot: vi.fn(async () => 'image-data')
    }
    const tab = new BrowserTab(webContents as any, cdpManager as any, screenshotManager as any)

    return {
      tab,
      webContents,
      cdpManager,
      screenshotManager
    }
  }

  const makePageInteractive = async (
    tab: BrowserTab,
    webContents: MockWebContents,
    url: string = 'https://example.com'
  ) => {
    const navigationPromise = tab.navigateUntilDomReady(url)
    await Promise.resolve()
    webContents.emitDomReady()
    await navigationPromise
    webContents.finishLoad()
  }

  it('waits up to 2 seconds for tooling actions while the page is loading', async () => {
    const { tab, webContents, screenshotManager } = createTab()

    const navigationPromise = tab.navigateUntilDomReady('https://example.com')
    await Promise.resolve()

    const commandPromise = tab.sendCdpCommand('Runtime.evaluate')
    const screenshotPromise = tab.takeScreenshot()
    const domPromise = tab.extractDOM()
    const evaluatePromise = tab.evaluateScript('1 + 1')

    await Promise.resolve()
    expect(webContents.debugger.sendCommand).not.toHaveBeenCalled()
    expect(screenshotManager.captureScreenshot).not.toHaveBeenCalled()

    webContents.emitDomReady()
    await expect(commandPromise).resolves.toEqual({})
    await expect(screenshotPromise).resolves.toBe('image-data')
    await expect(domPromise).resolves.toBe('<html></html>')
    await expect(evaluatePromise).resolves.toBe(1)
    await navigationPromise
    webContents.finishLoad()
  })

  it('cancels readiness waits without leaking listeners or dispatching after dom-ready', async () => {
    const { tab, webContents, cdpManager } = createTab()
    await makePageInteractive(tab, webContents)
    webContents.emitStartNavigation('https://example.com/next')
    const initialListeners = webContents.listenerCount('dom-ready')
    const controller = new AbortController()
    const beforeDispatch = vi.fn()
    const command = tab.sendCdpCommand(
      'Runtime.evaluate',
      undefined,
      beforeDispatch,
      undefined,
      controller.signal
    )

    controller.abort()
    await expect(command).rejects.toMatchObject({ name: 'AbortError' })
    expect(webContents.listenerCount('dom-ready')).toBe(initialListeners)
    await vi.advanceTimersByTimeAsync(2000)
    webContents.emitDomReady()
    await vi.advanceTimersByTimeAsync(0)

    expect(beforeDispatch).not.toHaveBeenCalled()
    expect(cdpManager.createSession).not.toHaveBeenCalled()
    expect(cdpManager.evaluateScript).not.toHaveBeenCalled()
    expect(webContents.debugger.sendCommand).not.toHaveBeenCalled()
  })

  it('allows exploration after timeout when the renderer probe finds a live document', async () => {
    const { tab, webContents, cdpManager } = createTab()

    webContents.debugger.sendCommand.mockImplementation(async (method: string, params?: any) => {
      if (method === 'Page.navigate') {
        if (typeof params?.url === 'string') {
          webContents.url = params.url
        }
        return { frameId: 'frame-1', loaderId: 'loader-1' }
      }
      return {}
    })

    await expect(
      tab.sendCdpCommand('Page.navigate', { url: 'https://example.com/probe' })
    ).resolves.toEqual({ frameId: 'frame-1', loaderId: 'loader-1' })

    cdpManager.evaluateScript.mockResolvedValueOnce({
      readyState: 'complete',
      hasBody: true,
      href: 'https://example.com/probe'
    })

    const commandPromise = tab.sendCdpCommand('Runtime.evaluate')
    await vi.advanceTimersByTimeAsync(2000)

    await expect(commandPromise).resolves.toEqual({})
    expect(tab.status).toBe(BrowserPageStatus.Loading)
    expect(cdpManager.evaluateScript).toHaveBeenCalledWith(
      webContents.debugger,
      expect.stringContaining('document.readyState')
    )
    expect(webContents.debugger.sendCommand).toHaveBeenLastCalledWith('Runtime.evaluate', {})
  })

  it('does not treat body-less documents as interactive during the renderer probe', async () => {
    const { tab, webContents, cdpManager } = createTab()

    webContents.debugger.sendCommand.mockImplementation(async (method: string, params?: any) => {
      if (method === 'Page.navigate') {
        if (typeof params?.url === 'string') {
          webContents.url = params.url
        }
        return { frameId: 'frame-1', loaderId: 'loader-1' }
      }
      return {}
    })

    await expect(
      tab.sendCdpCommand('Page.navigate', { url: 'https://example.com/bodyless-probe' })
    ).resolves.toEqual({ frameId: 'frame-1', loaderId: 'loader-1' })

    cdpManager.evaluateScript.mockResolvedValueOnce({
      readyState: 'complete',
      hasBody: false,
      href: 'https://example.com/bodyless-probe'
    })

    const commandPromise = tab.sendCdpCommand('Runtime.evaluate')
    const rejection = expect(commandPromise).rejects.toThrow(
      'YoBrowser page is not ready to send CDP command Runtime.evaluate. Retry this request. url=https://example.com/bodyless-probe status=loading'
    )
    await vi.advanceTimersByTimeAsync(2000)

    await rejection
    expect(webContents.debugger.sendCommand).toHaveBeenCalledTimes(1)
  })

  it('times out hung CDP commands instead of stalling indefinitely', async () => {
    const { tab, webContents } = createTab()
    await makePageInteractive(tab, webContents)

    let rejectLate!: (error: Error) => void
    webContents.debugger.sendCommand.mockImplementationOnce(
      () =>
        new Promise((_resolve, reject) => {
          rejectLate = reject
        })
    )

    const commandPromise = tab.sendCdpCommand('Page.captureScreenshot')
    const expectation = expect(commandPromise).rejects.toThrow(
      'Timed out waiting for CDP command Page.captureScreenshot after 30000ms. The page compositor may be paused by a hidden view or an unhandled modal dialog.'
    )

    await vi.advanceTimersByTimeAsync(30000)
    await expectation

    rejectLate(new Error('late rejection after timeout'))
    await vi.advanceTimersByTimeAsync(0)
  })

  it('blocks CDP commands while a JavaScript dialog is open and recovers via Page.handleJavaScriptDialog', async () => {
    const { tab, webContents } = createTab()
    await makePageInteractive(tab, webContents)

    await tab.sendCdpCommand('Runtime.evaluate', { expression: '1' })
    webContents.debugger.sendCommand.mockClear()

    webContents.debugger.emit('message', {}, 'Page.javascriptDialogOpening', {
      type: 'alert',
      message: '로그인 결과를 확인하세요.'
    })

    await expect(tab.sendCdpCommand('Page.captureScreenshot')).rejects.toThrow(
      'Cannot run CDP command Page.captureScreenshot while a JavaScript alert dialog is open ("로그인 결과를 확인하세요."). Handle it first with Page.handleJavaScriptDialog.'
    )
    expect(webContents.debugger.sendCommand).not.toHaveBeenCalled()

    await expect(
      tab.sendCdpCommand('Page.handleJavaScriptDialog', { accept: true })
    ).resolves.toEqual({})
    expect(webContents.debugger.sendCommand).toHaveBeenCalledWith('Page.handleJavaScriptDialog', {
      accept: true
    })

    await expect(tab.sendCdpCommand('Page.captureScreenshot')).resolves.toEqual({})
  })

  it('surfaces open JavaScript dialogs when an in-flight CDP command times out', async () => {
    const { tab, webContents } = createTab()
    await makePageInteractive(tab, webContents)

    webContents.debugger.sendCommand.mockImplementationOnce(() => new Promise(() => undefined))

    let dispatched = false
    const commandPromise = tab.sendCdpCommand(
      'Runtime.evaluate',
      {
        expression: 'confirm("저장하시겠습니까?")'
      },
      undefined,
      () => {
        dispatched = true
        webContents.debugger.emit('message', {}, 'Page.javascriptDialogOpening', {
          type: 'confirm',
          message: '저장하시겠습니까?'
        })
      }
    )

    const expectation = expect(commandPromise).rejects.toThrow(
      'Timed out waiting for CDP command Runtime.evaluate after 30000ms because a JavaScript confirm dialog is open ("저장하시겠습니까?"). Handle it first with Page.handleJavaScriptDialog.'
    )
    await vi.advanceTimersByTimeAsync(30000)
    expect(dispatched).toBe(true)
    await expectation
  })

  it('re-attaches debugger session after external detach and cleans up listeners on destroy', async () => {
    const { tab, webContents, cdpManager } = createTab()
    await makePageInteractive(tab, webContents)

    await tab.sendCdpCommand('Runtime.evaluate')
    expect(cdpManager.createSession).toHaveBeenCalledTimes(1)
    expect(webContents.debugger.listenerCount('message')).toBe(1)
    expect(webContents.debugger.listenerCount('detach')).toBe(1)

    webContents.debugger.emit('detach', {}, 'target_closed')
    await tab.sendCdpCommand('Runtime.evaluate')
    expect(cdpManager.createSession).toHaveBeenCalledTimes(2)

    tab.destroy()
    expect(webContents.debugger.listenerCount('message')).toBe(0)
    expect(webContents.debugger.listenerCount('detach')).toBe(0)
  })

  it('times out when CDP session setup stalls during command dispatch', async () => {
    const webContents = new MockWebContents()
    let attached = false
    webContents.debugger.isAttached.mockImplementation(() => attached)
    webContents.debugger.attach.mockImplementation(() => {
      attached = true
    })
    webContents.debugger.sendCommand.mockImplementation((method: string) => {
      if (method === 'Page.enable') {
        return new Promise(() => undefined)
      }
      return Promise.resolve({})
    })

    const screenshotManager = {
      captureScreenshot: vi.fn(async () => 'image-data')
    }
    const tab = new BrowserTab(webContents as any, new CDPManager(), screenshotManager as any)
    await makePageInteractive(tab, webContents)

    const beforeDispatch = vi.fn()
    const onDispatched = vi.fn()
    const commandPromise = tab.sendCdpCommand(
      'Page.captureScreenshot',
      undefined,
      beforeDispatch,
      onDispatched,
      undefined,
      20
    )

    const expectation = expect(commandPromise).rejects.toThrow(
      'Timed out waiting for CDP command Page.captureScreenshot after 20ms. The page compositor may be paused by a hidden view or an unhandled modal dialog.'
    )

    await vi.advanceTimersByTimeAsync(20)
    await expectation
    expect(beforeDispatch).not.toHaveBeenCalled()
    expect(onDispatched).not.toHaveBeenCalled()
    expect(webContents.debugger.sendCommand).toHaveBeenCalledWith('Page.enable')
    expect(webContents.debugger.sendCommand).not.toHaveBeenCalledWith(
      'Page.captureScreenshot',
      expect.anything()
    )
  })

  it('times out when CDP session setup stalls during the readiness probe', async () => {
    const webContents = new MockWebContents()
    let attached = false
    webContents.debugger.isAttached.mockImplementation(() => attached)
    webContents.debugger.attach.mockImplementation(() => {
      attached = true
    })
    webContents.debugger.sendCommand.mockImplementation((method: string) => {
      if (method === 'Page.enable') {
        return new Promise(() => undefined)
      }
      return Promise.resolve({})
    })

    const screenshotManager = {
      captureScreenshot: vi.fn(async () => 'image-data')
    }
    const tab = new BrowserTab(webContents as any, new CDPManager(), screenshotManager as any)
    webContents.emitStartNavigation('https://example.com/slow-setup')

    const commandPromise = tab.sendCdpCommand('Page.captureScreenshot')
    const expectation = expect(commandPromise).rejects.toMatchObject({
      name: 'YoBrowserNotReadyError'
    })

    await vi.advanceTimersByTimeAsync(2000)
    await vi.advanceTimersByTimeAsync(2000)
    await expectation
    expect(webContents.debugger.sendCommand).toHaveBeenCalledWith('Page.enable')
  })

  it('preserves JavaScript dialog errors when a dialog opens during the readiness probe', async () => {
    const { tab, webContents, cdpManager } = createTab()

    webContents.debugger.sendCommand.mockImplementation(async (method: string, params?: any) => {
      if (method === 'Page.navigate') {
        if (typeof params?.url === 'string') {
          webContents.url = params.url
        }
        return { frameId: 'frame-1', loaderId: 'loader-1' }
      }
      return {}
    })

    await expect(
      tab.sendCdpCommand('Page.navigate', { url: 'https://example.com/dialog-probe' })
    ).resolves.toEqual({ frameId: 'frame-1', loaderId: 'loader-1' })

    cdpManager.evaluateScript.mockImplementationOnce(() => {
      webContents.debugger.emit('message', {}, 'Page.javascriptDialogOpening', {
        type: 'alert',
        message: '인증서를 선택하세요.'
      })
      return new Promise(() => undefined)
    })

    const commandPromise = tab.sendCdpCommand('Page.captureScreenshot')
    const expectation = expect(commandPromise).rejects.toThrow(
      'Timed out waiting for CDP command Page.captureScreenshot after 2000ms because a JavaScript alert dialog is open ("인증서를 선택하세요."). Handle it first with Page.handleJavaScriptDialog.'
    )

    await vi.advanceTimersByTimeAsync(2000)
    await vi.advanceTimersByTimeAsync(2000)
    await expectation

    await expect(
      tab.sendCdpCommand('Page.handleJavaScriptDialog', { accept: true })
    ).resolves.toEqual({})
  })

  it('waits for the same in-flight CDP session setup on retries instead of dispatching early', async () => {
    const webContents = new MockWebContents()
    let attached = false
    let resolvePageEnable!: (value: Record<string, unknown>) => void
    const dispatchedMethods: string[] = []

    webContents.debugger.isAttached.mockImplementation(() => attached)
    webContents.debugger.attach.mockImplementation(() => {
      attached = true
    })
    webContents.debugger.detach.mockImplementation(() => {
      attached = false
      webContents.debugger.emit('detach', {}, 'target closed')
    })
    webContents.debugger.sendCommand.mockImplementation((method: string) => {
      dispatchedMethods.push(method)
      if (method === 'Page.enable') {
        return new Promise((resolve) => {
          resolvePageEnable = resolve
        })
      }
      return Promise.resolve({})
    })

    const screenshotManager = {
      captureScreenshot: vi.fn(async () => 'image-data')
    }
    const tab = new BrowserTab(webContents as any, new CDPManager(), screenshotManager as any)
    await makePageInteractive(tab, webContents)

    const firstAttempt = tab.sendCdpCommand(
      'Page.captureScreenshot',
      undefined,
      undefined,
      undefined,
      undefined,
      20
    )
    const firstExpectation = expect(firstAttempt).rejects.toThrow(
      'Timed out waiting for CDP command Page.captureScreenshot after 20ms.'
    )
    await vi.advanceTimersByTimeAsync(20)
    await firstExpectation
    expect(dispatchedMethods).toEqual(['Page.enable'])

    const secondAttempt = tab.sendCdpCommand(
      'Page.captureScreenshot',
      undefined,
      undefined,
      undefined,
      undefined,
      20
    )
    const secondExpectation = expect(secondAttempt).rejects.toThrow(
      'Timed out waiting for CDP command Page.captureScreenshot after 20ms.'
    )
    await vi.advanceTimersByTimeAsync(20)
    await secondExpectation
    expect(dispatchedMethods).toEqual(['Page.enable'])
    expect(webContents.debugger.attach).toHaveBeenCalledTimes(1)

    const thirdAttempt = tab.sendCdpCommand(
      'Page.captureScreenshot',
      undefined,
      undefined,
      undefined,
      undefined,
      20
    )
    await vi.advanceTimersByTimeAsync(5)
    expect(dispatchedMethods).toEqual(['Page.enable'])

    resolvePageEnable({})
    await expect(thirdAttempt).resolves.toEqual({})
    expect(dispatchedMethods).toEqual([
      'Page.enable',
      'DOM.enable',
      'Runtime.enable',
      'Page.captureScreenshot'
    ])
  })

  it('detaches incomplete CDP sessions when setup fails so retries re-enable domains', async () => {
    const webContents = new MockWebContents()
    let attached = false
    let pageEnableAttempts = 0
    const dispatchedMethods: string[] = []

    webContents.debugger.isAttached.mockImplementation(() => attached)
    webContents.debugger.attach.mockImplementation(() => {
      attached = true
    })
    webContents.debugger.detach.mockImplementation(() => {
      attached = false
      webContents.debugger.emit('detach', {}, 'target closed')
    })
    webContents.debugger.sendCommand.mockImplementation((method: string) => {
      dispatchedMethods.push(method)
      if (method === 'Page.enable') {
        pageEnableAttempts += 1
        if (pageEnableAttempts === 1) {
          return Promise.reject(new Error('Target closed during setup'))
        }
      }
      return Promise.resolve({})
    })

    const screenshotManager = {
      captureScreenshot: vi.fn(async () => 'image-data')
    }
    const tab = new BrowserTab(webContents as any, new CDPManager(), screenshotManager as any)
    await makePageInteractive(tab, webContents)

    await expect(tab.sendCdpCommand('Page.captureScreenshot')).rejects.toThrow(
      'Target closed during setup'
    )
    expect(webContents.debugger.detach).toHaveBeenCalledTimes(1)
    expect(attached).toBe(false)

    await expect(tab.sendCdpCommand('Page.captureScreenshot')).resolves.toEqual({})
    expect(webContents.debugger.attach).toHaveBeenCalledTimes(2)
    expect(dispatchedMethods).toEqual([
      'Page.enable',
      'Page.enable',
      'DOM.enable',
      'Runtime.enable',
      'Page.captureScreenshot'
    ])
  })

  it('expires stalled shared CDP session setup so takeScreenshot and later commands recover', async () => {
    const webContents = new MockWebContents()
    let attached = false
    let pageEnableAttempts = 0
    let rejectStalePageEnable!: (error: Error) => void

    webContents.debugger.isAttached.mockImplementation(() => attached)
    webContents.debugger.attach.mockImplementation(() => {
      attached = true
    })
    webContents.debugger.detach.mockImplementation(() => {
      attached = false
      webContents.debugger.emit('detach', {}, 'target closed')
    })
    webContents.debugger.sendCommand.mockImplementation((method: string) => {
      if (method === 'Page.enable') {
        pageEnableAttempts += 1
        if (pageEnableAttempts === 1) {
          return new Promise((_resolve, reject) => {
            rejectStalePageEnable = reject
          })
        }
      }
      return Promise.resolve({})
    })

    const screenshotManager = {
      captureScreenshot: vi.fn(async () => 'image-data')
    }
    const tab = new BrowserTab(webContents as any, new CDPManager(), screenshotManager as any)
    await makePageInteractive(tab, webContents)

    const shortCommand = tab.sendCdpCommand(
      'Page.captureScreenshot',
      undefined,
      undefined,
      undefined,
      undefined,
      20
    )
    const shortExpectation = expect(shortCommand).rejects.toThrow(
      'Timed out waiting for CDP command Page.captureScreenshot after 20ms.'
    )
    await vi.advanceTimersByTimeAsync(20)
    await shortExpectation

    const screenshotAttempt = tab.takeScreenshot()
    const screenshotExpectation = expect(screenshotAttempt).rejects.toThrow(
      'Timed out setting up CDP session after 30000ms.'
    )
    await vi.advanceTimersByTimeAsync(29980)
    await screenshotExpectation
    expect(webContents.debugger.detach).toHaveBeenCalledTimes(1)
    expect(attached).toBe(false)

    await expect(tab.sendCdpCommand('Page.captureScreenshot')).resolves.toEqual({})
    await expect(tab.takeScreenshot()).resolves.toBe('image-data')
    expect(webContents.debugger.attach).toHaveBeenCalledTimes(2)
    expect(attached).toBe(true)

    rejectStalePageEnable(new Error('late rejection from expired setup'))
    await vi.advanceTimersByTimeAsync(0)
    expect(webContents.debugger.detach).toHaveBeenCalledTimes(1)
    expect(attached).toBe(true)
  })

  it('allows dialog dismissal after setup timeout and waits for original setup before retrying screenshot', async () => {
    const webContents = new MockWebContents()
    let attached = false
    let resolveDomEnable!: (value: Record<string, unknown>) => void
    const dispatchedMethods: string[] = []

    webContents.debugger.isAttached.mockImplementation(() => attached)
    webContents.debugger.attach.mockImplementation(() => {
      attached = true
    })
    webContents.debugger.detach.mockImplementation(() => {
      attached = false
      webContents.debugger.emit('detach', {}, 'target closed')
    })
    webContents.debugger.sendCommand.mockImplementation((method: string) => {
      dispatchedMethods.push(method)
      if (method === 'Page.enable') {
        webContents.debugger.emit('message', {}, 'Page.javascriptDialogOpening', {
          type: 'alert',
          message: 'Please confirm'
        })
        return Promise.resolve({})
      }
      if (method === 'DOM.enable') {
        return new Promise((resolve) => {
          resolveDomEnable = resolve
        })
      }
      if (method === 'Page.handleJavaScriptDialog') {
        webContents.debugger.emit('message', {}, 'Page.javascriptDialogClosed', {
          result: true
        })
        return Promise.resolve({})
      }
      return Promise.resolve({})
    })

    const screenshotManager = {
      captureScreenshot: vi.fn(async () => 'image-data')
    }
    const tab = new BrowserTab(webContents as any, new CDPManager(), screenshotManager as any)
    await makePageInteractive(tab, webContents)

    const initialScreenshot = tab.sendCdpCommand('Page.captureScreenshot')
    const initialExpectation = expect(initialScreenshot).rejects.toThrow(
      'Timed out waiting for CDP command CDP.setup after 30000ms because a JavaScript alert dialog is open ("Please confirm"). Handle it first with Page.handleJavaScriptDialog.'
    )

    await vi.advanceTimersByTimeAsync(30000)
    await initialExpectation
    expect(attached).toBe(true)
    expect(webContents.debugger.detach).not.toHaveBeenCalled()

    await expect(tab.takeScreenshot()).rejects.toThrow(
      'Cannot run CDP command Page.captureScreenshot while a JavaScript alert dialog is open ("Please confirm"). Handle it first with Page.handleJavaScriptDialog.'
    )
    expect(screenshotManager.captureScreenshot).not.toHaveBeenCalled()

    await expect(
      tab.sendCdpCommand('Page.handleJavaScriptDialog', { accept: true })
    ).resolves.toEqual({})
    expect(dispatchedMethods).toEqual(['Page.enable', 'DOM.enable', 'Page.handleJavaScriptDialog'])

    const retryCommand = tab.sendCdpCommand('Page.captureScreenshot')
    const retryTakeScreenshot = tab.takeScreenshot()
    await vi.advanceTimersByTimeAsync(10)
    expect(dispatchedMethods).toEqual(['Page.enable', 'DOM.enable', 'Page.handleJavaScriptDialog'])
    expect(screenshotManager.captureScreenshot).not.toHaveBeenCalled()

    resolveDomEnable({})
    await expect(retryCommand).resolves.toEqual({})
    await expect(retryTakeScreenshot).resolves.toBe('image-data')
    expect(webContents.debugger.attach).toHaveBeenCalledTimes(1)
    expect(webContents.debugger.detach).not.toHaveBeenCalled()
    expect(dispatchedMethods).toEqual([
      'Page.enable',
      'DOM.enable',
      'Page.handleJavaScriptDialog',
      'Runtime.enable',
      'Page.captureScreenshot'
    ])
  })

  it('recovers with a fresh setup when a retained dialog-blocked setup fails after dismissal', async () => {
    const webContents = new MockWebContents()
    let attached = false
    let domEnableAttempts = 0
    let rejectInitialDomEnable!: (error: Error) => void
    const dispatchedMethods: string[] = []

    webContents.debugger.isAttached.mockImplementation(() => attached)
    webContents.debugger.attach.mockImplementation(() => {
      attached = true
    })
    webContents.debugger.detach.mockImplementation(() => {
      attached = false
      webContents.debugger.emit('detach', {}, 'target closed')
    })
    webContents.debugger.sendCommand.mockImplementation((method: string) => {
      dispatchedMethods.push(method)
      if (method === 'Page.enable' && domEnableAttempts === 0) {
        webContents.debugger.emit('message', {}, 'Page.javascriptDialogOpening', {
          type: 'confirm',
          message: 'Continue?'
        })
        return Promise.resolve({})
      }
      if (method === 'DOM.enable') {
        domEnableAttempts += 1
        if (domEnableAttempts === 1) {
          return new Promise((_resolve, reject) => {
            rejectInitialDomEnable = reject
          })
        }
      }
      if (method === 'Page.handleJavaScriptDialog') {
        webContents.debugger.emit('message', {}, 'Page.javascriptDialogClosed', {
          result: true
        })
        return Promise.resolve({})
      }
      return Promise.resolve({})
    })

    const screenshotManager = {
      captureScreenshot: vi.fn(async () => 'image-data')
    }
    const tab = new BrowserTab(webContents as any, new CDPManager(), screenshotManager as any)
    await makePageInteractive(tab, webContents)

    const initialScreenshot = tab.sendCdpCommand('Page.captureScreenshot')
    const initialExpectation = expect(initialScreenshot).rejects.toThrow(
      'Handle it first with Page.handleJavaScriptDialog.'
    )
    await vi.advanceTimersByTimeAsync(30000)
    await initialExpectation

    await expect(
      tab.sendCdpCommand('Page.handleJavaScriptDialog', { accept: true })
    ).resolves.toEqual({})

    const retryScreenshot = tab.sendCdpCommand('Page.captureScreenshot')
    await vi.advanceTimersByTimeAsync(10)
    expect(dispatchedMethods).toEqual(['Page.enable', 'DOM.enable', 'Page.handleJavaScriptDialog'])

    rejectInitialDomEnable(new Error('DOM.enable aborted after dialog'))
    await expect(retryScreenshot).resolves.toEqual({})
    await expect(tab.takeScreenshot()).resolves.toBe('image-data')
    expect(webContents.debugger.attach).toHaveBeenCalledTimes(2)
    expect(webContents.debugger.detach).toHaveBeenCalledTimes(1)
    expect(attached).toBe(true)
    expect(dispatchedMethods).toEqual([
      'Page.enable',
      'DOM.enable',
      'Page.handleJavaScriptDialog',
      'Page.enable',
      'DOM.enable',
      'Runtime.enable',
      'Page.captureScreenshot'
    ])
  })

  it('detaches a still-hung retained setup after dialog dismissal without letting late rejections detach the recovered session', async () => {
    const webContents = new MockWebContents()
    let attached = false
    let domEnableAttempts = 0
    let rejectStaleDomEnable!: (error: Error) => void

    webContents.debugger.isAttached.mockImplementation(() => attached)
    webContents.debugger.attach.mockImplementation(() => {
      attached = true
    })
    webContents.debugger.detach.mockImplementation(() => {
      attached = false
      webContents.debugger.emit('detach', {}, 'target closed')
    })
    webContents.debugger.sendCommand.mockImplementation((method: string) => {
      if (method === 'Page.enable' && domEnableAttempts === 0) {
        webContents.debugger.emit('message', {}, 'Page.javascriptDialogOpening', {
          type: 'alert',
          message: 'Still blocked'
        })
        return Promise.resolve({})
      }
      if (method === 'DOM.enable') {
        domEnableAttempts += 1
        if (domEnableAttempts === 1) {
          return new Promise((_resolve, reject) => {
            rejectStaleDomEnable = reject
          })
        }
      }
      if (method === 'Page.handleJavaScriptDialog') {
        webContents.debugger.emit('message', {}, 'Page.javascriptDialogClosed', {
          result: true
        })
        return Promise.resolve({})
      }
      return Promise.resolve({})
    })

    const screenshotManager = {
      captureScreenshot: vi.fn(async () => 'image-data')
    }
    const tab = new BrowserTab(webContents as any, new CDPManager(), screenshotManager as any)
    await makePageInteractive(tab, webContents)

    const initialAttempt = tab.sendCdpCommand('Page.captureScreenshot')
    const initialExpectation = expect(initialAttempt).rejects.toThrow(
      'Handle it first with Page.handleJavaScriptDialog.'
    )
    await vi.advanceTimersByTimeAsync(30000)
    await initialExpectation

    await expect(
      tab.sendCdpCommand('Page.handleJavaScriptDialog', { accept: true })
    ).resolves.toEqual({})

    const stalledRetry = tab.takeScreenshot()
    const stalledRetryExpectation = expect(stalledRetry).rejects.toThrow(
      'Timed out setting up CDP session after 30000ms.'
    )
    await vi.advanceTimersByTimeAsync(30000)
    await stalledRetryExpectation
    expect(webContents.debugger.detach).toHaveBeenCalledTimes(1)
    expect(attached).toBe(false)

    await expect(tab.sendCdpCommand('Page.captureScreenshot')).resolves.toEqual({})
    expect(webContents.debugger.attach).toHaveBeenCalledTimes(2)
    expect(attached).toBe(true)

    rejectStaleDomEnable(new Error('late stale DOM.enable failure'))
    await vi.advanceTimersByTimeAsync(0)
    expect(webContents.debugger.detach).toHaveBeenCalledTimes(1)
    expect(attached).toBe(true)
  })

  it('rejects a waiting command if an unrelated detach occurs during fresh setup', async () => {
    const webContents = new MockWebContents()
    let attached = false
    webContents.debugger.isAttached.mockImplementation(() => attached)
    webContents.debugger.attach.mockImplementation(() => {
      attached = true
    })
    webContents.debugger.detach.mockImplementation(() => {
      attached = false
      webContents.debugger.emit('detach', {}, 'target closed')
    })
    webContents.debugger.sendCommand.mockImplementation((method: string) => {
      if (method === 'Page.enable') {
        return new Promise(() => undefined)
      }
      return Promise.resolve({})
    })

    const screenshotManager = {
      captureScreenshot: vi.fn(async () => 'image-data')
    }
    const tab = new BrowserTab(webContents as any, new CDPManager(), screenshotManager as any)
    await makePageInteractive(tab, webContents)

    const command = tab.sendCdpCommand('Page.captureScreenshot')
    const expectation = expect(command).rejects.toThrow(
      'CDP session detached before setup completed'
    )
    await Promise.resolve()
    expect(attached).toBe(true)
    attached = false
    webContents.debugger.emit('detach', {}, 'canceled_by_user')
    await expectation
  })

  it('preserves a second JavaScript dialog opened before the first dismissal command resolves', async () => {
    const { tab, webContents, screenshotManager } = createTab()
    await makePageInteractive(tab, webContents)

    await tab.sendCdpCommand('Runtime.evaluate', { expression: '1' })
    webContents.debugger.sendCommand.mockClear()

    let resolveFirstDismiss!: (value: Record<string, unknown>) => void
    let dismissCount = 0
    webContents.debugger.sendCommand.mockImplementation((method: string) => {
      if (method === 'Page.handleJavaScriptDialog') {
        dismissCount += 1
        if (dismissCount === 1) {
          return new Promise((resolve) => {
            resolveFirstDismiss = resolve
          })
        }
        webContents.debugger.emit('message', {}, 'Page.javascriptDialogClosed', {
          result: true
        })
      }
      return Promise.resolve({})
    })

    webContents.debugger.emit('message', {}, 'Page.javascriptDialogOpening', {
      type: 'alert',
      message: 'First dialog'
    })

    let firstDispatched = false
    const firstDismiss = tab.sendCdpCommand(
      'Page.handleJavaScriptDialog',
      { accept: true },
      undefined,
      () => {
        firstDispatched = true
      }
    )
    await vi.advanceTimersByTimeAsync(0)
    expect(firstDispatched).toBe(true)

    webContents.debugger.emit('message', {}, 'Page.javascriptDialogClosed', {
      result: true
    })
    webContents.debugger.emit('message', {}, 'Page.javascriptDialogOpening', {
      type: 'confirm',
      message: 'Second dialog'
    })

    resolveFirstDismiss({})
    await expect(firstDismiss).resolves.toEqual({})

    await expect(tab.sendCdpCommand('Page.captureScreenshot')).rejects.toThrow(
      'Cannot run CDP command Page.captureScreenshot while a JavaScript confirm dialog is open ("Second dialog"). Handle it first with Page.handleJavaScriptDialog.'
    )
    await expect(tab.takeScreenshot()).rejects.toThrow(
      'Cannot run CDP command Page.captureScreenshot while a JavaScript confirm dialog is open ("Second dialog"). Handle it first with Page.handleJavaScriptDialog.'
    )
    expect(webContents.debugger.sendCommand).not.toHaveBeenCalledWith(
      'Page.captureScreenshot',
      expect.anything()
    )
    expect(screenshotManager.captureScreenshot).not.toHaveBeenCalled()

    await expect(
      tab.sendCdpCommand('Page.handleJavaScriptDialog', { accept: true })
    ).resolves.toEqual({})
    await expect(tab.sendCdpCommand('Page.captureScreenshot')).resolves.toEqual({})
  })
})
