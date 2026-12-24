import { Clipboard, openUrl, platform, signal } from 'nsh'
import { currentWindow } from 'nsh/desktop'
import { CoreBridge, MediaBridge, SandboxServer, SecretMigration } from 'deepchat-native'
import type { DeepchatBridge } from '../../../../src/shared/contracts/bridge'
import {
  getDeepchatEventContract,
  hasDeepchatEventContract,
  type DeepchatEventName,
  type DeepchatEventPayload
} from '../../../../src/shared/contracts/events'
import {
  getDeepchatRouteContract,
  hasDeepchatRouteContract,
  type DeepchatRouteInput,
  type DeepchatRouteName,
  type DeepchatRouteOutput
} from '../../../../src/shared/contracts/routes'
import { setDeepchatBridge } from '../../../../src/renderer/api/core'
import { setRendererRuntimeApi } from '../../../../src/renderer/api/runtime'
import { ensureJitlessZod } from './sharedContracts'

export type CoreConnectionState = 'stopped' | 'starting' | 'unlock_required' | 'ready' | 'failed'

export interface CoreStatusInfo {
  state: CoreConnectionState
  pid: number | null
  socketPath: string | null
  userDataPath: string | null
  error: string | null
}

export interface CoreStartOptions {
  nodeExecutable?: string
  entryScript?: string
  userDataPath?: string
  appPath?: string
  resourcesPath?: string
  previewOrigin?: string
}

export interface HostRequestEnvelope {
  type: 'host_req'
  id: string
  method: string
  params?: unknown
}

export const coreStatus = signal<CoreStatusInfo>({
  state: 'stopped',
  pid: null,
  socketPath: null,
  userDataPath: null,
  error: null
})

/**
 * Strictly `true` only inside standalone offline preview/test entrypoints (`TestApp.tsx`).
 * Production (`App.tsx`) always keeps this `false` so Core failures or empty datasets
 * never fabricate fake replies, demo files, fake token metrics, or fake success toasts.
 */
export const offlinePreviewMode = signal(false)

type RawEventListener = (payload: unknown) => void
const eventListeners = new Map<string, Set<RawEventListener>>()
const hostRequestHandlers = new Set<(req: HostRequestEnvelope) => void>()

let nativeEventSubscribed = false
let nativeHostReqSubscribed = false
let installedBridge: DeepchatBridge | null = null

function parseStatusJson(raw: string): CoreStatusInfo {
  try {
    const parsed = JSON.parse(raw) as Partial<CoreStatusInfo>
    return {
      state: (parsed.state as CoreConnectionState) ?? 'stopped',
      pid: typeof parsed.pid === 'number' ? parsed.pid : null,
      socketPath: typeof parsed.socketPath === 'string' ? parsed.socketPath : null,
      userDataPath: typeof parsed.userDataPath === 'string' ? parsed.userDataPath : null,
      error: typeof parsed.error === 'string' ? parsed.error : null
    }
  } catch {
    return {
      state: 'failed',
      pid: null,
      socketPath: null,
      userDataPath: null,
      error: 'Invalid CoreBridge status JSON'
    }
  }
}

function resolveWindowNumericId(): number {
  try {
    const win = currentWindow()
    if (win?.id === 'settings') {
      return 2
    }
  } catch {
    // outside a window context
  }
  return 1
}

function ensureNativeEventSubscriptions(): void {
  if (!nativeEventSubscribed) {
    nativeEventSubscribed = true
    void CoreBridge.onEvent((eventJson) => {
      try {
        const frame = JSON.parse(eventJson) as {
          name?: string
          payload?: unknown
          channel?: string
        }
        const name = frame.name ?? frame.channel
        if (!name) return
        const listeners = eventListeners.get(name)
        if (!listeners || listeners.size === 0) return

        let payload = frame.payload
        if (name !== 'chat.stream.updated' && hasDeepchatEventContract(name)) {
          ensureJitlessZod()
          const contract = getDeepchatEventContract(name)
          payload = contract.payload.parse(payload)
        }
        for (const fn of Array.from(listeners)) {
          try {
            fn(payload)
          } catch (err) {
            console.error(`[NshBridge] event listener error for ${name}:`, err)
          }
        }
      } catch (err) {
        console.error('[NshBridge] failed to parse native event frame:', err)
      }
    })
  }

  if (!nativeHostReqSubscribed) {
    nativeHostReqSubscribed = true
    void CoreBridge.onHostRequest((requestJson) => {
      try {
        const req = JSON.parse(requestJson) as HostRequestEnvelope
        if (req.method === 'database.requestUnlock' || req.method === 'database.requestRecovery') {
          coreStatus.update((prev) => ({ ...prev, state: 'unlock_required' }))
        }
        for (const handler of Array.from(hostRequestHandlers)) {
          try {
            handler(req)
          } catch (err) {
            console.error('[NshBridge] host request handler error:', err)
          }
        }
      } catch (err) {
        console.error('[NshBridge] failed to parse host request:', err)
      }
    })
  }
}

