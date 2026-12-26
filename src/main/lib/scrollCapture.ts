import logger from '@shared/logger'
import { NativeImage, WebContentsView, nativeImage } from 'electron'
import { loadSharp } from '@/lib/loadSharp'

export interface ScrollCaptureOptions {
  hideElements?: string[]
  maxSegmentHeight?: number
  segmentDelay?: number
  isDark?: boolean
  version?: string
  texts?: {
    brand?: string
    time?: string
    tip?: string
  }
}

export interface ScrollCaptureRect {
  x: number
  y: number
  width: number
  height: number
}

export interface SegmentInfo {
  x: number
  y: number
  width: number
  height: number
  scrollY: number
  segmentIndex: number
}

export class ScrollCaptureManager {
  private view: WebContentsView
  private originalScrollPosition = { top: 0, left: 0 }
  private hiddenElements: string[] = []

  constructor(view: WebContentsView) {
    this.view = view
  }

  async captureScrollableArea(
    rect: ScrollCaptureRect,
    options: ScrollCaptureOptions = {}
  ): Promise<Buffer[]> {
    if (this.view.webContents.isDestroyed()) {
      throw new Error('WebContents is destroyed')
    }

    try {
      logger.info(`Starting scrollable capture for area:`, rect)

      const pageInfo = await this.getPageInfo()

      this.originalScrollPosition = {
        top: pageInfo.scrollTop,
        left: pageInfo.scrollLeft
      }

      if (options.hideElements && options.hideElements.length > 0) {
        await this.hideElements(options.hideElements)
      }

      const maxSegmentHeight = Math.floor(
        pageInfo.viewportHeight * (options.maxSegmentHeight || 0.8)
      )
      const segments = this.calculateSegments(rect, maxSegmentHeight)

      logger.info(`Splitting into ${segments.length} segments`)

      if (segments.length === 1) {
        return await this.captureSingleSegment(segments[0], options.segmentDelay || 200)
      }

      const segmentImages: Buffer[] = []
      for (const segment of segments) {
        logger.info(
          `Capturing segment ${segment.segmentIndex + 1}/${segments.length} at scroll position ${segment.scrollY}`
        )

        const images = await this.captureSingleSegment(segment, options.segmentDelay || 300)
        segmentImages.push(...images)
      }

      return segmentImages
    } finally {
      await this.cleanup()
    }
  }

  private async getPageInfo(): Promise<{
    viewportWidth: number
    viewportHeight: number
    scrollTop: number
    scrollLeft: number
    devicePixelRatio: number
  }> {
    return await this.view.webContents.executeJavaScript(`
      (function() {
        return {
          viewportWidth: window.innerWidth,
          viewportHeight: window.innerHeight,
          scrollTop: document.documentElement.scrollTop || document.body.scrollTop,
          scrollLeft: document.documentElement.scrollLeft || document.body.scrollLeft,
          devicePixelRatio: window.devicePixelRatio || 1
        }
      })()
    `)
  }

  private async hideElements(selectors: string[]): Promise<void> {
    logger.info(`Hiding elements:`, selectors)

    for (const selector of selectors) {
      const elementInfo = await this.view.webContents.executeJavaScript(`
        (function() {
          const elements = document.querySelectorAll('${selector}')
          const hiddenElements = []
          elements.forEach((el, index) => {
            if (el && el.style.display !== 'none' && el.style.visibility !== 'hidden') {
              const id = 'scroll-capture-hidden-' + Date.now() + '-' + index
              el.setAttribute('data-scroll-capture-id', id)
              el.setAttribute('data-scroll-capture-original-display', el.style.display || '')
              el.style.display = 'none'
              hiddenElements.push(id)
            }
          })
          return hiddenElements
        })()
      `)
      this.hiddenElements.push(...elementInfo)
    }
  }

  private calculateSegments(rect: ScrollCaptureRect, maxSegmentHeight: number): SegmentInfo[] {
    const segments: SegmentInfo[] = []
    let currentY = rect.y
    let segmentIndex = 0

    logger.info(
      `Calculating segments for rect: y=${rect.y}, height=${rect.height}, maxSegmentHeight=${maxSegmentHeight}`
    )

    while (currentY < rect.y + rect.height) {
      const remainingHeight = rect.y + rect.height - currentY
      const segmentHeight = Math.min(maxSegmentHeight, remainingHeight)

      const actualSegmentHeight = Math.min(segmentHeight, rect.y + rect.height - currentY)

      segments.push({
        x: rect.x,
        y: 0,
        width: rect.width,
        height: actualSegmentHeight,
        scrollY: currentY,
        segmentIndex: segmentIndex++
      })

      logger.info(`Segment ${segmentIndex}: scrollY=${currentY}, height=${actualSegmentHeight}`)

      currentY += actualSegmentHeight
    }

    logger.info(`Total segments calculated: ${segments.length}`)
    return segments
  }

