import { WebContents } from 'electron'
import { nanoid } from 'nanoid'
import {
  BrowserPageStatus,
  type BrowserPageInfo,
  type ScreenshotOptions
} from '@shared/types/browser'
import { CDPManager } from './CDPManager'
import { ScreenshotManager } from './ScreenshotManager'

const INTERACTIVE_READY_WAIT_TIMEOUT_MS = 2000
const DEFAULT_CDP_COMMAND_TIMEOUT_MS = 30000
const CDP_SESSION_SETUP_TIMEOUT_MS = DEFAULT_CDP_COMMAND_TIMEOUT_MS
const INTERACTIVE_READY_TIMEOUT_MESSAGE_PREFIX = 'Timed out waiting for dom-ready:'
const NAVIGATION_CDP_METHODS = new Set(['Page.navigate', 'Page.reload'])
const DIALOG_ALLOWED_CDP_METHODS = new Set(['Page.handleJavaScriptDialog'])

type ActiveJavaScriptDialog = {
  type: string
  message: string
  url?: string
  defaultPrompt?: string
}

type DebuggerEventEmitter = {
  on?: (event: string, listener: (...args: any[]) => void) => void
  removeListener?: (event: string, listener: (...args: any[]) => void) => void
}

export class BrowserTab {
  readonly pageId: string
  readonly createdAt: number
  url = 'about:blank'
  title = ''
  favicon = ''
  status: BrowserPageStatus = BrowserPageStatus.Idle
  updatedAt: number
  private readonly webContents: WebContents
  private readonly cdpManager: CDPManager
  private readonly screenshotManager: ScreenshotManager
  private isAttached = false
  private pendingSessionPromise: Promise<void> | null = null
  private cancelPendingSessionSetup: ((error: Error) => void) | null = null
  private recoverPendingSessionOnDetach: (() => void) | null = null
  private inFlightSessionSetup: {
    generation: number
    promise: Promise<unknown>
  } | null = null
  private awaitingMainFrameInteractive = false
  private interactiveReady = false
  private lastInteractiveAt: number | null = null
  private loadingStartedAt: number | null = null
  private fullReady = false
  private activeJavaScriptDialog: ActiveJavaScriptDialog | null = null
  private debuggerListenersBound = false
  private sessionGeneration = 0
  private readonly dialogBlockedErrors = new WeakSet<Error>()
  private readonly sessionSetupTimeoutErrors = new WeakSet<Error>()
  private readonly onDebuggerMessage = (
    _event: unknown,
    method: string,
    params?: Record<string, unknown>
  ): void => {
    if (method === 'Page.javascriptDialogOpening') {
      this.activeJavaScriptDialog = {
        type: typeof params?.type === 'string' && params.type ? params.type : 'alert',
        message: typeof params?.message === 'string' ? params.message : '',
        url: typeof params?.url === 'string' ? params.url : undefined,
        defaultPrompt: typeof params?.defaultPrompt === 'string' ? params.defaultPrompt : undefined
      }
      return
    }
    if (method === 'Page.javascriptDialogClosed') {
      this.activeJavaScriptDialog = null
    }
  }
  private readonly onDebuggerDetach = (): void => {
    this.sessionGeneration += 1
    this.isAttached = false
    this.inFlightSessionSetup = null
    this.activeJavaScriptDialog = null
    const recover = this.recoverPendingSessionOnDetach
    if (recover) {
      this.recoverPendingSessionOnDetach = null
      recover()
      return
    }
    const pending = this.pendingSessionPromise
    if (!pending) {
      return
    }
    // Defer aborting an active setup by two microtasks so a synchronous detach
    // emitted during CDPManager's catch cleanup still surfaces the original setup error.
    void Promise.resolve()
      .then(() => undefined)
      .then(() => {
        if (this.pendingSessionPromise === pending) {
          this.abortPendingSessionSetup(new Error('CDP session detached before setup completed'))
        }
      })
  }

  constructor(
    webContents: WebContents,
    cdpManager: CDPManager,
    screenshotManager: ScreenshotManager
  ) {
    this.pageId = nanoid(12)
    this.createdAt = Date.now()
    this.updatedAt = this.createdAt
    this.webContents = webContents
    this.cdpManager = cdpManager
    this.screenshotManager = screenshotManager
    this.url = webContents.getURL() || 'about:blank'
    this.title = webContents.getTitle() || ''
    this.bindLifecycleEvents()
  }

  get contents(): WebContents {
    return this.webContents
  }

  get tabId(): string {
    return this.pageId
  }

  async navigate(url: string, timeoutMs?: number): Promise<void> {
    this.beginMainFrameNavigation(url)
    try {
      await this.withTimeout(this.webContents.loadURL(url), timeoutMs ?? 30000)
      this.title = this.webContents.getTitle() || url
      this.fullReady = true
      this.status = BrowserPageStatus.Ready
      this.updatedAt = Date.now()
    } catch (error) {
      this.markNavigationError(error)
      throw error
    }
  }

  async navigateUntilDomReady(
    url: string,
    timeoutMs: number = 30000,
    beforeDispatch?: () => void,
    onDispatched?: () => void,
    signal?: AbortSignal
  ): Promise<void> {
    signal?.throwIfAborted()
    this.ensureAvailable()
    beforeDispatch?.()
    signal?.throwIfAborted()
    this.beginMainFrameNavigation(url)

    const loadPromise = this.webContents.loadURL(url)
    void loadPromise.catch((error) => {
      if (this.interactiveReady) {
        console.warn(`[YoBrowser][${this.pageId}] background load rejected after dom-ready`, {
          url,
          error
        })
      }
    })
    onDispatched?.()

    try {
      await Promise.race([this.waitForInteractiveReady(timeoutMs, signal), loadPromise])
      signal?.throwIfAborted()
      if (!this.interactiveReady) {
        throw new Error(`Navigation finished before dom-ready for ${url}`)
      }
      this.title = this.webContents.getTitle() || url
      this.updatedAt = Date.now()
    } catch (error) {
      signal?.throwIfAborted()
      this.markNavigationError(error)
      throw error
    }
  }

