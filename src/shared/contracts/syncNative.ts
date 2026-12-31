export interface SyncNativeProfileFile {
  path: string
  size: number
  sha256: string
  mode: 0o400 | 0o500 | 0o600 | 0o700
}

export interface SyncNativeProfile {
  version: 1
  sourceRevision: string
  bridgeVersion: string
  storeFormat: number
  sourceHome?: string
  files: SyncNativeProfileFile[]
}

export interface SyncNativeTransfer {
  id: string
  manifest: SyncNativeProfile
}
