import { randomUUID } from 'node:crypto'
import type {
  ClipboardPort,
  DialogPort,
  MessageBoxOptions,
  NativeBridgePort,
  OpenDialogOptions,
  PreviewOriginPort,
  SaveDialogOptions,
  ShellPort
} from '@/host/ports'
import type {
  DatabaseRecoveryPrompt,
  DatabaseStartupUiPort,
  DatabaseUnlockPrompt
} from '@/app/databaseStartup'
import type { DatabaseRecoveryChoice } from '@shared/contracts/databaseSecurity'
import {
  encodeFrame,
  type HeadlessHostCallbackRequestFrame,
  type HeadlessHostCallbackResponseFrame
} from './protocol'
import type { ConnectedHeadlessClient, HeadlessEventFanout } from './eventFanout'

const DEFAULT_CALLBACK_TIMEOUT_MS = 30_000
const INTERACTIVE_CALLBACK_TIMEOUT_MS = 10 * 60_000

interface PendingHostRequest {
  resolve: (value: unknown) => void
  reject: (error: Error) => void
  timer: ReturnType<typeof setTimeout>
  clientId: number
}

export class HeadlessHostCallbackClient {
  private readonly pending = new Map<string, PendingHostRequest>()

  constructor(private readonly fanout: HeadlessEventFanout) {}

  private pickHostClient(requiredCapability?: string): ConnectedHeadlessClient | null {
    const clients = this.fanout.listClients()
    if (clients.length === 0) {
      return null
    }
    if (requiredCapability) {
      const capable = clients.find((client) => client.capabilities.has(requiredCapability))
      if (capable) {
        return capable
      }
    }
    const hostCapable = clients.find((client) => client.capabilities.has('host_callbacks'))
    return hostCapable ?? clients[0]
  }

  hasHostClient(capability?: string): boolean {
    const client = this.pickHostClient(capability)
    if (!client) {
      return false
    }
    if (capability) {
      return client.capabilities.has(capability) || client.capabilities.has('host_callbacks')
    }
    return client.capabilities.has('host_callbacks')
  }