  async extractDOM(selector?: string): Promise<string> {
    await this.ensureInteractiveReadyOrWait('extract DOM', undefined, undefined, 'Runtime.evaluate')
    const session = await this.ensureSession()
    return await this.cdpManager.getDOM(session, selector)
  }

  async evaluateScript(script: string): Promise<unknown> {
    await this.ensureInteractiveReadyOrWait(
      'evaluate script',
      undefined,
      undefined,
      'Runtime.evaluate'
    )
    const session = await this.ensureSession()
    return await this.cdpManager.evaluateScript(session, script)
  }

  async sendCdpCommand(
    method: string,
    params?: Record<string, unknown>,
    beforeDispatch?: () => void,
    onDispatched?: () => void,
    signal?: AbortSignal,
    timeoutMs: number = DEFAULT_CDP_COMMAND_TIMEOUT_MS
  ): Promise<unknown> {
    signal?.throwIfAborted()
    if (this.activeJavaScriptDialog && !DIALOG_ALLOWED_CDP_METHODS.has(method)) {
      throw this.buildDialogBlockedError(method, this.activeJavaScriptDialog)
    }
    if (NAVIGATION_CDP_METHODS.has(method) || DIALOG_ALLOWED_CDP_METHODS.has(method)) {
      this.ensureAvailable()
    } else {
      await this.ensureInteractiveReadyOrWait(
        `send CDP command ${method}`,
        undefined,
        signal,
        method
      )
    }

    const hasTimeout = Number.isFinite(timeoutMs) && timeoutMs > 0
    const deadline = hasTimeout ? Date.now() + timeoutMs : null

    const session = await this.awaitCdpCommandResponse(
      this.ensureSession({ allowPendingAttached: DIALOG_ALLOWED_CDP_METHODS.has(method) }),
      method,
      timeoutMs,
      signal,
      this.getRemainingTimeoutMs(deadline, timeoutMs)
    )
    signal?.throwIfAborted()
    if (this.activeJavaScriptDialog && !DIALOG_ALLOWED_CDP_METHODS.has(method)) {
      throw this.buildDialogBlockedError(method, this.activeJavaScriptDialog)
    }
    const remainingTimeoutMs = this.getRemainingTimeoutMs(deadline, timeoutMs)
    if (hasTimeout && remainingTimeoutMs <= 0) {
      throw this.buildCdpTimeoutError(method, timeoutMs)
    }
    beforeDispatch?.()
    signal?.throwIfAborted()
    const handledDialog =
      method === 'Page.handleJavaScriptDialog' ? this.activeJavaScriptDialog : null
    const responsePromise = session.sendCommand(method, params ?? {})
    onDispatched?.()
    const response = await this.awaitCdpCommandResponse(
      responsePromise,
      method,
      timeoutMs,
      signal,
      remainingTimeoutMs
    )
    signal?.throwIfAborted()

    if (method === 'Page.handleJavaScriptDialog') {
      if (handledDialog !== null && this.activeJavaScriptDialog === handledDialog) {
        this.activeJavaScriptDialog = null
      }
    } else if (method === 'Page.navigate') {
      const navigationResponse = response as {
        loaderId?: string
        errorText?: string
      }
      const hasCommittedCrossDocumentNavigation =
        typeof navigationResponse.loaderId === 'string' &&
        navigationResponse.loaderId.trim() !== '' &&
        !navigationResponse.errorText

      if (hasCommittedCrossDocumentNavigation) {
        this.beginMainFrameNavigation(
          typeof params?.url === 'string' && params.url.trim() ? params.url : this.url
        )
      }
    } else if (method === 'Page.reload') {
      this.beginMainFrameNavigation(this.url)
    }

    return response
  }

  async takeScreenshot(options?: ScreenshotOptions): Promise<string> {
    await this.ensureInteractiveReadyOrWait(
      'capture screenshot',
      undefined,
      undefined,
      'Page.captureScreenshot'
    )
    await this.ensureSession()
    this.ensureAvailable()

    // Handle selector-based screenshot
    if (options?.selector) {
      const rect = await this.evaluate((selector) => {
        const element = document.querySelector<HTMLElement>(selector)
        if (!element) {
          return null
        }
        const { x, y, width, height } = element.getBoundingClientRect()
        return {
          x: Math.round(x + window.scrollX),
          y: Math.round(y + window.scrollY),
          width: Math.round(width),
          height: Math.round(height)
        }
      }, options.selector)

      if (!rect) {
        throw new Error(`Element not found for selector: ${options.selector}`)
      }

      const image = await this.webContents.capturePage(rect)
      return image.toPNG().toString('base64')
    }

    // Handle highlight selectors
    let cleanup: (() => Promise<void>) | null = null
    if (options?.highlightSelectors && options.highlightSelectors.length > 0) {
      cleanup = await this.highlightElements(options.highlightSelectors)
    }

    try {
      // Handle full page screenshot
      if (options?.fullPage) {
        const dimensions = await this.evaluate(() => ({
          width: Math.max(
            document.documentElement.scrollWidth,
            document.body?.scrollWidth || 0,
            window.innerWidth
          ),
          height: Math.max(
            document.documentElement.scrollHeight,
            document.body?.scrollHeight || 0,
            window.innerHeight
          )
        }))

        const image = await this.webContents.capturePage({
          x: 0,
          y: 0,
          width: Math.min(dimensions.width, 20000),
          height: Math.min(dimensions.height, 20000)
        })
        return image.toPNG().toString('base64')
      }

      // Default screenshot
      const session = await this.ensureSession()
      return await this.screenshotManager.captureScreenshot(session, options)
    } finally {
      if (cleanup) {
        await cleanup()
      }
    }
  }

  async goBack(): Promise<void> {
    this.ensureAvailable()
    if (this.webContents.navigationHistory.canGoBack()) {
      this.webContents.goBack()
      await this.waitForNetworkIdle()
    }
  }

  async goForward(): Promise<void> {
    this.ensureAvailable()
    if (this.webContents.navigationHistory.canGoForward()) {
      this.webContents.goForward()
      await this.waitForNetworkIdle()
    }
  }

