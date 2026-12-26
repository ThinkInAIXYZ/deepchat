import type { DeepchatBridge } from '@shared/contracts/bridge'
import * as routes from '@shared/contracts/routes/ocr.routes'
import { getDeepchatBridge } from './core'

export function createOcrClient(bridge: DeepchatBridge = getDeepchatBridge()) {
  async function getRuntimeStatus() {
    return await bridge.invoke(routes.ocrGetRuntimeStatusRoute.name, {})
  }

  async function clearCache() {
    return await bridge.invoke(routes.ocrClearCacheRoute.name, {})
  }

  return { getRuntimeStatus, clearCache }
}

export type OcrClient = ReturnType<typeof createOcrClient>