export function onHostRequest(handler: (req: HostRequestEnvelope) => void): () => void {
  ensureNativeEventSubscriptions()
  hostRequestHandlers.add(handler)
  return () => {
    hostRequestHandlers.delete(handler)
  }
}

export function replyHostRequest(id: string, ok: boolean, payload: unknown): void {
  const serialized = typeof payload === 'string' && !ok ? payload : JSON.stringify(payload ?? {})
  CoreBridge.replyHostRequest(id, ok, serialized)
}

export function createNshDeepchatBridge(): DeepchatBridge {
  ensureJitlessZod()
  ensureNativeEventSubscriptions()

  return {
    async invoke<T extends DeepchatRouteName>(
      routeName: T,
      rawInput: DeepchatRouteInput<T>
    ): Promise<DeepchatRouteOutput<T>> {
      ensureJitlessZod()
      if (!hasDeepchatRouteContract(routeName)) {
        throw new Error(`Unknown deepchat route: ${routeName}`)
      }
      const contract = getDeepchatRouteContract(routeName)
      const validatedInput = contract.input.parse(rawInput ?? {})
      const rawOutput = await CoreBridge.invoke(
        routeName,
        JSON.stringify(validatedInput),
        resolveWindowNumericId()
      )
      const parsed = rawOutput ? JSON.parse(rawOutput) : {}
      return contract.output.parse(parsed) as DeepchatRouteOutput<T>
    },

    on<T extends DeepchatEventName>(
      eventName: T,
      listener: (payload: DeepchatEventPayload<T>) => void
    ): () => void {
      ensureNativeEventSubscriptions()
      let set = eventListeners.get(eventName)
      if (!set) {
        set = new Set()
        eventListeners.set(eventName, set)
      }
      const wrapped = listener as RawEventListener
      set.add(wrapped)
      return () => {
        set?.delete(wrapped)
        if (set && set.size === 0) {
          eventListeners.delete(eventName)
        }
      }
    }
  }
}

export function installNshApiBridge(): DeepchatBridge {
  if (!installedBridge) {
    installedBridge = createNshDeepchatBridge()
    setDeepchatBridge(installedBridge)
    setRendererRuntimeApi({
      copyText: (text: string) => {
        void Clipboard.writeText(text)
      },
      copyImage: (image: string) => {
        void Clipboard.writeImage(image)
      },
      readClipboardText: () => Clipboard.readText(),
      getPathForFile: (file: unknown) => {
        if (file && typeof file === 'object' && 'path' in file) {
          const p = (file as { path?: unknown }).path
          return typeof p === 'string' ? p : ''
        }
        return ''
      },
      getPlatform: () => {
        if (platform.os === 'macos') return 'darwin'
        if (platform.os === 'windows') return 'win32'
        return platform.os
      },
      getArch: () => {
        try {
          return CoreBridge.arch()
        } catch {
          return 'x64'
        }
      },
      openExternal: async (url: string) => {
        await openUrl(url)
      },
      toRelativePath: (filePath: string, baseDir?: string) => {
        if (baseDir && filePath.startsWith(baseDir)) {
          return filePath.slice(baseDir.length).replace(/^[/\\]+/, '')
        }
        return filePath
      },
      formatPathForInput: (filePath: string) => filePath
    })
  }
  return installedBridge
}

export async function bootstrapNshCore(options?: CoreStartOptions): Promise<CoreStatusInfo> {
  installNshApiBridge()
  coreStatus.update((prev) => ({ ...prev, state: 'starting', error: null }))
  try {
    const raw = await CoreBridge.start(JSON.stringify(options ?? {}))
    const parsed = parseStatusJson(raw)
    coreStatus.set(parsed)
    return parsed
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error)
    const failed: CoreStatusInfo = {
      state: 'failed',
      pid: null,
      socketPath: null,
      userDataPath: MediaBridge.defaultUserDataDir(),
      error: message
    }
    coreStatus.set(failed)
    throw error
  }
}

export async function shutdownNshCore(): Promise<void> {
  try {
    await CoreBridge.shutdown()
  } finally {
    coreStatus.set(parseStatusJson(CoreBridge.status()))
  }
}

export function refreshCoreStatus(): CoreStatusInfo {
  const snap = parseStatusJson(CoreBridge.status())
  coreStatus.set(snap)
  return snap
}

