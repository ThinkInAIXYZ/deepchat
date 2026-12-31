import type { DeepchatBridge } from '@shared/contracts/bridge'
import * as routes from '@shared/contracts/routes/tab.routes'
import { getDeepchatBridge } from './core'

export function createTabClient(bridge: DeepchatBridge = getDeepchatBridge()) {
  async function captureCurrentArea(rect: { x: number; y: number; width: number; height: number }) {
    const result = await bridge.invoke(routes.tabCaptureCurrentAreaRoute.name, { rect })
    return result.imageData
  }

  async function stitchImagesWithWatermark(
    images: string[],
    watermark?: {
      isDark?: boolean
      version?: string
      texts?: {
        brand?: string
        time?: string
        tip?: string
        model?: string
        provider?: string
      }
    }
  ) {
    const result = await bridge.invoke(routes.tabStitchImagesWithWatermarkRoute.name, {
      images,
      watermark
    })
    return result.imageData
  }

  return {
    captureCurrentArea,
    stitchImagesWithWatermark
  }
}

export type TabClient = ReturnType<typeof createTabClient>
