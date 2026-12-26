import logger from '@shared/logger'
import { getBestMatchTranslation, shellResetTranslations } from '@shared/i18n'
import type { DeviceInfo, DeviceServicePort, DiskInfo, MemoryInfo } from '@shared/types/device'
import os from 'os'
import { exec } from 'child_process'
import { promisify } from 'util'
import fs from 'fs'
import path from 'path'
import { app, dialog } from 'electron'
import { svgSanitizer } from '../lib/svgSanitizer'
import { cacheImage, type CacheImageOptions } from '@/platform/imageCache'
const execAsync = promisify(exec)

export class DeviceService implements DeviceServicePort {
  static getDefaultHeaders(): Record<string, string> {
    const version = app.getVersion()
    return {
      'HTTP-Referer': 'https://deepchatai.cn',
      'X-Title': 'DeepChat',
      'User-Agent': `DeepChat/${version}`
    }
  }
  async getAppVersion(): Promise<string> {
    return app.getVersion()
  }

  async getDeviceInfo(): Promise<DeviceInfo> {
    const platform = process.platform
    const osVersion = os.release()

    let osVersionMetadata: Array<{ name: string; build: number }> = []

    if (platform === 'win32') {
      osVersionMetadata = [
        { name: 'Windows 11', build: 22000 },
        { name: 'Windows 10', build: 10240 },
        { name: 'Windows 8.1', build: 9600 },
        { name: 'Windows 8', build: 9200 }
      ]
    } else if (platform === 'darwin') {
      osVersionMetadata = [
        { name: 'macOS Tahoe', build: 25 },
        { name: 'macOS Sequoia', build: 24 },
        { name: 'macOS Sonoma', build: 23 },
        { name: 'macOS Ventura', build: 22 },
        { name: 'macOS Monterey', build: 21 },
        { name: 'macOS Big Sur', build: 20 }
      ]
    }

    return {
      accessibilitySupportEnabled:
        process.platform === 'linux' || app.isAccessibilitySupportEnabled(),
      platform,
      arch: process.arch,
      cpuModel: os.cpus()[0].model,
      totalMemory: os.totalmem(),
      osVersion,
      osVersionMetadata
    }
  }

  async getCPUUsage(): Promise<number> {
    const startMeasure = os.cpus().map((cpu) => cpu.times)

    await new Promise((resolve) => setTimeout(resolve, 100))

    const endMeasure = os.cpus().map((cpu) => cpu.times)

    const idleDifferences = endMeasure.map((end, i) => {
      const start = startMeasure[i]
      const idle = end.idle - start.idle
      const total =
        end.user -
        start.user +
        (end.nice - start.nice) +
        (end.sys - start.sys) +
        (end.irq - start.irq) +
        idle
      return 1 - idle / total
    })

    return (idleDifferences.reduce((sum, idle) => sum + idle, 0) / idleDifferences.length) * 100
  }

  async getMemoryUsage(): Promise<MemoryInfo> {
    const total = os.totalmem()
    const free = os.freemem()
    const used = total - free

    return {
      total,
      free,
      used
    }
  }

  async getDiskSpace(): Promise<DiskInfo> {
    if (process.platform === 'win32') {
      const { stdout } = await execAsync('wmic logicaldisk get size,freespace')
      const lines = stdout.trim().split('\n').slice(1)
      let total = 0
      let free = 0

      lines.forEach((line) => {
        const [freeSpace, size] = line.trim().split(/\s+/).map(Number)
        if (!isNaN(freeSpace) && !isNaN(size)) {
          free += freeSpace
          total += size
        }
      })

      return {
        total,
        free,
        used: total - free
      }
    } else {
      const { stdout } = await execAsync('df -k /')
      const [, line] = stdout.trim().split('\n')
      const [, total, , used, free] = line.split(/\s+/)

      return {
        total: parseInt(total) * 1024,
        free: parseInt(free) * 1024,
        used: parseInt(used) * 1024
      }
    }
  }

