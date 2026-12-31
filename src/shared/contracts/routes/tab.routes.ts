import { defineRouteContract, type } from '../common'
import type { Rectangle } from '../domainSchemas'

type TabWatermarkTexts = {
  brand?: string
  time?: string
  tip?: string
  model?: string
  provider?: string
}

type TabWatermarkConfig = {
  isDark?: boolean
  version?: string
  texts?: TabWatermarkTexts
}

export const tabCaptureCurrentAreaRoute = defineRouteContract({
  name: 'tab.captureCurrentArea',
  input: type<{ rect: Rectangle }>(),
  output: type<{ imageData: string | null }>()
})

export const tabStitchImagesWithWatermarkRoute = defineRouteContract({
  name: 'tab.stitchImagesWithWatermark',
  input: type<{ images: string[]; watermark?: TabWatermarkConfig }>(),
  output: type<{ imageData: string | null }>()
})
