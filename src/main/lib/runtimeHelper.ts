import logger from '@shared/logger'
import { getHostPorts } from '@/host/runtime'
import * as path from 'path'

export class RuntimeHelper {
  private static instance: RuntimeHelper | null = null

  private constructor() {}

  public static getInstance(): RuntimeHelper {
    if (!RuntimeHelper.instance) {
      RuntimeHelper.instance = new RuntimeHelper()
    }
    return RuntimeHelper.instance
  }

  public expandPath(inputPath: string): string {
    let expandedPath = inputPath

    if (expandedPath.startsWith('~/') || expandedPath === '~') {
      const homeDir = getHostPorts().paths.getPath('home')
      expandedPath = expandedPath.replace('~', homeDir)
    }

    expandedPath = expandedPath.replace(/\$\{([^}]+)\}/g, (match, varName) => {
      return process.env[varName] || match
    })

    expandedPath = expandedPath.replace(/\$([A-Z_][A-Z0-9_]*)/g, (match, varName) => {
      return process.env[varName] || match
    })

    return expandedPath
  }

  public getDefaultPaths(homeDir: string): string[] {
    if (process.platform === 'darwin') {
      return [
        '/bin',
        '/usr/bin',
        '/usr/local/bin',
        '/usr/local/sbin',
        '/opt/homebrew/bin',
        '/opt/homebrew/sbin',
        '/usr/local/opt/node/bin',
        '/opt/local/bin',
        `${homeDir}/.cargo/bin`
      ]
    } else if (process.platform === 'linux') {
      return ['/bin', '/usr/bin', '/usr/local/bin', `${homeDir}/.cargo/bin`]
    } else {
      return [`${homeDir}\\.cargo\\bin`, `${homeDir}\\.local\\bin`]
    }
  }

  public isInstalledInSystemDirectory(): boolean {
    if (process.platform !== 'win32') {
      return false
    }

    const appPath = getHostPorts().paths.getAppPath()
    const normalizedPath = appPath.toLowerCase()

    const isSystemDir =
      normalizedPath.includes('program files') || normalizedPath.includes('program files (x86)')

    if (isSystemDir) {
      logger.info('[RuntimeHelper] Application is installed in system directory:', appPath)
    }

    return isSystemDir
  }

  public getUserNpmPrefix(): string | null {
    if (process.platform !== 'win32') {
      return null
    }

    const appDataPath = getHostPorts().paths.getPath('appData')
    return path.join(appDataPath, 'npm')
  }
}