  private async captureSingleSegment(segment: SegmentInfo, delay: number): Promise<Buffer[]> {
    await this.view.webContents.executeJavaScript(`
      window.scrollTo({
        top: ${segment.scrollY},
        left: ${this.originalScrollPosition.left},
        behavior: 'instant'
      })
    `)

    await new Promise((resolve) => setTimeout(resolve, delay))

    const captureRect = await this.view.webContents.executeJavaScript(`
      (function() {
        const currentScrollTop = document.documentElement.scrollTop || document.body.scrollTop;
        const targetY = ${segment.scrollY};
        const originalRectY = ${segment.scrollY};

        const relativeY = Math.max(0, originalRectY - currentScrollTop);

        return {
          x: ${segment.x},
          y: relativeY,
          width: ${segment.width},
          height: ${segment.height}
        };
      })()
    `)

    logger.info(`Segment ${segment.segmentIndex + 1} capture rect:`, captureRect)

    const segmentImage = await this.view.webContents.capturePage(captureRect)

    if (!segmentImage.isEmpty()) {
      return [segmentImage.toPNG()]
    } else {
      console.warn(`Segment ${segment.segmentIndex + 1} capture failed`)
      return []
    }
  }

  private async restoreHiddenElements(): Promise<void> {
    if (this.hiddenElements.length === 0) return

    await this.view.webContents.executeJavaScript(`
      (function() {
        const ids = ${JSON.stringify(this.hiddenElements)}
        ids.forEach(id => {
          const element = document.querySelector('[data-scroll-capture-id="' + id + '"]')
          if (element) {
            const originalDisplay = element.getAttribute('data-scroll-capture-original-display') || ''
            element.style.display = originalDisplay
            element.removeAttribute('data-scroll-capture-id')
            element.removeAttribute('data-scroll-capture-original-display')
          }
        })
      })()
    `)

    this.hiddenElements = []
  }

  private async restoreScrollPosition(): Promise<void> {
    await this.view.webContents.executeJavaScript(`
      window.scrollTo({
        top: ${this.originalScrollPosition.top},
        left: ${this.originalScrollPosition.left},
        behavior: 'instant'
      })
    `)
  }

  private async cleanup(): Promise<void> {
    await this.restoreHiddenElements()
    await this.restoreScrollPosition()
  }
}

export async function stitchImagesVertically(imageBuffers: Buffer[]): Promise<NativeImage> {
  if (imageBuffers.length === 0) {
    throw new Error('No images to stitch')
  }

  if (imageBuffers.length === 1) {
    return nativeImage.createFromBuffer(imageBuffers[0])
  }

  logger.info(`Starting to stitch ${imageBuffers.length} images using Sharp`)

  const sharp = await loadSharp()
  const imageInfos = await Promise.all(
    imageBuffers.map(async (buffer, index) => {
      try {
        const metadata = await sharp(buffer).metadata()
        logger.info(`Image ${index + 1} dimensions: ${metadata.width}x${metadata.height}`)
        return {
          buffer,
          width: metadata.width || 0,
          height: metadata.height || 0,
          index
        }
      } catch (error) {
        console.error(`Failed to get metadata for image ${index + 1}:`, error)
        throw error
      }
    })
  )

  const maxWidth = Math.max(...imageInfos.map((info) => info.width))
  const totalHeight = imageInfos.reduce((sum, info) => sum + info.height, 0)

  logger.info(`Stitched image dimensions: ${maxWidth}x${totalHeight}`)

  const canvas = sharp({
    create: {
      width: maxWidth,
      height: totalHeight,
      channels: 4,
      background: { r: 255, g: 255, b: 255, alpha: 1 }
    }
  })

  const composite: Array<{
    input: Buffer
    top: number
    left: number
  }> = []
  let currentTop = 0

  for (const imageInfo of imageInfos) {
    const left = Math.floor((maxWidth - imageInfo.width) / 2)

    composite.push({
      input: imageInfo.buffer,
      top: currentTop,
      left: left
    })

    logger.info(`Image ${imageInfo.index + 1} will be placed at position (${left}, ${currentTop})`)
    currentTop += imageInfo.height
  }

  const stitchedBuffer = await canvas.composite(composite).png().toBuffer()

  const stitchedImage = nativeImage.createFromBuffer(stitchedBuffer)

  logger.info(`Successfully stitched ${imageBuffers.length} images using Sharp`)
  return stitchedImage
}