export function getHostArch(): string {
  try {
    return CoreBridge.arch()
  } catch {
    return 'x64'
  }
}

export async function showNativeOpenDialog(
  options: {
    title?: string
    defaultPath?: string
    properties?: Array<'openFile' | 'openDirectory' | 'multiSelections' | 'createDirectory'>
    filters?: Array<{ name: string; extensions: string[] }>
  } = {}
): Promise<{ canceled: boolean; filePaths: string[] }> {
  try {
    const fn = (
      CoreBridge as unknown as {
        showOpenDialog?: (optionsJson: string) => Promise<string>
      }
    ).showOpenDialog
    if (typeof fn !== 'function') {
      return { canceled: true, filePaths: [] }
    }
    const raw = await fn(JSON.stringify(options))
    const parsed = JSON.parse(raw) as { canceled?: boolean; filePaths?: string[] }
    return {
      canceled: Boolean(parsed.canceled),
      filePaths: Array.isArray(parsed.filePaths) ? parsed.filePaths : []
    }
  } catch {
    return { canceled: true, filePaths: [] }
  }
}

export async function showNativeSaveDialog(
  options: {
    title?: string
    defaultPath?: string
    filters?: Array<{ name: string; extensions: string[] }>
  } = {}
): Promise<{ canceled: boolean; filePath?: string }> {
  try {
    const fn = (
      CoreBridge as unknown as {
        showSaveDialog?: (optionsJson: string) => Promise<string>
      }
    ).showSaveDialog
    if (typeof fn !== 'function') {
      return { canceled: true }
    }
    const raw = await fn(JSON.stringify(options))
    const parsed = JSON.parse(raw) as { canceled?: boolean; filePath?: string }
    return {
      canceled: Boolean(parsed.canceled),
      filePath: typeof parsed.filePath === 'string' ? parsed.filePath : undefined
    }
  } catch {
    return { canceled: true }
  }
}

export function readUiPrefs(userDataPath?: string | null): string | null {
  const fn = (
    CoreBridge as unknown as {
      readUiPrefs?: (userDataPath?: string | null) => string
    }
  ).readUiPrefs
  if (typeof fn !== 'function') {
    return null
  }
  const raw = fn(userDataPath ?? null)
  return raw && raw.length > 0 ? raw : null
}

export function writeUiPrefs(content: string, userDataPath?: string | null): boolean {
  const fn = (
    CoreBridge as unknown as {
      writeUiPrefs?: (content: string, userDataPath?: string | null) => void
    }
  ).writeUiPrefs
  if (typeof fn !== 'function') {
    return false
  }
  fn(content, userDataPath ?? null)
  return true
}

export async function readGrantedFile(
  filePath: string,
  encoding: 'utf8' | 'base64' = 'utf8'
): Promise<string> {
  const fn = (
    CoreBridge as unknown as {
      readGrantedFile?: (path: string, encoding?: string | null) => Promise<string>
    }
  ).readGrantedFile
  if (typeof fn !== 'function') {
    throw new Error('Native granted file reader is unavailable')
  }
  return await fn(filePath, encoding)
}

export async function writeGrantedFile(filePath: string, content: string): Promise<void> {
  const fn = (
    CoreBridge as unknown as {
      writeGrantedFile?: (path: string, content: string) => Promise<void>
    }
  ).writeGrantedFile
  if (typeof fn !== 'function') {
    throw new Error('Native granted file writer is unavailable')
  }
  await fn(filePath, content)
}

export function registerSandboxHtmlView(
  viewId: string,
  html: string,
  csp: string
): { origin: string; url: string } | null {
  try {
    const fallbackOrigin = SandboxServer.origin()
    const raw = SandboxServer.registerView(viewId, 'html', html, csp)
    const trimmed = typeof raw === 'string' ? raw.trim() : ''
    if (!trimmed) return null
    if (trimmed.startsWith('http://') || trimmed.startsWith('https://')) {
      try {
        return { origin: new URL(trimmed).origin, url: trimmed }
      } catch {
        return { origin: fallbackOrigin, url: trimmed }
      }
    }
    const parsed = JSON.parse(trimmed) as { origin?: unknown; url?: unknown }
    const url = typeof parsed.url === 'string' ? parsed.url : null
    if (!url) return null
    let origin = typeof parsed.origin === 'string' ? parsed.origin : fallbackOrigin
    if (!origin) {
      try {
        origin = new URL(url).origin
      } catch {
        origin = fallbackOrigin
      }
    }
    return origin ? { origin, url } : null
  } catch {
    return null
  }
}

export { CoreBridge, MediaBridge, SandboxServer, SecretMigration }