  async cacheImage(imageData: string, options?: CacheImageOptions): Promise<string> {
    return cacheImage(imageData, options)
  }

  async resetData(): Promise<void> {
    return new Promise((resolve, reject) => {
      const response = dialog.showMessageBoxSync({
        type: 'warning',
        buttons: ['确认', '取消'],
        defaultId: 0,
        message: '清除本地的所有数据',
        detail: '注意本操作会导致本地记录彻底删除，你确定么？'
      })
      if (response === 0) {
        try {
          const dbPath = path.join(app.getPath('userData'), 'app_db')
          const removeDirectory = (dirPath: string): void => {
            if (fs.existsSync(dirPath)) {
              fs.readdirSync(dirPath).forEach((file) => {
                const currentPath = path.join(dirPath, file)
                if (fs.lstatSync(currentPath).isDirectory()) {
                  removeDirectory(currentPath)
                } else {
                  fs.unlinkSync(currentPath)
                }
              })
              fs.rmdirSync(dirPath)
            }
          }
          removeDirectory(dbPath)

          app.relaunch()
          app.exit()
          resolve()
        } catch (err) {
          console.error('softReset failed')
          reject(err)
          return
        }
      }
    })
  }

  async resetDataByType(
    resetType: 'chat' | 'knowledge' | 'config' | 'all',
    locale?: string
  ): Promise<void> {
    try {
      const userDataPath = app.getPath('userData')
      const dimPath = path.join(userDataPath, 'dim')
      const shellPath = path.join(dimPath, 'exec-shell.json')
      const isDimDirectory = () => fs.lstatSync(dimPath, { throwIfNoEntry: false })?.isDirectory()

      const removeDirectory = (dirPath: string): void => {
        if (fs.existsSync(dirPath)) {
          fs.readdirSync(dirPath).forEach((file) => {
            const currentPath = path.join(dirPath, file)
            if (fs.lstatSync(currentPath).isDirectory()) {
              removeDirectory(currentPath)
            } else {
              fs.unlinkSync(currentPath)
            }
          })
          fs.rmdirSync(dirPath)
        }
      }

      const removeFile = (filePath: string): void => {
        if (fs.existsSync(filePath)) {
          fs.unlinkSync(filePath)
        }
      }

      switch (resetType) {
        case 'chat': {
          logger.info('Resetting chat data...')
          const appDbPath = path.join(userDataPath, 'app_db')
          if (fs.existsSync(appDbPath)) {
            for (const name of fs.readdirSync(appDbPath)) {
              if (
                /^(?:agent|chat)\.db(?:$|-(?:wal|shm|journal)$|\.(?:legacy-encrypted\.|migration-))/.test(
                  name
                )
              )
                fs.rmSync(path.join(appDbPath, name), { force: true })
            }
          }
          // Keep the current choice in place so startup won't migrate a stale desktop value.
          if (isDimDirectory() && fs.lstatSync(shellPath, { throwIfNoEntry: false })?.isFile()) {
            for (const entry of fs.readdirSync(dimPath)) {
              const file = path.join(dimPath, entry)
              if (path.relative(shellPath, file) === '') continue
              fs.rmSync(file, { recursive: true, force: true })
            }
          } else {
            fs.rmSync(dimPath, { recursive: true, force: true })
          }
          for (const name of fs.readdirSync(userDataPath)) {
            if (/^\.(?:dim-restore|sync-import)-[a-zA-Z0-9]+$/.test(name))
              fs.rmSync(path.join(userDataPath, name), { recursive: true, force: true })
          }
          for (const name of [
            'database-security.json',
            'sync-import-recovery.json',
            '.dim-replica-import.json'
          ])
            fs.rmSync(path.join(userDataPath, name), { force: true })
          break
        }

        case 'knowledge': {
          logger.info('Resetting knowledge base data...')
          const knowledgeDbPath = path.join(userDataPath, 'app_db', 'KnowledgeBase')
          logger.info('Removing knowledge base directory:', knowledgeDbPath)
          removeDirectory(knowledgeDbPath)
          break
        }

        case 'config': {
          logger.info('Resetting configuration files')
          // The settings window is gone. Retry the required file before touching other settings.
          for (;;) {
            try {
              if (isDimDirectory() && fs.lstatSync(shellPath, { throwIfNoEntry: false })) {
                fs.unlinkSync(shellPath)
              }
              break
            } catch (error) {
              if (await this.shouldRetryShellReset(locale)) continue
              app.exit(1)
              throw error
            }
          }

          const configFiles = [
            path.join(userDataPath, 'app-settings.json'),
            path.join(userDataPath, 'mcp-settings.json'),
            path.join(userDataPath, 'model-config.json'),
            path.join(userDataPath, 'custom_prompts.json')
          ]

          configFiles.forEach((filePath) => {
            try {
              removeFile(filePath)
              logger.info('Removed config file:', filePath)
            } catch (error) {
              console.warn('Failed to remove config file:', filePath, error)
            }
          })

          try {
            removeDirectory(path.join(userDataPath, 'provider_models'))
            logger.info('Removed provider_models directory')
          } catch (error) {
            console.warn('Failed to remove provider_models directory:', error)
          }

          break
        }

        case 'all': {
          logger.info('Performing complete reset of user data...')
          logger.info('Removing user data directory:', userDataPath)
          removeDirectory(userDataPath)
          break
        }

        default:
          throw new Error(`Unknown reset type: ${resetType}`)
      }

      await this.restartAppWithDelay()
    } catch (error) {
      console.error('resetDataByType failed:', error)
      throw error
    }
  }

