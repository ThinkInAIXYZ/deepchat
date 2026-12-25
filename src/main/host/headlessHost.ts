import { EventEmitter } from 'node:events'
import { createDefaultNodeHostPorts, setHostPorts } from './runtime'
import type {
  ClipboardPort,
  DialogPort,
  HostPorts,
  NativeBridgePort,
  PowerEventName,
  PreviewOriginPort,
  SecretCryptoPort,
  ShellPort
} from './ports'

export interface HeadlessHostOptions {
  userDataPath: string
  appPath: string
  resourcesPath: string
  appVersion: string
  isPackaged?: boolean
  secrets?: SecretCryptoPort
  shell?: ShellPort
  dialog?: DialogPort
  clipboard?: ClipboardPort
  previewOrigin?: PreviewOriginPort
  nativeBridge?: NativeBridgePort
  onQuit?: () => void
  onRelaunch?: () => void
}

export interface HeadlessHostController {
  readonly ports: HostPorts
  emitPowerEvent(event: PowerEventName): void
}

export function createHeadlessHost(options: HeadlessHostOptions): HeadlessHostController {
  const base = createDefaultNodeHostPorts({
    userDataPath: options.userDataPath,
    appPath: options.appPath,
    resourcesPath: options.resourcesPath,
    appVersion: options.appVersion,
    isPackaged: options.isPackaged
  })
  const powerEmitter = new EventEmitter()

  const ports: HostPorts = {
    ...base,
    kind: 'headless',
    secrets: options.secrets ?? base.secrets,
    shell: options.shell ?? base.shell,
    dialog: options.dialog ?? base.dialog,
    clipboard: options.clipboard ?? base.clipboard,
    previewOrigin: options.previewOrigin,
    nativeBridge: options.nativeBridge,
    power: {
      on(event, listener) {
        powerEmitter.on(event, listener)
      },
      off(event, listener) {
        powerEmitter.off(event, listener)
      }
    },
    lifecycle: {
      ...base.lifecycle,
      quit: () => {
        if (options.onQuit) {
          options.onQuit()
        } else {
          process.exit(0)
        }
      },
      relaunch: () => {
        options.onRelaunch?.()
      }
    },
    updaterBackend: () => null
  }

  return {
    ports,
    emitPowerEvent(event: PowerEventName) {
      powerEmitter.emit(event)
    }
  }
}

export function installHeadlessHost(options: HeadlessHostOptions): HeadlessHostController {
  const controller = createHeadlessHost(options)
  setHostPorts(controller.ports)
  return controller
}
