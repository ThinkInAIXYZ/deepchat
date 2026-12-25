import type { StoreLike } from '@/config/storeLike'

export type AppPathName =
  | 'userData'
  | 'home'
  | 'temp'
  | 'appData'
  | 'desktop'
  | 'documents'
  | 'downloads'
  | 'logs'
  | 'exe'
  | 'sessionData'

export interface AppPathsPort {
  getPath(name: AppPathName): string
  getAppPath(): string
  getResourcesPath(): string
  getVersion(): string
  getName(): string
  isPackaged(): boolean
  isDev(): boolean
  getLocale(): string
  getSystemLocale(): string
  isAccessibilitySupportEnabled(): boolean
  getFileIconDataUrl?(filePath: string): Promise<string | undefined>
}

export type SecretStorageBackend =
  | 'basic_text'
  | 'gnome_libsecret'
  | 'kwallet'
  | 'kwallet5'
  | 'kwallet6'
  | 'keychain'
  | 'dpapi'
  | 'nsh-keyring'
  | 'unknown'

export interface SecretCryptoPort {
  isEncryptionAvailable(): boolean
  encryptString(value: string): Buffer
  decryptString(value: Buffer): string
  getSelectedStorageBackend(): SecretStorageBackend
}

export interface ShellPort {
  openExternal(url: string): Promise<void>
  openPath(targetPath: string): Promise<string>
  showItemInFolder(targetPath: string): void
  trashItem(targetPath: string): Promise<void>
}

export interface OpenDialogOptions {
  title?: string
  defaultPath?: string
  buttonLabel?: string
  filters?: Array<{ name: string; extensions: string[] }>
  properties?: Array<
    | 'openFile'
    | 'openDirectory'
    | 'multiSelections'
    | 'showHiddenFiles'
    | 'createDirectory'
    | 'promptToCreate'
    | 'noResolveAliases'
    | 'treatPackageAsDirectory'
    | 'dontAddToRecent'
  >
  message?: string
}

export interface SaveDialogOptions {
  title?: string
  defaultPath?: string
  buttonLabel?: string
  filters?: Array<{ name: string; extensions: string[] }>
  message?: string
  nameFieldLabel?: string
  showsTagField?: boolean
  properties?: string[]
}

export interface MessageBoxOptions {
  type?: 'none' | 'info' | 'error' | 'question' | 'warning'
  buttons?: string[]
  defaultId?: number
  cancelId?: number
  title?: string
  message: string
  detail?: string
  noLink?: boolean
}

export interface DialogPort {
  showOpenDialog(options: OpenDialogOptions): Promise<{ canceled: boolean; filePaths: string[] }>
  showSaveDialog(options: SaveDialogOptions): Promise<{ canceled: boolean; filePath?: string }>
  showMessageBoxSync(options: MessageBoxOptions): number
  showMessageBox(
    options: MessageBoxOptions
  ): Promise<{ response: number; checkboxChecked?: boolean }>
}

export interface ClipboardPort {
  readText(): string
  writeText(text: string): void
  writeImageBuffer(imageBuffer: Buffer): void
}

export type PowerEventName = 'resume' | 'suspend' | 'unlock-screen'

export interface PowerEventsPort {
  on(event: PowerEventName, listener: () => void): void
  off(event: PowerEventName, listener: () => void): void
}

export interface ManagedWorker {
  readonly pid: number | undefined
  postMessage(message: unknown): void
  kill(): boolean
  on(event: 'message', listener: (message: unknown) => void): this
  on(event: 'exit', listener: (code: number) => void): this
  on(event: 'error', listener: (type: string, location: string) => void): this
  once(event: 'spawn', listener: () => void): this
  once(event: 'exit', listener: (code: number) => void): this
  off(event: 'spawn', listener: () => void): this
  off(event: 'exit', listener: (code: number) => void): this
}

export interface WorkerForkOptions {
  serviceName?: string
  stdio?: 'inherit' | 'ignore' | 'pipe'
  env?: NodeJS.ProcessEnv
  cwd?: string
}

