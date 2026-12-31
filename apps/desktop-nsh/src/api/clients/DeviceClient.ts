import type { DeepchatBridge } from '@shared/contracts/bridge'
import * as routes from '@shared/contracts/routes/device.routes'
import * as events from '@shared/contracts/events/app-runtime.events'

import { getDeepchatBridge } from './core'
import { copyRuntimeImage, copyRuntimeText, readRuntimeClipboardText } from './runtime'

export function createDeviceClient(bridge: DeepchatBridge = getDeepchatBridge()) {
  async function getAppVersion() {
    const result = await bridge.invoke(routes.deviceGetAppVersionRoute.name, {})
    return result.version
  }

  async function getDeviceInfo() {
    const result = await bridge.invoke(routes.deviceGetInfoRoute.name, {})
    return result.info
  }

  async function selectDirectory() {
    return await bridge.invoke(routes.deviceSelectDirectoryRoute.name, {})
  }

  async function selectFiles(options?: {
    filters?: { name: string; extensions: string[] }[]
    multiple?: boolean
  }) {
    return await bridge.invoke(routes.deviceSelectFilesRoute.name, options ?? {})
  }

  async function restartApp() {
    return await bridge.invoke(routes.deviceRestartAppRoute.name, {})
  }

  async function resetDataByType(resetType: 'chat' | 'knowledge' | 'config' | 'all') {
    return await bridge.invoke(routes.deviceResetDataByTypeRoute.name, { resetType })
  }

  async function sanitizeSvgContent(svgContent: string) {
    const result = await bridge.invoke(routes.deviceSanitizeSvgRoute.name, { svgContent })
    return result.content
  }

  function copyText(text: string): void {
    copyRuntimeText(text)
  }

  function copyImage(image: string): void {
    copyRuntimeImage(image)
  }

  function readClipboardText(): Promise<string> {
    return readRuntimeClipboardText()
  }

  function onAccessibilityChanged(handler: (enabled: boolean) => void) {
    return bridge.on(events.appRuntimeAccessibilityChangedEvent.name, ({ enabled }) =>
      handler(enabled)
    )
  }

  return {
    onAccessibilityChanged,
    getAppVersion,
    getDeviceInfo,
    selectDirectory,
    selectFiles,
    restartApp,
    resetDataByType,
    sanitizeSvgContent,
    copyText,
    copyImage,
    readClipboardText
  }
}

export type DeviceClient = ReturnType<typeof createDeviceClient>
