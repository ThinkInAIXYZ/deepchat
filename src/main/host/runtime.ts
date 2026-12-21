import { spawn } from 'node:child_process'
import { EventEmitter } from 'node:events'
import * as fs from 'node:fs'
import * as os from 'node:os'
import * as path from 'node:path'
import { JsonFileStore } from './jsonFileStore'
import { createNodeWorkerForkPort } from './workerProcess'
import type {
  AppPathName,
  HostPorts,
  PowerEventName,
  SecretStorageBackend,
  StoreFactoryPort
} from './ports'

const HOST_PORTS_KEY = Symbol.for('deepchat.activeHostPorts')

type GlobalWithHostPorts = typeof globalThis & {
  [HOST_PORTS_KEY]?: HostPorts | null
}

function getActiveHostPortsSlot(): HostPorts | null {
  return (globalThis as GlobalWithHostPorts)[HOST_PORTS_KEY] ?? null
}

function setActiveHostPortsSlot(ports: HostPorts | null): void {
  ;(globalThis as GlobalWithHostPorts)[HOST_PORTS_KEY] = ports
}

export function resolveDefaultUserDataDir(): string {
  const override =
    process.env.DEEPCHAT_USER_DATA_DIR?.trim() || process.env.DEEPCHAT_E2E_USER_DATA_DIR?.trim()
  if (override) {
    return override
  }
  const home = os.homedir()
  if (process.platform === 'darwin') {
    return path.join(home, 'Library', 'Application Support', 'DeepChat')
  }
  if (process.platform === 'win32') {
    const appData = process.env.APPDATA || path.join(home, 'AppData', 'Roaming')
    return path.join(appData, 'DeepChat')
  }
  const configHome = process.env.XDG_CONFIG_HOME || path.join(home, '.config')
  return path.join(configHome, 'DeepChat')
}

function resolvePackageVersion(): string {
  if (process.env.DEEPCHAT_APP_VERSION?.trim()) {
    return process.env.DEEPCHAT_APP_VERSION.trim()
  }
  try {
    const pkgPath = path.resolve(process.cwd(), 'package.json')
    if (fs.existsSync(pkgPath)) {
      const parsed = JSON.parse(fs.readFileSync(pkgPath, 'utf8')) as { version?: string }
      if (typeof parsed.version === 'string' && parsed.version.trim()) {
        return parsed.version.trim()
      }
    }
  } catch {
    // ignore
  }
  return '0.0.0'
}

export function createJsonStoreFactory(getUserDataPath: () => string): StoreFactoryPort {
  return {
    createStore(options) {
      return new JsonFileStore({
        name: options.name,
        cwd: options.cwd ?? getUserDataPath(),
        defaults: options.defaults
      })
    }
  }
}

function openExternalViaSystem(target: string): Promise<void> {
  return new Promise((resolve, reject) => {
    const cmd =
      process.platform === 'darwin' ? 'open' : process.platform === 'win32' ? 'cmd' : 'xdg-open'
    const args = process.platform === 'win32' ? ['/c', 'start', '', target] : [target]
    const child = spawn(cmd, args, {
      detached: true,
      stdio: 'ignore'
    })
    child.on('error', reject)
    child.unref()
    resolve()
  })
}

