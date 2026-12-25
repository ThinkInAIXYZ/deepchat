import fs from 'node:fs/promises'
import { getHostPorts } from '@/host/runtime'

export interface NativeImageMetadata {
  width: number
  height: number
  format: string
}

export interface NativeThumbnailResult {
  buffer: Buffer
  dataUrl: string
  width: number
  height: number
}

export interface NativeOcrPreprocessResult {
  encoded: Buffer
  mimeType: 'image/bmp' | 'image/gif' | 'image/jpeg' | 'image/png' | 'image/tiff' | 'image/webp'
  width: number
  height: number
  strategy: 'bounded-960' | 'tiled-v1'
  preprocessingRevision: string
}

function getBridge() {
  const bridge = getHostPorts().nativeBridge
  return bridge?.isAvailable('infra_image') ? bridge : null
}

async function resolveInputBuffer(input: Buffer | string): Promise<Buffer> {
  return typeof input === 'string' ? await fs.readFile(input) : input
}

/**
 * Pure-JS image header parser used ONLY as a zero-dependency fallback when running
 * standalone unit tests without the Rust NSH host connected.
 */
export function parseImageHeaderFallback(bytes: Buffer): NativeImageMetadata | null {
  if (bytes.byteLength < 12) return null

  // PNG: 8-byte signature + IHDR chunk (width @ 16, height @ 20)
  if (
    bytes[0] === 0x89 &&
    bytes[1] === 0x50 &&
    bytes[2] === 0x4e &&
    bytes[3] === 0x47 &&
    bytes.byteLength >= 24
  ) {
    return {
      width: bytes.readUInt32BE(16),
      height: bytes.readUInt32BE(20),
      format: 'png'
    }
  }

  // GIF87a / GIF89a
  const sig6 = bytes.subarray(0, 6).toString('ascii')
  if (sig6 === 'GIF87a' || sig6 === 'GIF89a') {
    return {
      width: bytes.readUInt16LE(6),
      height: bytes.readUInt16LE(8),
      format: 'gif'
    }
  }

  // BMP
  if (bytes[0] === 0x42 && bytes[1] === 0x4d && bytes.byteLength >= 26) {
    const width = bytes.readInt32LE(18)
    const height = Math.abs(bytes.readInt32LE(22))
    if (width > 0 && height > 0) {
      return { width, height, format: 'bmp' }
    }
  }

  // WEBP
  if (
    bytes.subarray(0, 4).toString('ascii') === 'RIFF' &&
    bytes.subarray(8, 12).toString('ascii') === 'WEBP' &&
    bytes.byteLength >= 30
  ) {
    const chunk = bytes.subarray(12, 16).toString('ascii')
    if (chunk === 'VP8X') {
      const w = 1 + (bytes[24] | (bytes[25] << 8) | (bytes[26] << 16))
      const h = 1 + (bytes[27] | (bytes[28] << 8) | (bytes[29] << 16))
      return { width: w, height: h, format: 'webp' }
    }
    if (chunk === 'VP8 ' && bytes.byteLength >= 30) {
      return {
        width: bytes.readUInt16LE(26) & 0x3fff,
        height: bytes.readUInt16LE(28) & 0x3fff,
        format: 'webp'
      }
    }
    if (chunk === 'VP8L' && bytes.byteLength >= 25) {
      const b0 = bytes[21]
      const b1 = bytes[22]
      const b2 = bytes[23]
      const b3 = bytes[24]
      const w = 1 + (((b1 & 0x3f) << 8) | b0)
      const h = 1 + (((b3 & 0x0f) << 10) | (b2 << 2) | ((b1 & 0xc0) >> 6))
      return { width: w, height: h, format: 'webp' }
    }
  }

  // JPEG: scan SOF0/SOF1/SOF2 markers
  if (bytes[0] === 0xff && bytes[1] === 0xd8) {
    let offset = 2
    while (offset + 9 < bytes.byteLength) {
      if (bytes[offset] !== 0xff) {
        offset += 1
        continue
      }
      const marker = bytes[offset + 1]
      if (marker === 0xd9 || marker === 0xda) break
      if (marker === 0x01 || (marker >= 0xd0 && marker <= 0xd7)) {
        offset += 2
        continue
      }
      const segLen = bytes.readUInt16BE(offset + 2)
      if (segLen < 2) break
      if (
        (marker >= 0xc0 && marker <= 0xc3) ||
        (marker >= 0xc5 && marker <= 0xc7) ||
        (marker >= 0xc9 && marker <= 0xcb) ||
        (marker >= 0xcd && marker <= 0xcf)
      ) {
        if (offset + 9 <= bytes.byteLength) {
          return {
            height: bytes.readUInt16BE(offset + 5),
            width: bytes.readUInt16BE(offset + 7),
            format: 'jpeg'
          }
        }
      }
      offset += 2 + segLen
    }
  }

  return null
}

