import logger from '@shared/logger'
import { BrowserWindow, Menu, MenuItemConstructorOptions, WebContents, dialog, net } from 'electron'
import path from 'path'
import { loadSharp } from '@/lib/loadSharp'
import type { DeepchatEventPublisher } from '@shared/contracts/events'

interface ContextMenuOptions {
  webContents: WebContents
  publishEvent: DeepchatEventPublisher
  shouldShowMenu?: (event: Electron.Event, params: Electron.ContextMenuParams) => boolean
  labels?: Record<string, string>
  prepend?: (
    defaultActions: MenuItemConstructorOptions[],
    params: Electron.ContextMenuParams,
    webContents: WebContents
  ) => MenuItemConstructorOptions[]
  append?: (
    defaultActions: MenuItemConstructorOptions[],
    params: Electron.ContextMenuParams,
    webContents: WebContents
  ) => MenuItemConstructorOptions[]
  menu?: (
    defaultActions: MenuItemConstructorOptions[],
    params: Electron.ContextMenuParams,
    webContents: WebContents
  ) => MenuItemConstructorOptions[] | Menu
}

export default function contextMenu(options: ContextMenuOptions): () => void {
  const disposables: (() => void)[] = []
  let isDisposed = false

  logger.info('contextMenu: initializing context menu', options.webContents.id)

  if (!options.webContents) {
    console.error('contextMenu: WebContents parameter is missing')
    throw new Error('WebContents is required')
  }

  const handleContextMenu = (event: Electron.Event, params: Electron.ContextMenuParams) => {
    if (isDisposed) {
      return
    }

    if (
      typeof options.shouldShowMenu === 'function' &&
      options.shouldShowMenu(event, params) === false
    ) {
      return
    }

    let menuItems: MenuItemConstructorOptions[] = []

    if (params.mediaType === 'image') {
      menuItems.push({
        id: 'copyImage',
        label: options.labels?.copyImage || '复制图片',
        click: () => {
          options.webContents.copyImageAt(params.x, params.y)
          logger.info('contextMenu: copying image', params.srcURL)
        }
      })

      menuItems.push({
        id: 'saveImage',
        label: options.labels?.saveImage || '图片另存为...',
        click: async () => {
          try {
            let url = params.srcURL || ''
            logger.info('contextMenu: all params available:', Object.keys(params))
            logger.info('contextMenu: srcURL:', params.srcURL)
            logger.info('contextMenu: linkURL:', params.linkURL)
            logger.info('contextMenu: pageURL:', params.pageURL)

            if (!url && params.linkURL) {
              url = params.linkURL
            }
            if (!url && params.pageURL) {
              url = params.pageURL
            }

            logger.info('contextMenu: final url:', url)

            if (!url) {
              throw new Error('无法获取图片URL，请检查图片源')
            }

            let fileName = 'image.png'
            let imageBuffer: Buffer | null = null

            const isBase64 = url.startsWith('data:image/')
            if (!isBase64) {
              fileName = path.basename(url || 'image.png')
            } else {
              const mimeMatch = url.match(/^data:image\/([a-zA-Z0-9]+);base64,/)
              if (mimeMatch && mimeMatch[1]) {
                const ext = mimeMatch[1].toLowerCase()
                fileName = `image.${ext === 'jpeg' ? 'jpg' : ext}`
              }
            }

            const { canceled, filePath } = await dialog.showSaveDialog({
              defaultPath: fileName,
              filters: [
                { name: '图片', extensions: ['png', 'jpg', 'jpeg', 'gif', 'webp'] },
                { name: '所有文件', extensions: ['*'] }
              ]
            })

            if (canceled || !filePath) {
              return
            }

            logger.info('contextMenu: start saving pic', filePath)
            logger.info('contextMenu: source URL:', url)

            if (isBase64) {
              const base64Data = url.split(',')[1]
              if (!base64Data) {
                throw new Error('无效的base64图片数据')
              }
              imageBuffer = Buffer.from(base64Data, 'base64')
            } else {
              try {
                const response = await net.fetch(url)
                if (!response.ok) {
                  throw new Error(`下载图片失败: ${response.status}`)
                }
                imageBuffer = Buffer.from(await response.arrayBuffer())
              } catch (fetchError) {
                console.error('contextMenu: fetch failed, trying alternative methods:', fetchError)

                if (url.startsWith('file://')) {
                  const fs = require('fs').promises
                  const filePath = url.substring(7)
                  imageBuffer = await fs.readFile(filePath)
                } else if (url.startsWith('/') || url.match(/^[A-Za-z]:\\/)) {
                  const fs = require('fs').promises
                  imageBuffer = await fs.readFile(url)
                } else {
                  throw fetchError
                }
              }
            }

            if (!imageBuffer) {
              throw new Error('无法获取图片数据')
            }

            const fileExt = path.extname(filePath).toLowerCase().substring(1)

            const sharp = await loadSharp()
            const sharpInstance = sharp(imageBuffer)

            if (fileExt === 'jpg' || fileExt === 'jpeg') {
              await sharpInstance.jpeg({ quality: 90 }).toFile(filePath)
            } else if (fileExt === 'png') {
              await sharpInstance.png().toFile(filePath)
            } else if (fileExt === 'webp') {
              await sharpInstance.webp().toFile(filePath)
            } else if (fileExt === 'gif') {
              await sharpInstance.gif().toFile(filePath)
            } else {
              await sharpInstance.toFile(filePath)
            }

            logger.info('contextMenu: pic saved ', filePath)
          } catch (error) {
            console.error('contextMenu: pic save failed', error)
          }
        }
      })

      menuItems.push({ type: 'separator' })
    }

    if (params.isEditable) {
      const editFlags = params.editFlags
      if (editFlags.canCut && params.selectionText) {
        menuItems.push({
          id: 'cut',
          label: options.labels?.cut || '剪切',
          role: 'cut',
          enabled: true
        })
      }

      if (editFlags.canCopy && params.selectionText) {
        menuItems.push({
          id: 'copy',
          label: options.labels?.copy || '复制',
          role: 'copy',
          enabled: true
        })
      }

      if (editFlags.canPaste) {
        menuItems.push({
          id: 'paste',
          label: options.labels?.paste || '粘贴',
          role: 'paste',
          enabled: true
        })
      }
    } else if (params.selectionText) {
      menuItems.push({
        id: 'copy',
        label: options.labels?.copy || '复制',
        role: 'copy',
        enabled: true
      })

      menuItems.push({ type: 'separator' })

      menuItems.push({
        id: 'translate',
        label: options.labels?.translate || '翻译',
        click: () => {
          options.publishEvent('contextMenu.translateRequested', {
            text: params.selectionText,
            x: params.x,
            y: params.y
          })
        }
      })

      menuItems.push({
        id: 'askAI',
        label: options.labels?.askAI || '询问AI',
        click: () => {
          options.publishEvent('contextMenu.askAiRequested', {
            text: params.selectionText
          })
        }
      })
    }

    if (typeof options.prepend === 'function') {
      const prependItems = options.prepend(menuItems, params, options.webContents)
      menuItems = prependItems.concat(menuItems)
    }

    if (typeof options.append === 'function') {
      const appendItems = options.append(menuItems, params, options.webContents)
      menuItems = menuItems.concat(appendItems)
    }

    if (typeof options.menu === 'function') {
      const customMenu = options.menu(menuItems, params, options.webContents)

      if (Array.isArray(customMenu)) {
        menuItems = customMenu
      } else {
        const window = BrowserWindow.fromWebContents(options.webContents)
        if (window) {
          customMenu.popup({ window })
        }
        return
      }
    }

    menuItems = removeUnusedMenuItems(menuItems)

    if (menuItems.length > 0) {
      try {
        const menu = Menu.buildFromTemplate(menuItems)
        logger.info('contextMenu: displaying menu')
        const window = BrowserWindow.fromWebContents(options.webContents)
        if (window) {
          menu.popup({
            window,
            x: params.x,
            y: params.y
          })
        }
      } catch (error) {
        console.error('contextMenu: create error', error)
      }
    } else {
      console.warn('contextMenu: The menu will not be displayed')
    }
  }

  const removeUnusedMenuItems = (
    menuTemplate: MenuItemConstructorOptions[]
  ): MenuItemConstructorOptions[] => {
    let notDeletedPreviousElement: MenuItemConstructorOptions | undefined

    return menuTemplate
      .filter((menuItem): menuItem is MenuItemConstructorOptions => {
        return menuItem !== undefined && typeof menuItem === 'object' && menuItem.visible !== false
      })
      .filter((menuItem, index, array) => {
        const toDelete =
          menuItem.type === 'separator' &&
          (!notDeletedPreviousElement ||
            index === array.length - 1 ||
            array[index + 1].type === 'separator')

        notDeletedPreviousElement = toDelete ? notDeletedPreviousElement : menuItem
        return !toDelete
      })
  }

  const initialize = (webContents: WebContents) => {
    if (isDisposed) {
      return
    }

    try {
      webContents.on('context-menu', handleContextMenu)

      const cleanup = () => {
        webContents.removeListener('context-menu', handleContextMenu)
      }

      webContents.once('destroyed', cleanup)

      disposables.push(() => {
        webContents.removeListener('context-menu', handleContextMenu)
        webContents.removeListener('destroyed', cleanup)
      })
    } catch (error) {
      console.error('contextMenu: init error', error)
    }
  }

  initialize(options.webContents)

  return () => {
    if (isDisposed) {
      logger.info('contextMenu: already disposed, skipping cleanup')
      return
    }

    logger.info('contextMenu: starting cleanup')
    for (const dispose of disposables) {
      dispose()
    }

    disposables.length = 0
    isDisposed = true
    logger.info('contextMenu: cleanup completed')
  }
}
