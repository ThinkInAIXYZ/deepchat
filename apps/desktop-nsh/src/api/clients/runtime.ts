import * as routes from '@shared/contracts/routes/window.routes'
import { getDeepchatBridge } from './core'

export type RendererRuntimeApi = {
  copyText(text: string): void
  copyImage(image: string): void
  readClipboardText(): Promise<string>
  getPathForFile(file: unknown): string
  getPlatform?(): string
  getArch?(): string
  openExternal?(url: string): Promise<void>
  toRelativePath?(filePath: string, baseDir?: string): string
  formatPathForInput?(filePath: string): string
}

type RuntimeIdentity = {
  windowId: number | null
  webContentsId: number
}

let runtimeIdentityPromise: Promise<RuntimeIdentity> | null = null
let activeRuntimeApi: RendererRuntimeApi | null = null

export function setRendererRuntimeApi(api: RendererRuntimeApi | null): void {
  activeRuntimeApi = api
  runtimeIdentityPromise = null
}

function getRendererRuntimeApi(): RendererRuntimeApi {
  if (activeRuntimeApi) {
    return activeRuntimeApi
  }
  if (typeof window !== 'undefined' && window.api) {
    return window.api as unknown as RendererRuntimeApi
  }

  throw new Error('RendererRuntimeApi is not available')
}

async function getRuntimeIdentity(): Promise<RuntimeIdentity> {
  if (!runtimeIdentityPromise) {
    runtimeIdentityPromise = getDeepchatBridge()
      .invoke(routes.windowGetRuntimeIdentityRoute.name, {})
      .then((result) => ({
        windowId: result.windowId,
        webContentsId: result.webContentsId
      }))
      .catch((error) => {
        runtimeIdentityPromise = null
        throw error
      })
  }

  return await runtimeIdentityPromise
}

export function copyRuntimeText(text: string): void {
  getRendererRuntimeApi().copyText(text)
}

export function copyRuntimeImage(image: string): void {
  getRendererRuntimeApi().copyImage(image)
}

export function readRuntimeClipboardText(): Promise<string> {
  return getRendererRuntimeApi().readClipboardText()
}

export function getRuntimePathForFile(file: File): string {
  return getRendererRuntimeApi().getPathForFile(file) ?? ''
}

export async function getRuntimeWindowId(): Promise<number | null> {
  return (await getRuntimeIdentity()).windowId
}

export async function getRuntimeWebContentsId(): Promise<number | null> {
  return (await getRuntimeIdentity()).webContentsId
}

export function getRuntimePlatform(): string | undefined {
  return getRendererRuntimeApi().getPlatform?.()
}

export function getRuntimeArch(): string | undefined {
  return getRendererRuntimeApi().getArch?.()
}

export async function openRuntimeExternal(url: string): Promise<void> {
  const runtimeApi = getRendererRuntimeApi()
  if (!runtimeApi.openExternal) {
    throw new Error('window.api.openExternal is not available')
  }

  await runtimeApi.openExternal(url)
}

export function toRuntimeRelativePath(filePath: string, baseDir?: string): string {
  return getRendererRuntimeApi().toRelativePath?.(filePath, baseDir) ?? filePath
}

export function formatRuntimePathForInput(filePath: string): string {
  return getRendererRuntimeApi().formatPathForInput?.(filePath) ?? filePath
}