export async function probeImageMetadata(input: Buffer | string): Promise<NativeImageMetadata> {
  const bridge = getBridge()
  if (bridge) {
    const params =
      typeof input === 'string' ? { filePath: input } : { base64: input.toString('base64') }
    return await bridge.request<NativeImageMetadata>('image.metadata', params, {
      capability: 'infra_image'
    })
  }
  const bytes = await resolveInputBuffer(input)
  const parsed = parseImageHeaderFallback(bytes)
  if (!parsed) {
    throw new Error('Unable to read image metadata')
  }
  return parsed
}

export async function resizeImageToJpeg(
  input: Buffer | string,
  options: { maxWidth: number; maxHeight: number; quality?: number }
): Promise<NativeThumbnailResult> {
  const bridge = getBridge()
  if (bridge) {
    const params = {
      ...(typeof input === 'string' ? { filePath: input } : { base64: input.toString('base64') }),
      maxWidth: options.maxWidth,
      maxHeight: options.maxHeight,
      quality: options.quality ?? 70
    }
    const res = await bridge.request<{
      base64: string
      dataUrl: string
      width: number
      height: number
    }>('image.thumbnail', params, { capability: 'infra_image' })
    return {
      buffer: Buffer.from(res.base64, 'base64'),
      dataUrl: res.dataUrl,
      width: res.width,
      height: res.height
    }
  }
  const bytes = await resolveInputBuffer(input)
  const meta = parseImageHeaderFallback(bytes) ?? { width: 1, height: 1, format: 'jpeg' }
  const mime = meta.format === 'png' ? 'image/png' : 'image/jpeg'
  return {
    buffer: bytes,
    dataUrl: `data:${mime};base64,${bytes.toString('base64')}`,
    width: Math.min(meta.width, options.maxWidth),
    height: Math.min(meta.height, options.maxHeight)
  }
}

export async function preprocessOcrImageNative(
  bytes: Buffer
): Promise<NativeOcrPreprocessResult | null> {
  const bridge = getBridge()
  if (!bridge) {
    return null
  }
  const res = await bridge.request<{
    encodedBase64: string
    mimeType: NativeOcrPreprocessResult['mimeType']
    width: number
    height: number
    strategy: 'bounded-960' | 'tiled-v1'
    preprocessingRevision: string
  }>('image.preprocessOcr', { base64: bytes.toString('base64') }, { capability: 'infra_image' })
  return {
    encoded: Buffer.from(res.encodedBase64, 'base64'),
    mimeType: res.mimeType,
    width: res.width,
    height: res.height,
    strategy: res.strategy,
    preprocessingRevision: res.preprocessingRevision
  }
}

export async function addWatermarkNative(
  imageBuffer: Buffer,
  options: Record<string, unknown>
): Promise<Buffer> {
  const bridge = getBridge()
  if (!bridge) {
    return imageBuffer
  }
  const res = await bridge.request<{ base64: string }>(
    'image.watermark',
    { base64: imageBuffer.toString('base64'), options },
    { capability: 'infra_image' }
  )
  return Buffer.from(res.base64, 'base64')
}

export async function stitchImagesVerticallyNative(buffers: Buffer[]): Promise<Buffer> {
  if (buffers.length === 0) {
    throw new Error('No images to stitch')
  }
  if (buffers.length === 1) {
    return buffers[0]
  }
  const bridge = getBridge()
  if (!bridge) {
    return buffers[0]
  }
  const res = await bridge.request<{ base64: string }>(
    'image.stitchVertical',
    { imagesBase64: buffers.map((b) => b.toString('base64')) },
    { capability: 'infra_image' }
  )
  return Buffer.from(res.base64, 'base64')
}

export async function transformPreviewFrameNative(
  bytes: Buffer,
  options: { maxWidth: number; maxHeight: number; quality: number }
): Promise<{ data: Buffer; width: number; height: number }> {
  const bridge = getBridge()
  if (bridge) {
    const res = await bridge.request<{ base64: string; width: number; height: number }>(
      'image.previewFrame',
      {
        base64: bytes.toString('base64'),
        maxWidth: options.maxWidth,
        maxHeight: options.maxHeight,
        quality: options.quality
      },
      { capability: 'infra_image' }
    )
    return {
      data: Buffer.from(res.base64, 'base64'),
      width: res.width,
      height: res.height
    }
  }
  const meta = parseImageHeaderFallback(bytes)
  if (!meta) {
    throw new Error('invalid image buffer')
  }
  return {
    data: bytes,
    width: Math.min(meta.width, options.maxWidth),
    height: Math.min(meta.height, options.maxHeight)
  }
}