  async reload(): Promise<void> {
    this.ensureAvailable()
    this.webContents.reload()
    await this.waitForNetworkIdle()
  }

  async click(selector: string): Promise<void> {
    await this.evaluate((sel) => {
      const element = document.querySelector<HTMLElement>(sel)
      if (!element) {
        throw new Error(`Element not found for selector: ${sel}`)
      }
      element.click()
    }, selector)
  }

  async hover(selector: string): Promise<void> {
    await this.evaluate((sel) => {
      const element = document.querySelector<HTMLElement>(sel)
      if (!element) {
        throw new Error(`Element not found for selector: ${sel}`)
      }
      element.dispatchEvent(
        new MouseEvent('mouseover', {
          bubbles: true,
          cancelable: true,
          view: window
        })
      )
    }, selector)
  }

  async fill(selector: string, value: string, append: boolean = false): Promise<void> {
    await this.evaluate(
      (sel, text, shouldAppend) => {
        const element = document.querySelector<HTMLInputElement | HTMLTextAreaElement>(sel)
        if (!element) {
          throw new Error(`Element not found for selector: ${sel}`)
        }
        element.focus()
        if (shouldAppend) {
          element.value = `${element.value}${text}`
        } else {
          element.value = text
        }
        element.dispatchEvent(new Event('input', { bubbles: true }))
        element.dispatchEvent(new Event('change', { bubbles: true }))
      },
      selector,
      value,
      append
    )
  }

  async select(selector: string, values: string | string[]): Promise<void> {
    const normalizedValues = Array.isArray(values) ? values : [values]
    await this.evaluate(
      (sel, targetValues) => {
        const element = document.querySelector<HTMLSelectElement>(sel)
        if (!element) {
          throw new Error(`Element not found for selector: ${sel}`)
        }
        const options = Array.from(element.options)
        let changed = false

        for (const option of options) {
          const shouldSelect =
            targetValues.includes(option.value) || targetValues.includes(option.text)
          if (option.selected !== shouldSelect) {
            option.selected = shouldSelect
            changed = true
          }
        }

        if (changed) {
          element.dispatchEvent(new Event('input', { bubbles: true }))
          element.dispatchEvent(new Event('change', { bubbles: true }))
        }
      },
      selector,
      normalizedValues
    )
  }

  async scroll(options?: { x?: number; y?: number; behavior?: 'auto' | 'smooth' }): Promise<void> {
    const x = options?.x ?? 0
    const y = options?.y ?? 0
    const behavior = options?.behavior ?? 'auto'

    await this.evaluate(
      (deltaX, deltaY, scrollBehavior) => {
        window.scrollBy({
          left: deltaX,
          top: deltaY,
          behavior: scrollBehavior
        })
      },
      x,
      y,
      behavior
    )
  }

  async pressKey(key: string, count: number = 1): Promise<void> {
    this.ensureAvailable()
    const normalizedKey = this.validateKeyInput(key, count)

    for (let i = 0; i < count; i += 1) {
      this.webContents.sendInputEvent({ type: 'keyDown', keyCode: normalizedKey })
      this.webContents.sendInputEvent({ type: 'char', keyCode: normalizedKey })
      this.webContents.sendInputEvent({ type: 'keyUp', keyCode: normalizedKey })
    }
  }

  async getInnerText(selector?: string): Promise<string> {
    return this.evaluate((sel) => {
      const target = sel ? document.querySelector<HTMLElement>(sel) : document.body
      return target?.innerText || ''
    }, selector)
  }

  async getHtml(selector?: string): Promise<string> {
    return this.evaluate((sel) => {
      const target = sel ? document.querySelector<HTMLElement>(sel) : document.documentElement
      return target?.outerHTML || ''
    }, selector)
  }

  async getLinks(maxCount: number = 50): Promise<Array<{ text: string; href: string }>> {
    const links = await this.evaluate(() => {
      const elements = Array.from(document.querySelectorAll<HTMLAnchorElement>('a[href]'))
      return elements.map((el) => ({
        text: (el.innerText || el.title || el.getAttribute('aria-label') || '').trim(),
        href: el.href
      }))
    })

    return links.filter((item) => item.href).slice(0, maxCount)
  }

  async getClickableElements(
    maxCount: number = 50
  ): Promise<Array<{ selector: string; tag: string; text: string; ariaLabel?: string }>> {
    const elements = await this.evaluate(() => {
      const candidates = Array.from(
        document.querySelectorAll<HTMLElement>(
          'a[href], button, input, textarea, select, option, [role="button"], [onclick]'
        )
      )

      const buildSelector = (element: Element): string => {
        if (element.id) return `#${element.id}`
        const parts: string[] = []
        let current: Element | null = element
        while (current && current.nodeType === Node.ELEMENT_NODE && parts.length < 5) {
          let selector = current.nodeName.toLowerCase()
          if (current.classList.length > 0) {
            selector += `.${Array.from(current.classList)
              .slice(0, 2)
              .map((cls) => cls.replace(/\s+/g, '-'))
              .join('.')}`
          }
          const parent = current.parentElement
          if (parent) {
            const siblings = Array.from(parent.children) as Element[]
            const matchingSiblings = siblings.filter(
              (child: Element) => child.nodeName === current!.nodeName
            )
            if (matchingSiblings.length > 1) {
              const index = matchingSiblings.indexOf(current) + 1
              selector += `:nth-of-type(${index})`
            }
          }
          parts.unshift(selector)
          current = parent
        }
        return parts.join(' > ')
      }

      return candidates.map((element) => ({
        selector: buildSelector(element),
        tag: element.tagName.toLowerCase(),
        text: (element.innerText || '').trim(),
        ariaLabel: element.getAttribute('aria-label') || undefined
      }))
    })

    return elements.slice(0, maxCount)
  }

  async waitForSelector(selector: string, options?: { timeout?: number }): Promise<boolean> {
    this.ensureAvailable()
    const timeout = options?.timeout ?? 5000

    return this.evaluate(
      (sel, maxWait) =>
        new Promise<boolean>((resolve) => {
          const start = performance.now()
          const check = () => {
            if (document.querySelector(sel)) {
              resolve(true)
              return
            }
            if (performance.now() - start > maxWait) {
              resolve(false)
              return
            }
            requestAnimationFrame(check)
          }
          check()
        }),
      selector,
      timeout
    )
  }

