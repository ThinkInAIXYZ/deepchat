import * as electron from 'electron'
import * as electronToolkitUtils from '@electron-toolkit/utils'
import * as electronUpdaterModule from 'electron-updater'
import type { UtilityProcess } from 'electron'
import { createJsonStoreFactory, setHostPorts } from './runtime'
import type {
  AppPathName,
  HostPorts,
  ManagedWorker,
  SecretStorageBackend,
  UpdaterBackendPort,
  WorkerForkOptions
} from './ports'

function readElectron<K extends keyof typeof electron>(key: K): (typeof electron)[K] | undefined {
  try {
    return electron[key]
  } catch {
    return undefined
  }
}

function wrapElectronUtilityProcess(child: UtilityProcess): ManagedWorker {
  return child as unknown as ManagedWorker
}

function resolveElectronAutoUpdater(): UpdaterBackendPort | null {
  try {
    const mod = electronUpdaterModule as unknown as {
      autoUpdater?: UpdaterBackendPort
      default?: { autoUpdater?: UpdaterBackendPort }
    }
    return mod.default?.autoUpdater ?? mod.autoUpdater ?? null
  } catch {
    return null
  }
}

export function createElectronHostPorts(): HostPorts {
  return {
    kind: 'electron',
    paths: {
      getPath: (name: AppPathName) => {
        const appRef = readElectron('app')
        return appRef!.getPath(name as Parameters<typeof electron.app.getPath>[0])
      },
      getAppPath: () => readElectron('app')!.getAppPath(),
      getResourcesPath: () => process.resourcesPath,
      getVersion: () => readElectron('app')!.getVersion(),
      getName: () => readElectron('app')!.getName(),
      isPackaged: () => Boolean(readElectron('app')?.isPackaged),
      isDev: () => {
        try {
          return Boolean(electronToolkitUtils.is?.dev)
        } catch {
          return !readElectron('app')?.isPackaged
        }
      },
      getLocale: () => {
        const appRef = readElectron('app')
        return typeof appRef?.getLocale === 'function' ? appRef.getLocale() : 'en-US'
      },
      getSystemLocale: () => {
        const appRef = readElectron('app')
        if (typeof appRef?.getSystemLocale === 'function') {
          return appRef.getSystemLocale()
        }
        return typeof appRef?.getLocale === 'function' ? appRef.getLocale() : 'en-US'
      },
      isAccessibilitySupportEnabled: () => {
        const appRef = readElectron('app')
        return typeof appRef?.isAccessibilitySupportEnabled === 'function'
          ? appRef.isAccessibilitySupportEnabled()
          : false
      },
      getFileIconDataUrl: async (filePath: string) => {
        const appRef = readElectron('app')
        if (typeof appRef?.getFileIcon !== 'function') {
          return undefined
        }
        const icon = await appRef.getFileIcon(filePath, { size: 'normal' }).catch(() => null)
        return icon && !icon.isEmpty() ? icon.toDataURL() : undefined
      }
    },
    secrets: {
      isEncryptionAvailable: () => {
        const safeStorageRef = readElectron('safeStorage')
        return typeof safeStorageRef?.isEncryptionAvailable === 'function'
          ? safeStorageRef.isEncryptionAvailable()
          : false
      },
      encryptString: (value: string) => readElectron('safeStorage')!.encryptString(value),
      decryptString: (value: Buffer) => readElectron('safeStorage')!.decryptString(value),
      getSelectedStorageBackend: (): SecretStorageBackend => {
        const safeStorageRef = readElectron('safeStorage')
        if (typeof safeStorageRef?.getSelectedStorageBackend === 'function') {
          return safeStorageRef.getSelectedStorageBackend() as SecretStorageBackend
        }
        return process.platform === 'darwin'
          ? 'keychain'
          : process.platform === 'win32'
            ? 'dpapi'
            : 'unknown'
      }
    },
    shell: {
      openExternal: (url) => readElectron('shell')!.openExternal(url),
      openPath: (targetPath) => readElectron('shell')!.openPath(targetPath),
      showItemInFolder: (targetPath) => readElectron('shell')!.showItemInFolder(targetPath),
      trashItem: (targetPath) => readElectron('shell')!.trashItem(targetPath)
    },
    dialog: {
      showOpenDialog: (options) =>
        readElectron('dialog')!.showOpenDialog(
          options as Parameters<typeof electron.dialog.showOpenDialog>[0]
        ),
      showSaveDialog: (options) =>
        readElectron('dialog')!.showSaveDialog(
          options as Parameters<typeof electron.dialog.showSaveDialog>[0]
        ),
      showMessageBoxSync: (options) =>
        readElectron('dialog')!.showMessageBoxSync(
          options as Parameters<typeof electron.dialog.showMessageBoxSync>[0]
        ),
      showMessageBox: (options) =>
        readElectron('dialog')!.showMessageBox(
          options as Parameters<typeof electron.dialog.showMessageBox>[0]
        )
    },
    clipboard: {
      readText: () => readElectron('clipboard')!.readText(),
      writeText: (text) => readElectron('clipboard')!.writeText(text),
      writeImageBuffer: (buffer) => {
        const nativeImageRef = readElectron('nativeImage')
        const clipboardRef = readElectron('clipboard')
        if (!nativeImageRef || !clipboardRef) {
          return
        }
        const image = nativeImageRef.createFromBuffer(buffer)
        if (!image.isEmpty()) {
          clipboardRef.writeImage(image)
        }
      }
    },
    power: {
      on: (event, listener) => {
        const pm = readElectron('powerMonitor')
        if (!pm || typeof pm.on !== 'function') {
          return
        }
        if (event === 'resume') {
          pm.on('resume', listener)
        } else if (event === 'suspend') {
          pm.on('suspend', listener)
        } else {
          pm.on('unlock-screen', listener)
        }
      },
      off: (event, listener) => {
        const pm = readElectron('powerMonitor')
        if (!pm || typeof pm.off !== 'function') {
          return
        }
        if (event === 'resume') {
          pm.off('resume', listener)
        } else if (event === 'suspend') {
          pm.off('suspend', listener)
        } else {
          pm.off('unlock-screen', listener)
        }
      }
    },
    theme: {
      get themeSource() {
        return readElectron('nativeTheme')?.themeSource ?? 'system'
      },
      set themeSource(value: 'system' | 'light' | 'dark') {
        const nt = readElectron('nativeTheme')
        if (nt) {
          nt.themeSource = value
        }
      },
      get shouldUseDarkColors() {
        return Boolean(readElectron('nativeTheme')?.shouldUseDarkColors)
      },
      onUpdated: (listener) => {
        const nt = readElectron('nativeTheme')
        if (typeof nt?.on === 'function') {
          nt.on('updated', listener)
        }
      }
    },
    workerFork: {
      fork(modulePath: string, args: string[], options?: WorkerForkOptions): ManagedWorker {
        const child = readElectron('utilityProcess')!.fork(modulePath, args, {
          serviceName: options?.serviceName,
          stdio: options?.stdio,
          env: options?.env,
          cwd: options?.cwd
        })
        return wrapElectronUtilityProcess(child)
      }
    },
    proxySession: {
      setProxy: (config) => {
        const sess = readElectron('session')
        if (!sess?.defaultSession?.setProxy) {
          return Promise.resolve()
        }
        return sess.defaultSession.setProxy(
          config as Parameters<typeof electron.session.defaultSession.setProxy>[0]
        )
      },
      resolveProxy: (url) => {
        const sess = readElectron('session')
        if (!sess?.defaultSession?.resolveProxy) {
          return Promise.resolve('DIRECT')
        }
        return sess.defaultSession.resolveProxy(url)
      }
    },
    lifecycle: {
      quit: () => readElectron('app')?.quit?.(),
      exit: (code) => readElectron('app')?.exit?.(code),
      relaunch: (options) => readElectron('app')?.relaunch?.(options),
      focus: (options) => {
        const appRef = readElectron('app')
        if (typeof appRef?.focus === 'function') {
          appRef.focus(options ? { steal: Boolean(options.steal) } : undefined)
        }
      },
      setActivationPolicy: (policy) => {
        const darwinApp = readElectron('app') as
          | (typeof electron.app & {
              setActivationPolicy?: (value: 'regular' | 'accessory' | 'prohibited') => void
            })
          | undefined
        darwinApp?.setActivationPolicy?.(policy)
      },
      showDock: () => {
        readElectron('app')?.dock?.show()
      },
      setAsDefaultProtocolClient: (protocol, execPath, args) => {
        const appRef = readElectron('app')
        if (typeof appRef?.setAsDefaultProtocolClient !== 'function') {
          return false
        }
        if (execPath && args) {
          return appRef.setAsDefaultProtocolClient(protocol, execPath, args)
        }
        return appRef.setAsDefaultProtocolClient(protocol)
      },
      getLoginItemSettings: () =>
        readElectron('app')?.getLoginItemSettings?.() ?? { openAtLogin: false },
      setLoginItemSettings: (settings) => readElectron('app')?.setLoginItemSettings?.(settings)
    },
    http: {
      fetch: (input, init) => {
        const netRef = readElectron('net')
        if (typeof netRef?.fetch === 'function') {
          return netRef.fetch(typeof input === 'string' ? input : input.toString(), init)
        }
        return globalThis.fetch(input, init)
      }
    },
    stores: createJsonStoreFactory(() => readElectron('app')!.getPath('userData')),
    authWindow: {
      openOAuthPopup(options) {
        const BrowserWindowCtor = readElectron('BrowserWindow')!
        const win = new BrowserWindowCtor({
          width: options.width ?? 520,
          height: options.height ?? 700,
          show: false,
          autoHideMenuBar: true,
          title: options.title,
          webPreferences: {
            nodeIntegration: false,
            contextIsolation: true,
            webSecurity: true
          }
        })
        win.webContents.on('will-navigate', (event, url) => {
          if (options.isAllowedNavigation && !options.isAllowedNavigation(url)) {
            event.preventDefault()
          }
        })
        win.webContents.setWindowOpenHandler(({ url }) => {
          if (!options.isAllowedNavigation || options.isAllowedNavigation(url)) {
            options.onNavigate?.(url)
          }
          return { action: 'deny' }
        })
        win.webContents.on('will-redirect', (_event, url) => {
          options.onNavigate?.(url)
        })
        win.webContents.on('did-navigate', (_event, url) => {
          options.onNavigate?.(url)
        })
        win.webContents.on('did-fail-load', (_event, errorCode, errorDescription) => {
          options.onLoadFailed?.(errorCode, errorDescription)
        })
        win.on('closed', () => {
          options.onClosed?.()
        })
        void win.loadURL(options.url)
        win.show()
        return {
          close: () => {
            if (!win.isDestroyed()) {
              win.close()
            }
          },
          isDestroyed: () => win.isDestroyed()
        }
      },
      openHtmlPopup(options) {
        const BrowserWindowCtor = readElectron('BrowserWindow')!
        const win = new BrowserWindowCtor({
          width: options.width ?? 500,
          height: options.height ?? 600,
          show: false,
          autoHideMenuBar: true,
          title: options.title,
          webPreferences: {
            nodeIntegration: false,
            contextIsolation: true,
            webSecurity: true
          }
        })
        win.on('closed', () => {
          options.onClosed?.()
        })
        void win.loadURL(`data:text/html;charset=utf-8,${encodeURIComponent(options.html)}`)
        win.show()
        return {
          close: () => {
            if (!win.isDestroyed()) {
              win.close()
            }
          },
          isDestroyed: () => win.isDestroyed()
        }
      }
    },
    updaterBackend: () => resolveElectronAutoUpdater()
  }
}

export function installElectronHostPorts(): HostPorts {
  const ports = createElectronHostPorts()
  setHostPorts(ports)
  return ports
}