export function createDefaultNodeHostPorts(overrides?: {
  userDataPath?: string
  appPath?: string
  resourcesPath?: string
  appVersion?: string
  isPackaged?: boolean
}): HostPorts {
  const userDataPath = overrides?.userDataPath ?? resolveDefaultUserDataDir()
  const appPath = overrides?.appPath ?? process.env.DEEPCHAT_APP_PATH?.trim() ?? process.cwd()
  const resourcesPath =
    overrides?.resourcesPath ??
    process.env.DEEPCHAT_RESOURCES_PATH?.trim() ??
    (process as NodeJS.Process & { resourcesPath?: string }).resourcesPath ??
    appPath
  const version = overrides?.appVersion ?? resolvePackageVersion()
  const packaged = overrides?.isPackaged ?? process.env.DEEPCHAT_PACKAGED === '1'
  const powerEmitter = new EventEmitter()
  const themeEmitter = new EventEmitter()
  let currentThemeSource: 'system' | 'light' | 'dark' = 'system'

  const getPath = (name: AppPathName): string => {
    const home = os.homedir()
    switch (name) {
      case 'userData':
        return userDataPath
      case 'home':
        return home
      case 'temp':
        return os.tmpdir()
      case 'appData':
        return path.dirname(userDataPath)
      case 'desktop':
        return path.join(home, 'Desktop')
      case 'documents':
        return path.join(home, 'Documents')
      case 'downloads':
        return path.join(home, 'Downloads')
      case 'logs':
        return path.join(userDataPath, 'logs')
      case 'exe':
        return process.execPath
      case 'sessionData':
        return userDataPath
      default:
        return userDataPath
    }
  }

  return {
    kind: 'node',
    paths: {
      getPath,
      getAppPath: () => appPath,
      getResourcesPath: () => resourcesPath,
      getVersion: () => version,
      getName: () => 'DeepChat',
      isPackaged: () => packaged,
      isDev: () => !packaged,
      getLocale: () => process.env.LANG?.split('.')[0]?.replace('_', '-') || 'en-US',
      getSystemLocale: () => process.env.LANG?.split('.')[0]?.replace('_', '-') || 'en-US',
      isAccessibilitySupportEnabled: () => false
    },
    secrets: {
      isEncryptionAvailable: () => false,
      encryptString: () => {
        throw new Error('Secret storage backend is not configured')
      },
      decryptString: () => {
        throw new Error('Secret storage backend is not configured')
      },
      getSelectedStorageBackend: (): SecretStorageBackend => 'unknown'
    },
    shell: {
      openExternal: (url) => openExternalViaSystem(url),
      openPath: async (targetPath) => {
        await openExternalViaSystem(targetPath)
        return ''
      },
      showItemInFolder: (targetPath) => {
        if (process.platform === 'darwin') {
          const child = spawn('open', ['-R', targetPath], { detached: true, stdio: 'ignore' })
          child.unref()
        } else {
          void openExternalViaSystem(path.dirname(targetPath))
        }
      },
      trashItem: async (targetPath) => {
        fs.rmSync(targetPath, { recursive: true, force: true })
      }
    },
    dialog: {
      showOpenDialog: async () => ({ canceled: true, filePaths: [] }),
      showSaveDialog: async () => ({ canceled: true }),
      showMessageBoxSync: () => 1,
      showMessageBox: async () => ({ response: 1 })
    },
    clipboard: {
      readText: () => '',
      writeText: () => {},
      writeImageBuffer: () => {}
    },
    power: {
      on: (event: PowerEventName, listener: () => void) => {
        powerEmitter.on(event, listener)
      },
      off: (event: PowerEventName, listener: () => void) => {
        powerEmitter.off(event, listener)
      }
    },
    theme: {
      get themeSource() {
        return currentThemeSource
      },
      set themeSource(value: 'system' | 'light' | 'dark') {
        currentThemeSource = value
        themeEmitter.emit('updated')
      },
      get shouldUseDarkColors() {
        return currentThemeSource === 'dark'
      },
      onUpdated: (listener) => {
        themeEmitter.on('updated', listener)
      }
    },
    workerFork: createNodeWorkerForkPort(),
    proxySession: null,
    lifecycle: {
      quit: () => {
        process.exit(0)
      },
      exit: (code = 0) => {
        process.exit(code)
      },
      relaunch: () => {},
      focus: () => {},
      setActivationPolicy: () => {},
      showDock: () => {},
      setAsDefaultProtocolClient: () => false,
      getLoginItemSettings: () => ({ openAtLogin: false }),
      setLoginItemSettings: () => {}
    },
    http: {
      fetch: (input, init) => globalThis.fetch(input, init)
    },
    stores: createJsonStoreFactory(() => getPath('userData'))
  }
}

export function setHostPorts(ports: HostPorts): void {
  setActiveHostPortsSlot(ports)
}

export function resetHostPorts(): void {
  setActiveHostPortsSlot(null)
}

export function getHostPorts(): HostPorts {
  let ports = getActiveHostPortsSlot()
  if (!ports) {
    ports = createDefaultNodeHostPorts()
    setActiveHostPortsSlot(ports)
  }
  return ports
}