  async waitForNetworkIdle(options?: { timeout?: number; idleTime?: number }): Promise<void> {
    this.ensureAvailable()
    const timeout = options?.timeout ?? 15000
    const idleTime = options?.idleTime ?? 800

    return new Promise((resolve, reject) => {
      if (this.webContents.isDestroyed()) {
        reject(new Error('Page was destroyed while waiting for network idle'))
        return
      }

      let lastActivity = Date.now()
      let resolved = false

      const onActivity = () => {
        lastActivity = Date.now()
      }

      const onDidStartLoading = () => onActivity()
      const onDidStopLoading = () => onActivity()
      const onDomReady = () => onActivity()

      const idleChecker = setInterval(() => {
        if (Date.now() - lastActivity >= idleTime && !resolved && !this.webContents.isLoading()) {
          cleanup()
          resolved = true
          resolve()
        }
      }, 200)

      const timer = setTimeout(() => {
        if (!resolved) {
          cleanup()
          reject(new Error('Timed out waiting for network idle'))
        }
      }, timeout)

      const cleanup = () => {
        clearInterval(idleChecker)
        clearTimeout(timer)
        this.webContents.removeListener('did-start-loading', onDidStartLoading)
        this.webContents.removeListener('did-stop-loading', onDidStopLoading)
        this.webContents.removeListener('dom-ready', onDomReady)
      }

      this.webContents.on('did-start-loading', onDidStartLoading)
      this.webContents.on('did-stop-loading', onDidStopLoading)
      this.webContents.on('dom-ready', onDomReady)
      onActivity()
    })
  }

  private async highlightElements(selectors: string[]): Promise<() => Promise<void>> {
    await this.evaluate((list) => {
      list.forEach((selector, index) => {
        const element = document.querySelector<HTMLElement>(selector)
        if (element) {
          element.dataset.__deepchatOriginalOutline = element.style.outline
          element.style.outline = '2px solid #ff5f6d'
          element.style.outlineOffset = '2px'
          element.dataset.__deepchatHighlightIndex = String(index)
        }
      })
    }, selectors)

    return async () => {
      await this.evaluate(() => {
        document
          .querySelectorAll<HTMLElement>('[data-__deepchat-highlight-index]')
          .forEach((el) => {
            if (el.dataset.__deepchatOriginalOutline !== undefined) {
              el.style.outline = el.dataset.__deepchatOriginalOutline
            } else {
              el.style.outline = ''
            }
            delete el.dataset.__deepchatHighlightIndex
            delete el.dataset.__deepchatOriginalOutline
          })
      })
    }
  }

  private async evaluate<T>(fn: (...args: any[]) => T, ...args: any[]): Promise<T> {
    this.ensureAvailable()
    await this.ensureInteractiveReadyOrWait(
      'evaluate script',
      undefined,
      undefined,
      'Runtime.evaluate'
    )
    const session = await this.ensureSession()
    const serializedArgs = JSON.stringify(args, (_key, value) =>
      value === undefined ? null : value
    )
    const script = `(${fn.toString()})(...${serializedArgs})`
    const result = await this.cdpManager.evaluateScript(session, script)
    return result as T
  }

  private ensureAvailable(): void {
    if (this.webContents.isDestroyed()) {
      throw new Error('Page is no longer available')
    }
  }

  private async ensureInteractiveReadyOrWait(
    action: string,
    timeoutMs: number = INTERACTIVE_READY_WAIT_TIMEOUT_MS,
    signal?: AbortSignal,
    cdpMethod?: string
  ): Promise<void> {
    signal?.throwIfAborted()
    this.ensureAvailable()

    if (this.activeJavaScriptDialog) {
      throw this.buildDialogBlockedError(
        cdpMethod ?? 'Runtime.evaluate',
        this.activeJavaScriptDialog
      )
    }

    if (this.interactiveReady) {
      return
    }

    if (this.awaitingMainFrameInteractive || this.status === BrowserPageStatus.Loading) {
      try {
        await this.waitForInteractiveReady(timeoutMs, signal)
      } catch (error) {
        if (!this.isInteractiveReadyTimeoutError(error)) {
          throw error
        }
      }

      if (this.interactiveReady) {
        return
      }

      if (this.activeJavaScriptDialog) {
        throw this.buildDialogBlockedError(
          cdpMethod ?? 'Runtime.evaluate',
          this.activeJavaScriptDialog
        )
      }

      if (await this.probeInteractiveReadiness(signal, cdpMethod)) {
        return
      }
    }

    if (this.activeJavaScriptDialog) {
      throw this.buildDialogBlockedError(
        cdpMethod ?? 'Runtime.evaluate',
        this.activeJavaScriptDialog
      )
    }

    throw this.buildNotReadyError(action)
  }

  private validateKeyInput(key: string, count: number): string {
    if (!Number.isInteger(count) || count <= 0) {
      throw new Error('pressKey count must be a positive integer')
    }

    const supportedKeysDescription =
      'Supported keys include: Enter, Space, Tab, ArrowUp/ArrowDown/ArrowLeft/ArrowRight, Backspace, digits 0-9, letters A-Z, function keys F1-F12, modifiers Shift/Control/Alt/Meta, or any single printable ASCII character (e.g., punctuation like `~!@#$%^&*()_+-={}[];:\\\'",.<>/?|`).'
    const rawKey = key
    const trimmedKey = rawKey.trim()
    if (!rawKey) {
      throw new Error(`Invalid key provided. ${supportedKeysDescription}`)
    }

    const namedKeys = new Map(
      [
        'Enter',
        'Space',
        'Tab',
        'Backspace',
        'Escape',
        'ArrowUp',
        'ArrowDown',
        'ArrowLeft',
        'ArrowRight',
        'Shift',
        'Control',
        'Alt',
        'Meta'
      ].map((value) => [value.toLowerCase(), value])
    )

    const singleCharCandidate =
      rawKey.length === 1 ? rawKey : trimmedKey.length === 1 ? trimmedKey : ''

    const lowerKey = trimmedKey.toLowerCase()
    const namedMatch = namedKeys.get(lowerKey)
    if (namedMatch) {
      return namedMatch
    }

    if (/^[a-z]$/i.test(trimmedKey)) {
      return trimmedKey.toUpperCase()
    }

    if (/^\d$/.test(trimmedKey)) {
      return trimmedKey
    }

    const functionKeyMatch = /^f(?:[1-9]|1[0-2])$/i.test(trimmedKey)
    if (functionKeyMatch) {
      return trimmedKey.toUpperCase()
    }

    if (
      singleCharCandidate.length === 1 &&
      /^[\x20-\x7E]$/.test(singleCharCandidate) // printable ASCII, includes space and punctuation
    ) {
      const char = singleCharCandidate
      return /^[a-z]$/i.test(char) ? char.toUpperCase() : char
    }

    throw new Error(`Unsupported key "${key}". ${supportedKeysDescription}`)
  }