export interface WorkerForkPort {
  fork(modulePath: string, args: string[], options?: WorkerForkOptions): ManagedWorker
}

export interface ProxySessionPort {
  setProxy(config: {
    mode?: 'direct' | 'auto_detect' | 'pac_script' | 'fixed_servers' | 'system'
    proxyRules?: string
    proxyBypassRules?: string
  }): Promise<void>
  resolveProxy(url: string): Promise<string>
}

export interface AppLifecyclePort {
  quit(): void
  exit(exitCode?: number): void
  relaunch(options?: { args?: string[] }): void
  focus(options?: { steal?: boolean }): void
  setActivationPolicy(policy: 'regular' | 'accessory' | 'prohibited'): void
  showDock?(): void
  setAsDefaultProtocolClient?(protocol: string, execPath?: string, args?: string[]): boolean
  getLoginItemSettings(): { openAtLogin: boolean }
  setLoginItemSettings(settings: { openAtLogin?: boolean; path?: string; args?: string[] }): void
}

export interface AuthWindowHandle {
  close(): void
  isDestroyed(): boolean
}

export interface AuthWindowPort {
  openOAuthPopup(options: {
    url: string
    title: string
    width?: number
    height?: number
    redirectPrefixes?: string[]
    isAllowedNavigation?: (url: string) => boolean
    onNavigate?: (url: string) => void
    onClosed?: () => void
    onLoadFailed?: (errorCode: number, errorDescription: string) => void
  }): AuthWindowHandle
  openHtmlPopup(options: {
    html: string
    title: string
    width?: number
    height?: number
    onClosed?: () => void
  }): AuthWindowHandle
}

export interface HttpFetchPort {
  fetch(input: string | URL, init?: RequestInit): Promise<Response>
}

export interface PreviewOriginPort {
  resolveWorkspacePreviewUrl?(workspaceRoot: string, targetPath: string): string | null
  registerSandboxView?(params: {
    viewId: string
    html?: string
    rootDir?: string
    csp?: string
  }): Promise<{ origin: string; url: string }>
  unregisterSandboxView?(viewId: string): Promise<void>
}

export interface StoreFactoryPort {
  createStore<TStore extends object = Record<string, unknown>>(options: {
    name: string
    cwd?: string
    defaults?: TStore
  }): StoreLike<TStore & Record<string, unknown>>
}

export interface UpdaterBackendPort {
  autoDownload: boolean
  allowDowngrade: boolean
  autoInstallOnAppQuit: boolean
  allowPrerelease: boolean
  channel?: string | null
  setFeedURL(options: { provider: 'generic'; url: string }): void
  checkForUpdates(): Promise<{ updateInfo?: Record<string, unknown> } | null>
  downloadUpdate(): Promise<unknown>
  quitAndInstall(isSilent?: boolean, isForceRunAfter?: boolean): void
  on(event: string, listener: (...args: unknown[]) => void): void
  removeAllListeners?(event?: string): void
}

export interface ThemePort {
  themeSource: 'system' | 'light' | 'dark'
  readonly shouldUseDarkColors: boolean
  onUpdated(listener: () => void): void
}

export interface NativeBridgePort {
  isAvailable(capability?: string): boolean
  request<TResult = unknown>(
    method: string,
    params?: unknown,
    options?: { timeoutMs?: number; capability?: string }
  ): Promise<TResult>
}

export interface HostPorts {
  readonly kind: 'electron' | 'headless' | 'node'
  readonly paths: AppPathsPort
  readonly secrets: SecretCryptoPort
  readonly shell: ShellPort
  readonly dialog: DialogPort
  readonly clipboard: ClipboardPort
  readonly power: PowerEventsPort
  readonly theme: ThemePort
  readonly workerFork: WorkerForkPort
  readonly proxySession: ProxySessionPort | null
  readonly lifecycle: AppLifecyclePort
  readonly http: HttpFetchPort
  readonly stores: StoreFactoryPort
  readonly previewOrigin?: PreviewOriginPort
  readonly authWindow?: AuthWindowPort
  readonly updaterBackend?: () => UpdaterBackendPort | null
  readonly nativeBridge?: NativeBridgePort
}
