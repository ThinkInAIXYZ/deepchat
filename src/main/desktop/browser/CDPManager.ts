import type { Debugger, WebContents } from 'electron'
import { ScreenshotOptions } from '@shared/types/browser'

export class CDPManager {
  private readonly attachTokens = new WeakMap<WebContents, number>()
  private readonly initializedTokens = new WeakMap<WebContents, number>()

  async createSession(webContents: WebContents): Promise<Debugger> {
    const session = webContents.debugger
    const currentToken = this.attachTokens.get(webContents)
    if (
      session.isAttached() &&
      currentToken !== undefined &&
      this.initializedTokens.get(webContents) === currentToken
    ) {
      return session
    }

    const token = (currentToken ?? 0) + 1
    this.attachTokens.set(webContents, token)
    this.initializedTokens.delete(webContents)

    if (!session.isAttached()) {
      session.attach('1.3')
    }

    try {
      await session.sendCommand('Page.enable')
      await session.sendCommand('DOM.enable')
      await session.sendCommand('Runtime.enable')
    } catch (error) {
      if (this.attachTokens.get(webContents) === token && session.isAttached()) {
        try {
          session.detach()
        } catch {
          // Ignore cleanup errors when detaching an incomplete session.
        }
      }
      throw error
    }

    if (this.attachTokens.get(webContents) === token && session.isAttached()) {
      this.initializedTokens.set(webContents, token)
    }

    return session
  }

  async navigate(session: Debugger, url: string): Promise<void> {
    await session.sendCommand('Page.navigate', { url })
  }

  async evaluateScript(session: Debugger, script: string): Promise<unknown> {
    const response = await session.sendCommand('Runtime.evaluate', {
      expression: script,
      returnByValue: true
    })
    if (response?.result?.value !== undefined) {
      return response.result.value
    }
    return response?.result ?? null
  }

  async captureScreenshot(session: Debugger, options?: ScreenshotOptions): Promise<string> {
    const params: Record<string, unknown> = { format: 'png' }
    if (options?.quality !== undefined) {
      params.quality = options.quality
    }
    if (options?.clip) {
      params.clip = { ...options.clip, scale: 1 }
    }
    const result = await session.sendCommand('Page.captureScreenshot', params)
    return (result?.data as string) || ''
  }

  async getDOM(session: Debugger, selector?: string): Promise<string> {
    const expression = selector
      ? `(() => {
        const node = document.querySelector(${JSON.stringify(selector)});
        if (!node) return '';
        return node.outerHTML;
      })()`
      : 'document.documentElement.outerHTML'

    const result = await session.sendCommand('Runtime.evaluate', {
      expression,
      returnByValue: true
    })

    if (result?.result?.value !== undefined) {
      return String(result.result.value)
    }

    return ''
  }
}