  async waitForLoad(timeoutMs: number = 30000): Promise<void> {
    if (this.webContents.isDestroyed()) {
      throw new Error('WebContents destroyed')
    }

    if (this.fullReady && !this.webContents.isLoading()) {
      return
    }

    let settled = false
    let timeoutId: NodeJS.Timeout | null = null
    let onFinishLoad: (() => void) | null = null
    let onFailLoad: ((...args: any[]) => void) | null = null

    const cleanup = () => {
      if (timeoutId) {
        clearTimeout(timeoutId)
        timeoutId = null
      }
      if (onFinishLoad) {
        this.webContents.removeListener('did-finish-load', onFinishLoad)
      }
      if (onFailLoad) {
        this.webContents.removeListener('did-fail-load', onFailLoad as any)
      }
    }

    const settle = (handler: () => void) => {
      if (settled) return
      settled = true
      cleanup()
      handler()
    }

    try {
      await new Promise<void>((resolvePromise, rejectPromise) => {
        onFinishLoad = () => settle(resolvePromise)

        onFailLoad = (
          _event: unknown,
          errorCode: number,
          errorDescription: string,
          _validatedURL: string,
          isMainFrame: boolean
        ) => {
          if (!isMainFrame) {
            return
          }
          settle(() =>
            rejectPromise(new Error(`Navigation failed ${errorCode}: ${errorDescription}`))
          )
        }

        timeoutId = setTimeout(() => {
          settle(() => rejectPromise(new Error('Timed out waiting for page load')))
        }, timeoutMs)

        this.webContents.once('did-finish-load', onFinishLoad)
        this.webContents.once('did-fail-load', onFailLoad as any)
      })
    } catch (error) {
      if (!settled) {
        cleanup()
      }
      throw error
    }
  }

  destroy(): void {
    try {
      if (this.webContents.isDestroyed()) {
        return
      }

      const debuggerSession = this.webContents.debugger
      this.unbindDebuggerEvents()
      if (debuggerSession && debuggerSession.isAttached()) {
        debuggerSession.detach()
      }
    } catch (error) {
      if (!this.isDestroyedObjectError(error)) {
        console.warn(`[YoBrowser][${this.pageId}] failed to detach debugger:`, error)
      }
    } finally {
      this.sessionGeneration += 1
      this.isAttached = false
      this.inFlightSessionSetup = null
      this.abortPendingSessionSetup(new Error('CDP session detached before setup completed'))
      this.activeJavaScriptDialog = null
    }
  }

  private isDestroyedObjectError(error: unknown): boolean {
    return error instanceof Error && /Object has been destroyed/i.test(error.message)
  }

  private abortPendingSessionSetup(error: Error): void {
    const cancel = this.cancelPendingSessionSetup
    this.cancelPendingSessionSetup = null
    this.recoverPendingSessionOnDetach = null
    this.pendingSessionPromise = null
    cancel?.(error)
  }

  private detachIncompleteSession(): void {
    try {
      if (this.webContents.isDestroyed()) {
        return
      }
      const debuggerSession = this.webContents.debugger
      if (debuggerSession && debuggerSession.isAttached()) {
        debuggerSession.detach()
      }
    } catch (error) {
      if (!this.isDestroyedObjectError(error)) {
        console.warn(`[YoBrowser][${this.pageId}] failed to detach incomplete CDP session:`, error)
      }
    }
  }

  private launchInFlightSessionSetup(generation: number): {
    generation: number
    promise: Promise<unknown>
  } {
    const promise = Promise.resolve(this.cdpManager.createSession(this.webContents))
    const inFlight = { generation, promise }
    this.inFlightSessionSetup = inFlight

    void promise.then(
      () => {
        if (this.inFlightSessionSetup === inFlight) {
          this.inFlightSessionSetup = null
        }
        if (generation === this.sessionGeneration && !this.webContents.isDestroyed()) {
          this.isAttached = true
        }
      },
      () => {
        if (this.inFlightSessionSetup === inFlight) {
          this.inFlightSessionSetup = null
        }
      }
    )

    return inFlight
  }

