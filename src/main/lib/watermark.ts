import { addWatermarkNative } from '@/platform/nativeImage'

export interface WatermarkOptions {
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

export const addWatermarkToImage = async (
  imageBuffer: Buffer,
  options: WatermarkOptions = {}
): Promise<Buffer> => {
  try {
    return await addWatermarkNative(imageBuffer, options as Record<string, unknown>)
  } catch (error) {
    console.error('Error adding watermark:', error)
    return imageBuffer
  }
}
