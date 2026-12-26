import { BaseFileAdapter } from './BaseFileAdapter'
import fs from 'fs/promises'
import path from 'path'
import { loadSharp } from '@/lib/loadSharp'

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
      const sharp = await loadSharp()
      const metadata = await sharp(this.filePath).metadata()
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
    const sharp = await loadSharp()
    const compressedImage = await sharp(this.filePath)
      .resize(256, 256, {
        fit: 'inside',
        withoutEnlargement: true
      })
      .flatten({ background: '#ffffff' })
      .jpeg({
        quality: 70,
        mozjpeg: true
      })

    const buffer = await compressedImage.toBuffer()

    const base64ImageString = buffer.toString('base64')
    return `data:image/jpeg;base64,${base64ImageString}`
  }

  public async getLLMContent(): Promise<string | undefined> {
    const stats = await fs.stat(this.filePath)
    if (stats.size > this.maxFileSize) {
      return undefined
    }

    await this.extractImageMetadata()

    const sharp = await loadSharp()
    const compressedImage = await sharp(this.filePath)
      .resize(1200, 1200, {
        fit: 'inside',
        withoutEnlargement: true
      })
      .flatten({ background: '#ffffff' })
      .jpeg({
        quality: 70,
        mozjpeg: true
      })
    this.imageMetadata.compressWidth =
      (await compressedImage.metadata()).width ?? this.imageMetadata.width
    this.imageMetadata.compressHeight =
      (await compressedImage.metadata()).height ?? this.imageMetadata.height

    const buffer = await compressedImage.toBuffer()

    const base64ImageString = buffer.toString('base64')
    return `data:image/jpeg;base64,${base64ImageString}`
  }

  async getContent(): Promise<string | undefined> {
    return ''
  }
}
