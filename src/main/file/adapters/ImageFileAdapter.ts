import { BaseFileAdapter } from './BaseFileAdapter'
import fs from 'fs/promises'
import path from 'path'
import { probeImageMetadata, resizeImageToJpeg } from '@/platform/nativeImage'

export class ImageFileAdapter extends BaseFileAdapter {
  private maxFileSize: number
  imageMetadata: {
    width?: number
    height?: number
    format?: string
    compressWidth?: number
    compressHeight?: number
  } = {}

  constructor(filePath: string, maxFileSize: number) {
    super(filePath)
    this.maxFileSize = maxFileSize
  }

  protected getFileDescription(): string | undefined {
    return 'Image File'
  }

  private async extractImageMetadata(): Promise<void> {
    try {
      const metadata = await probeImageMetadata(this.filePath)
      this.imageMetadata = {
        width: metadata.width,
        height: metadata.height,
        format: metadata.format
      }
    } catch (error) {
      console.error('Error extracting image metadata:', error)
      this.imageMetadata.format = path.extname(this.filePath).substring(1).toLowerCase()
    }
  }

  public async getThumbnail(): Promise<string | undefined> {
    const resized = await resizeImageToJpeg(this.filePath, {
      maxWidth: 256,
      maxHeight: 256,
      quality: 70
    })
    return resized.dataUrl
  }

  public async getLLMContent(): Promise<string | undefined> {
    const stats = await fs.stat(this.filePath)
    if (stats.size > this.maxFileSize) {
      return undefined
    }

    await this.extractImageMetadata()

    const resized = await resizeImageToJpeg(this.filePath, {
      maxWidth: 1200,
      maxHeight: 1200,
      quality: 70
    })
    this.imageMetadata.compressWidth = resized.width ?? this.imageMetadata.width
    this.imageMetadata.compressHeight = resized.height ?? this.imageMetadata.height

    return resized.dataUrl
  }

  async getContent(): Promise<string | undefined> {
    return ''
  }
}