  private async shouldRetryShellReset(locale?: string): Promise<boolean> {
    try {
      const labels = getBestMatchTranslation(locale ?? app.getLocale(), shellResetTranslations)
      const { response } = await dialog.showMessageBox({
        type: 'error',
        message: labels.message,
        detail: labels.detail,
        buttons: [labels.retry, labels.quit],
        defaultId: 0,
        cancelId: 1
      })
      return response === 0
    } catch (error) {
      console.error('Failed to show shell reset dialog:', error)
      return false
    }
  }

  private restartAppWithDelay(): Promise<void> {
    return new Promise((resolve, reject) => {
      setTimeout(() => {
        try {
          app.relaunch()
          app.exit()
          resolve()
        } catch (error) {
          console.error('重启失败:', error)
          reject(error)
        }
      }, 1000)
    })
  }

  async selectDirectory(): Promise<{ canceled: boolean; filePaths: string[] }> {
    return dialog.showOpenDialog({
      properties: ['openDirectory', 'createDirectory']
    })
  }

  async selectFiles(options?: {
    filters?: { name: string; extensions: string[] }[]
    multiple?: boolean
  }): Promise<{ canceled: boolean; filePaths: string[] }> {
    const properties: ('openFile' | 'multiSelections')[] = ['openFile']
    if (options?.multiple) {
      properties.push('multiSelections')
    }
    return dialog.showOpenDialog({
      properties,
      filters: options?.filters
    })
  }

  restartApp(): Promise<void> {
    logger.info('restartApp')
    app.relaunch()
    app.exit()
    return Promise.resolve()
  }

  async sanitizeSvgContent(svgContent: string): Promise<string | null> {
    try {
      logger.info('Sanitizing SVG content, length:', svgContent.length)
      logger.info('SVG preview:', svgContent.substring(0, 100) + '...')

      const sanitizedContent = svgSanitizer.sanitize(svgContent)

      if (sanitizedContent) {
        logger.info('SVG content sanitized successfully, output length:', sanitizedContent.length)
        logger.info('Comments preserved:', /<!--/.test(sanitizedContent))
        return sanitizedContent
      } else {
        console.warn('SVG content was rejected by sanitizer')
        logger.info('Debug: SVG starts with <svg:', svgContent.trim().startsWith('<svg'))
        logger.info('Debug: SVG contains dangerous content:', svgContent.includes('<script'))
        return null
      }
    } catch (error) {
      console.error('Error sanitizing SVG content:', error)
      return null
    }
  }
}