  private startSessionSetup(): Promise<void> {
    let activeGeneration = this.sessionGeneration
    let setupPromise: Promise<void> | null = null
    let timeoutId: ReturnType<typeof setTimeout> | null = null
    let settled = false
    let recoveredFromRetained = false

    const clearSetupTimer = () => {
      if (timeoutId) {
        clearTimeout(timeoutId)
        timeoutId = null
      }
    }

    setupPromise = new Promise<void>((resolve, reject) => {
      const finish = (handler: () => void) => {
        if (settled) {
          return
        }
        settled = true
        clearSetupTimer()
        if (this.pendingSessionPromise === setupPromise) {
          this.pendingSessionPromise = null
          this.cancelPendingSessionSetup = null
          this.recoverPendingSessionOnDetach = null
        }
        handler()
      }

      const watchInFlight = (
        inFlight: { generation: number; promise: Promise<unknown> },
        allowFreshRetryOnFailure: boolean
      ) => {
        inFlight.promise.then(
          () => {
            if (inFlight.generation !== activeGeneration) {
              return
            }
            finish(() => {
              if (activeGeneration === this.sessionGeneration && !this.webContents.isDestroyed()) {
                this.isAttached = true
              }
              resolve()
            })
          },
          (error) => {
            if (settled || inFlight.generation !== activeGeneration) {
              return
            }

            if (allowFreshRetryOnFailure) {
              if (recoveredFromRetained) {
                return
              }
              if (activeGeneration !== this.sessionGeneration) {
                finish(() => reject(new Error('CDP session detached before setup completed')))
                return
              }
              if (this.webContents.isDestroyed()) {
                finish(() => reject(new Error('WebContents destroyed')))
                return
              }
              if (this.activeJavaScriptDialog) {
                const activeDialog = this.activeJavaScriptDialog
                finish(() => reject(this.buildDialogBlockedError('CDP.setup', activeDialog)))
                return
              }

              recoveredFromRetained = true
              this.recoverPendingSessionOnDetach = null
              console.warn(
                `[YoBrowser][${this.pageId}] retained CDP session setup failed; retrying fresh setup`,
                error
              )
              startFreshSetup()
              return
            }

            finish(() => {
              console.error(`[YoBrowser][${this.pageId}] failed to create CDP session`, error)
              reject(error)
            })
          }
        )
      }

      const startFreshSetup = () => {
        this.recoverPendingSessionOnDetach = null
        activeGeneration = this.sessionGeneration
        let freshInFlight: { generation: number; promise: Promise<unknown> }
        try {
          freshInFlight = this.launchInFlightSessionSetup(activeGeneration)
        } catch (error) {
          finish(() => {
            console.error(`[YoBrowser][${this.pageId}] failed to create CDP session`, error)
            reject(error)
          })
          return
        }
        watchInFlight(freshInFlight, false)
      }

      this.cancelPendingSessionSetup = (error: Error) => {
        finish(() => reject(error))
      }

      timeoutId = setTimeout(() => {
        const activeDialog = this.activeJavaScriptDialog
        finish(() => {
          if (activeDialog) {
            this.isAttached = false
            reject(
              this.buildDialogBlockedError('CDP.setup', activeDialog, CDP_SESSION_SETUP_TIMEOUT_MS)
            )
            return
          }

          if (activeGeneration === this.sessionGeneration) {
            this.sessionGeneration += 1
            this.isAttached = false
            if (this.inFlightSessionSetup?.generation === activeGeneration) {
              this.inFlightSessionSetup = null
            }
            this.detachIncompleteSession()
          }
          const timeoutError = new Error(
            `Timed out setting up CDP session after ${CDP_SESSION_SETUP_TIMEOUT_MS}ms.`
          )
          this.sessionSetupTimeoutErrors.add(timeoutError)
          reject(timeoutError)
        })
      }, CDP_SESSION_SETUP_TIMEOUT_MS)
      timeoutId.unref?.()

      const retainedInFlight =
        this.inFlightSessionSetup?.generation === activeGeneration
          ? this.inFlightSessionSetup
          : null
      if (retainedInFlight) {
        this.recoverPendingSessionOnDetach = () => {
          if (settled || recoveredFromRetained) {
            return
          }
          recoveredFromRetained = true
          this.recoverPendingSessionOnDetach = null
          if (this.webContents.isDestroyed()) {
            finish(() => reject(new Error('WebContents destroyed')))
            return
          }
          console.warn(
            `[YoBrowser][${this.pageId}] retained CDP session detached during setup; retrying fresh setup`
          )
          startFreshSetup()
        }
        watchInFlight(retainedInFlight, true)
        return
      }

      startFreshSetup()
    })

    void setupPromise.catch(() => undefined)
    if (!settled) {
      this.pendingSessionPromise = setupPromise
    } else {
      this.cancelPendingSessionSetup = null
      this.recoverPendingSessionOnDetach = null
    }
    return setupPromise
  }

  private async ensureSession(options?: { allowPendingAttached?: boolean }) {
    if (this.webContents.isDestroyed()) {
      throw new Error('WebContents destroyed')
    }

    // 安全检查：只有加载外部网页的 browser tab 才允许绑定 CDP
    const currentUrl = this.webContents.getURL()
    if (currentUrl.startsWith('local://')) {
      throw new Error('CDP is not allowed for local:// URLs')
    }

    this.bindDebuggerEvents()
    if (!this.isAttached) {
      if (options?.allowPendingAttached && this.webContents.debugger?.isAttached?.()) {
        return this.webContents.debugger
      }

      const pendingSession = this.pendingSessionPromise ?? this.startSessionSetup()
      await pendingSession
      if (this.webContents.isDestroyed()) {
        throw new Error('WebContents destroyed')
      }
      if (!this.isAttached) {
        throw new Error('CDP session detached before setup completed')
      }
    }
    return this.webContents.debugger
  }

  private bindDebuggerEvents(): void {
    if (this.debuggerListenersBound) {
      return
    }
    const debuggerSession = this.webContents.debugger as unknown as DebuggerEventEmitter | undefined
    if (typeof debuggerSession?.on !== 'function') {
      return
    }
    debuggerSession.on('message', this.onDebuggerMessage)
    debuggerSession.on('detach', this.onDebuggerDetach)
    this.debuggerListenersBound = true
  }

  private unbindDebuggerEvents(): void {
    if (!this.debuggerListenersBound) {
      return
    }
    const debuggerSession = this.webContents.debugger as unknown as DebuggerEventEmitter | undefined
    if (typeof debuggerSession?.removeListener === 'function') {
      debuggerSession.removeListener('message', this.onDebuggerMessage)
      debuggerSession.removeListener('detach', this.onDebuggerDetach)
    }
    this.debuggerListenersBound = false
  }

  private getRemainingTimeoutMs(deadline: number | null, fallbackTimeoutMs: number): number {
    if (deadline === null) {
      return fallbackTimeoutMs
    }
    return Math.max(0, deadline - Date.now())
  }

  private isDialogBlockedError(error: unknown): error is Error {
    return error instanceof Error && this.dialogBlockedErrors.has(error)
  }