  async request<TResult = unknown>(
    method: string,
    params?: unknown,
    options?: { timeoutMs?: number; capability?: string }
  ): Promise<TResult> {
    const client = this.pickHostClient(options?.capability)
    if (!client || client.socket.destroyed || !client.socket.writable) {
      throw new Error(`No connected host client available for host callback "${method}"`)
    }

    const id = randomUUID()
    const frame: HeadlessHostCallbackRequestFrame = {
      type: 'host_req',
      id,
      method,
      params
    }

    const timeoutMs = options?.timeoutMs ?? DEFAULT_CALLBACK_TIMEOUT_MS

    return await new Promise<TResult>((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(id)
        reject(new Error(`Host callback "${method}" timed out after ${timeoutMs}ms`))
      }, timeoutMs)
      timer.unref?.()

      this.pending.set(id, {
        resolve: resolve as (value: unknown) => void,
        reject,
        timer,
        clientId: client.numericClientId
      })

      try {
        client.socket.write(encodeFrame(frame))
      } catch (error) {
        clearTimeout(timer)
        this.pending.delete(id)
        reject(error instanceof Error ? error : new Error(String(error)))
      }
    })
  }

  handleResponse(frame: HeadlessHostCallbackResponseFrame): void {
    const entry = this.pending.get(frame.id)
    if (!entry) {
      return
    }
    this.pending.delete(frame.id)
    clearTimeout(entry.timer)
    if (frame.ok) {
      entry.resolve(frame.result)
    } else {
      entry.reject(new Error(`${frame.error.code}: ${frame.error.message}`))
    }
  }

  rejectClientRequests(numericClientId: number, reason: string): void {
    for (const [id, entry] of this.pending.entries()) {
      if (entry.clientId === numericClientId) {
        this.pending.delete(id)
        clearTimeout(entry.timer)
        entry.reject(new Error(reason))
      }
    }
  }

  rejectAll(reason: string): void {
    for (const [id, entry] of this.pending.entries()) {
      this.pending.delete(id)
      clearTimeout(entry.timer)
      entry.reject(new Error(reason))
    }
  }

  createDialogPort(fallback: DialogPort): DialogPort {
    return {
      showOpenDialog: async (options: OpenDialogOptions) => {
        if (!this.hasHostClient('dialog')) {
          return await fallback.showOpenDialog(options)
        }
        return await this.request<{ canceled: boolean; filePaths: string[] }>(
          'dialog.showOpenDialog',
          options,
          { timeoutMs: INTERACTIVE_CALLBACK_TIMEOUT_MS, capability: 'dialog' }
        )
      },
      showSaveDialog: async (options: SaveDialogOptions) => {
        if (!this.hasHostClient('dialog')) {
          return await fallback.showSaveDialog(options)
        }
        return await this.request<{ canceled: boolean; filePath?: string }>(
          'dialog.showSaveDialog',
          options,
          { timeoutMs: INTERACTIVE_CALLBACK_TIMEOUT_MS, capability: 'dialog' }
        )
      },
      showMessageBoxSync: (options: MessageBoxOptions) => fallback.showMessageBoxSync(options),
      showMessageBox: async (options: MessageBoxOptions) => {
        if (!this.hasHostClient('dialog')) {
          return await fallback.showMessageBox(options)
        }
        return await this.request<{ response: number }>('dialog.showMessageBox', options, {
          timeoutMs: INTERACTIVE_CALLBACK_TIMEOUT_MS,
          capability: 'dialog'
        })
      }
    }
  }

  createShellPort(fallback: ShellPort): ShellPort {
    return {
      openExternal: async (url: string) => {
        if (!this.hasHostClient('shell')) {
          return await fallback.openExternal(url)
        }
        await this.request('shell.openExternal', { url }, { capability: 'shell' })
      },
      openPath: async (targetPath: string) => {
        if (!this.hasHostClient('shell')) {
          return await fallback.openPath(targetPath)
        }
        const res = await this.request<{ error?: string }>(
          'shell.openPath',
          { path: targetPath },
          { capability: 'shell' }
        )
        return res?.error ?? ''
      },
      showItemInFolder: (targetPath: string) => {
        if (!this.hasHostClient('shell')) {
          fallback.showItemInFolder(targetPath)
          return
        }
        void this.request(
          'shell.showItemInFolder',
          { path: targetPath },
          { capability: 'shell' }
        ).catch(() => fallback.showItemInFolder(targetPath))
      },
      trashItem: async (targetPath: string) => {
        if (!this.hasHostClient('shell')) {
          return await fallback.trashItem(targetPath)
        }
        await this.request('shell.trashItem', { path: targetPath }, { capability: 'shell' })
      }
    }
  }

  createClipboardPort(fallback: ClipboardPort): ClipboardPort {
    return {
      readText: () => fallback.readText(),
      writeText: (text: string) => {
        if (!this.hasHostClient('clipboard')) {
          fallback.writeText(text)
          return
        }
        void this.request('clipboard.writeText', { text }, { capability: 'clipboard' }).catch(
          () => {}
        )
      },
      writeImageBuffer: (buffer: Buffer) => {
        if (!this.hasHostClient('clipboard')) {
          fallback.writeImageBuffer(buffer)
          return
        }
        void this.request(
          'clipboard.writeImageBuffer',
          { base64: buffer.toString('base64') },
          { capability: 'clipboard' }
        ).catch(() => {})
      }
    }
  }

  createPreviewOriginPort(_baseOrigin?: string): PreviewOriginPort | undefined {
    return {
      // SandboxHttpServer only serves token-authenticated /view/<viewId>/<token>/... routes.
      // Never fabricate unauthenticated /workspace/... URLs on the sandbox origin (R19 / S03).
      resolveWorkspacePreviewUrl: () => null,
      registerSandboxView: async (params) => {
        if (!this.hasHostClient('sandbox_http')) {
          throw new Error('Host sandbox HTTP service is not connected')
        }
        return await this.request<{ origin: string; url: string }>('sandbox.registerView', params, {
          capability: 'sandbox_http'
        })
      },
      unregisterSandboxView: async (viewId) => {
        if (!this.hasHostClient('sandbox_http')) {
          return
        }
        await this.request('sandbox.unregisterView', { viewId }, { capability: 'sandbox_http' })
      }
    }
  }

  createNativeBridgePort(): NativeBridgePort {
    return {
      isAvailable: (capability?: string) => {
        if (!capability) {
          return this.hasHostClient()
        }
        return this.fanout.listClients().some((client) => client.capabilities.has(capability))
      },
      request: async <TResult = unknown>(
        method: string,
        params?: unknown,
        options?: { timeoutMs?: number; capability?: string }
      ): Promise<TResult> => await this.request<TResult>(method, params, options)
    }
  }

  createDatabaseStartupUiPort(): DatabaseStartupUiPort {
    return {
      requestDatabaseUnlock: async (request: DatabaseUnlockPrompt): Promise<string | null> => {
        if (!this.hasHostClient('database_unlock')) {
          return null
        }
        const result = await this.request<{ password?: string | null }>(
          'database.requestUnlock',
          request,
          { timeoutMs: INTERACTIVE_CALLBACK_TIMEOUT_MS, capability: 'database_unlock' }
        )
        return typeof result?.password === 'string' ? result.password : null
      },
      requestDatabaseRecovery: async (
        prompt: DatabaseRecoveryPrompt
      ): Promise<DatabaseRecoveryChoice | null> => {
        if (!this.hasHostClient('database_unlock')) {
          return null
        }
        const result = await this.request<{ choice?: DatabaseRecoveryChoice | null }>(
          'database.requestRecovery',
          prompt,
          { timeoutMs: INTERACTIVE_CALLBACK_TIMEOUT_MS, capability: 'database_unlock' }
        )
        return result?.choice ?? null
      }
    }
  }
}