  private async awaitCdpCommandResponse<T>(
    promise: Promise<T>,
    method: string,
    timeoutMs: number,
    signal?: AbortSignal,
    waitTimeoutMs: number = timeoutMs
  ): Promise<T> {
    void promise.catch(() => undefined)
    signal?.throwIfAborted()

    const hasTimeout = Number.isFinite(timeoutMs) && timeoutMs > 0
    if (hasTimeout && waitTimeoutMs <= 0) {
      throw this.buildCdpTimeoutError(method, timeoutMs)
    }

    return await new Promise<T>((resolve, reject) => {
      let settled = false
      let timeoutId: ReturnType<typeof setTimeout> | null = null

      const cleanup = () => {
        if (timeoutId) {
          clearTimeout(timeoutId)
          timeoutId = null
        }
        signal?.removeEventListener('abort', onAbort)
      }

      const settle = (handler: () => void) => {
        if (settled) return
        settled = true
        cleanup()
        handler()
      }

      const onAbort = () => {
        settle(() => {
          try {
            signal?.throwIfAborted()
          } catch (error) {
            reject(error)
            return
          }
          reject(new DOMException('Aborted', 'AbortError'))
        })
      }

      if (hasTimeout) {
        timeoutId = setTimeout(() => {
          settle(() => reject(this.buildCdpTimeoutError(method, timeoutMs)))
        }, waitTimeoutMs)
        timeoutId.unref?.()
      }

      signal?.addEventListener('abort', onAbort, { once: true })
      if (signal?.aborted) {
        onAbort()
        return
      }

      promise.then(
        (value) => settle(() => resolve(value)),
        (error) =>
          settle(() => {
            if (error instanceof Error && this.sessionSetupTimeoutErrors.has(error)) {
              reject(this.buildCdpTimeoutError(method, timeoutMs))
              return
            }
            reject(error)
          })
      )
    })
  }

  private buildDialogBlockedError(
    method: string,
    dialog: ActiveJavaScriptDialog,
    timeoutMs?: number
  ): Error {
    const preview =
      dialog.message.length > 200 ? `${dialog.message.slice(0, 200)}...` : dialog.message
    const prefix =
      timeoutMs != null
        ? `Timed out waiting for CDP command ${method} after ${timeoutMs}ms because a JavaScript ${dialog.type} dialog is open`
        : `Cannot run CDP command ${method} while a JavaScript ${dialog.type} dialog is open`
    const error = new Error(
      `${prefix} (${JSON.stringify(preview)}). Handle it first with Page.handleJavaScriptDialog.`
    )
    this.dialogBlockedErrors.add(error)
    return error
  }

  private buildCdpTimeoutError(method: string, timeoutMs: number): Error {
    if (this.activeJavaScriptDialog && !DIALOG_ALLOWED_CDP_METHODS.has(method)) {
      return this.buildDialogBlockedError(method, this.activeJavaScriptDialog, timeoutMs)
    }
    const hint =
      method === 'Page.captureScreenshot'
        ? ' The page compositor may be paused by a hidden view or an unhandled modal dialog.'
        : ''
    return new Error(`Timed out waiting for CDP command ${method} after ${timeoutMs}ms.${hint}`)
  }

  private beginMainFrameNavigation(url: string): void {
    const now = Date.now()
    this.url = url
    this.activeJavaScriptDialog = null
    this.awaitingMainFrameInteractive = true
    this.interactiveReady = false
    this.fullReady = false
    this.loadingStartedAt = now
    this.status = BrowserPageStatus.Loading
    this.updatedAt = now
  }

  private markNavigationError(error: unknown): void {
    this.awaitingMainFrameInteractive = false
    this.interactiveReady = false
    this.fullReady = false
    this.loadingStartedAt = null
    this.status = BrowserPageStatus.Error
    this.updatedAt = Date.now()
    console.error(`[YoBrowser][${this.pageId}] navigation failed`, {
      url: this.url,
      status: this.status,
      error
    })
  }

  private async waitForInteractiveReady(timeoutMs: number, signal?: AbortSignal): Promise<void> {
    signal?.throwIfAborted()
    if (this.interactiveReady) {
      return
    }

    this.ensureAvailable()

    await new Promise<void>((resolve, reject) => {
      let timeoutId: NodeJS.Timeout | null = null

      const cleanup = () => {
        if (timeoutId) {
          clearTimeout(timeoutId)
          timeoutId = null
        }
        this.webContents.removeListener('dom-ready', onDomReady)
        this.webContents.removeListener('did-fail-load', onFailLoad as any)
        this.webContents.removeListener('destroyed', onDestroyed)
        signal?.removeEventListener('abort', onAbort)
      }

      const onDomReady = () => {
        cleanup()
        resolve()
      }

      const onFailLoad = (
        _event: unknown,
        errorCode: number,
        errorDescription: string,
        _validatedURL: string,
        isMainFrame: boolean
      ) => {
        if (!isMainFrame) {
          return
        }
        cleanup()
        reject(new Error(`Navigation failed ${errorCode}: ${errorDescription}`))
      }

      const onDestroyed = () => {
        cleanup()
        reject(new Error('Page was destroyed before dom-ready'))
      }

      const onAbort = () => {
        cleanup()
        reject(signal?.reason ?? new DOMException('Aborted', 'AbortError'))
      }

      timeoutId = setTimeout(() => {
        cleanup()
        reject(new Error(`${INTERACTIVE_READY_TIMEOUT_MESSAGE_PREFIX} ${this.url}`))
      }, timeoutMs)

      this.webContents.once('dom-ready', onDomReady)
      this.webContents.on('did-fail-load', onFailLoad as any)
      this.webContents.once('destroyed', onDestroyed)
      signal?.addEventListener('abort', onAbort, { once: true })
      if (signal?.aborted) onAbort()
    })
  }

  private isInteractiveReadyTimeoutError(error: unknown): error is Error {
    return (
      error instanceof Error && error.message.startsWith(INTERACTIVE_READY_TIMEOUT_MESSAGE_PREFIX)
    )
  }

  private async probeInteractiveReadiness(
    signal?: AbortSignal,
    cdpMethod?: string
  ): Promise<boolean> {
    const commandLabel = cdpMethod ?? 'Runtime.evaluate'
    const probeTimeoutMs = INTERACTIVE_READY_WAIT_TIMEOUT_MS
    const deadline = Date.now() + probeTimeoutMs

    try {
      signal?.throwIfAborted()
      if (this.activeJavaScriptDialog) {
        throw this.buildDialogBlockedError(commandLabel, this.activeJavaScriptDialog)
      }

      const session = await this.awaitCdpCommandResponse(
        this.ensureSession(),
        commandLabel,
        probeTimeoutMs,
        signal,
        this.getRemainingTimeoutMs(deadline, probeTimeoutMs)
      )
      signal?.throwIfAborted()
      if (this.activeJavaScriptDialog) {
        throw this.buildDialogBlockedError(commandLabel, this.activeJavaScriptDialog)
      }

      const remainingTimeoutMs = this.getRemainingTimeoutMs(deadline, probeTimeoutMs)
      if (remainingTimeoutMs <= 0) {
        throw this.buildCdpTimeoutError(commandLabel, probeTimeoutMs)
      }

      const probe = (await this.awaitCdpCommandResponse(
        this.cdpManager.evaluateScript(
          session,
          `(() => {
          try {
            return {
              readyState: document.readyState,
              hasBody: Boolean(document.body),
              href: location.href
            }
          } catch {
            return null
          }
        })()`
        ),
        commandLabel,
        probeTimeoutMs,
        signal,
        remainingTimeoutMs
      )) as { readyState?: unknown; hasBody?: unknown; href?: unknown } | null
      signal?.throwIfAborted()

      const readyState = typeof probe?.readyState === 'string' ? probe.readyState : ''
      const hasBody = probe?.hasBody === true
      if (readyState !== 'interactive' && readyState !== 'complete') {
        return false
      }

      if (!hasBody) {
        return false
      }

      this.awaitingMainFrameInteractive = false
      this.interactiveReady = true
      this.lastInteractiveAt = Date.now()
      this.updatedAt = this.lastInteractiveAt
      if (typeof probe?.href === 'string' && probe.href) {
        this.url = probe.href
      }
      return true
    } catch (error) {
      signal?.throwIfAborted()
      if (this.isDialogBlockedError(error)) {
        throw error
      }
      if (this.activeJavaScriptDialog) {
        throw this.buildDialogBlockedError(commandLabel, this.activeJavaScriptDialog)
      }
      return false
    }
  }

  private buildNotReadyError(action: string): Error {
    const error = new Error(
      `YoBrowser page is not ready to ${action}. Retry this request. url=${this.url} status=${this.status}`
    )
    error.name = 'YoBrowserNotReadyError'
    Object.assign(error, {
      retryable: true,
      url: this.url,
      status: this.status,
      lastInteractiveAt: this.lastInteractiveAt,
      loadingStartedAt: this.loadingStartedAt
    })
    return error
  }

  private async withTimeout<T>(promise: Promise<T>, timeoutMs: number): Promise<T> {
    return await new Promise<T>((resolve, reject) => {
      const timeoutId = setTimeout(() => {
        reject(new Error(`Timed out waiting for page load: ${this.url}`))
      }, timeoutMs)

      promise.then(
        (value) => {
          clearTimeout(timeoutId)
          resolve(value)
        },
        (error) => {
          clearTimeout(timeoutId)
          reject(error)
        }
      )
    })
  }

  private bindLifecycleEvents(): void {
    this.webContents.on('did-start-navigation', (details) => {
      if (!details.isMainFrame || details.isSameDocument) {
        return
      }

      this.beginMainFrameNavigation(details.url || this.url)
    })

    this.webContents.on('did-navigate-in-page', (_event, url: string, isMainFrame: boolean) => {
      if (!isMainFrame) {
        return
      }

      this.url = url || this.url
      this.updatedAt = Date.now()
    })

    this.webContents.on('did-start-loading', () => {
      this.loadingStartedAt = Date.now()
      this.status = BrowserPageStatus.Loading
      this.updatedAt = this.loadingStartedAt
    })

    this.webContents.on('dom-ready', () => {
      const now = Date.now()
      this.awaitingMainFrameInteractive = false
      this.interactiveReady = true
      this.lastInteractiveAt = now
      this.updatedAt = now
      console.info(`[YoBrowser][${this.pageId}] page dom-ready`, {
        url: this.url,
        status: this.status
      })
    })

    this.webContents.on('did-stop-loading', () => {
      this.loadingStartedAt = null
      if (this.interactiveReady) {
        this.fullReady = true
        this.status = BrowserPageStatus.Ready
      }
      this.updatedAt = Date.now()
    })

    this.webContents.on('did-finish-load', () => {
      const now = Date.now()
      this.awaitingMainFrameInteractive = false
      this.interactiveReady = true
      this.lastInteractiveAt = now
      this.fullReady = true
      this.status = BrowserPageStatus.Ready
      this.title = this.webContents.getTitle() || this.url
      this.updatedAt = now
      console.info(`[YoBrowser][${this.pageId}] page did-finish-load`, {
        url: this.url,
        status: this.status
      })
    })

    this.webContents.on(
      'did-fail-load',
      (
        _event,
        errorCode: number,
        errorDescription: string,
        validatedURL: string,
        isMainFrame: boolean
      ) => {
        if (!isMainFrame || errorCode === -3) {
          return
        }

        this.url = validatedURL || this.url
        this.awaitingMainFrameInteractive = false
        this.interactiveReady = false
        this.fullReady = false
        this.loadingStartedAt = null
        this.status = BrowserPageStatus.Error
        this.updatedAt = Date.now()
        console.error(`[YoBrowser][${this.pageId}] navigation failed`, {
          url: this.url,
          status: this.status,
          errorCode,
          errorDescription
        })
      }
    )
  }

  toPageInfo(): BrowserPageInfo {
    return {
      id: this.pageId,
      url: this.url,
      title: this.title,
      favicon: this.favicon,
      status: this.status,
      createdAt: this.createdAt,
      updatedAt: this.updatedAt
    }
  }
}
