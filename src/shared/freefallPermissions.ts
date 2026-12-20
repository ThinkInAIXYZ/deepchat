export type FreefallPermissionKey = 'screen_recording' | 'accessibility' | 'input_monitoring'

export type FreefallPermissionState = 'granted' | 'missing' | 'unknown'

export type MacosAccessibilityTier = 'legacy' | 'deviceControl' | 'protectionOverride'

export const FREEFALL_PERMISSION_ORDER: readonly FreefallPermissionKey[] = [
  'screen_recording',
  'accessibility',
  'input_monitoring'
]

export interface FreefallPermissionsSnapshot {
  platform: string
  macosVersion?: string
  accessibilityTier?: MacosAccessibilityTier
  hostAppName?: string
  hostAppPath?: string
  helperAppPath?: string
  accessibility: FreefallPermissionState
  screenRecording: FreefallPermissionState
  inputMonitoring: FreefallPermissionState
  checkedAt?: number
  error?: string
}

export interface FreefallPermissionGuideState {
  activePermission: FreefallPermissionKey
  snapshot: FreefallPermissionsSnapshot
  focusPermission?: boolean
}

export interface FreefallRuntimeTestResult {
  durationMs: number
  checkedAt: number
}

export const FREEFALL_PERMISSION_GUIDE_CHANNELS = {
  GET_STATE: 'freefall-permission-guide:get-state',
  GET_LANGUAGE: 'freefall-permission-guide:get-language',
  GET_THEME: 'freefall-permission-guide:get-theme',
  CHECK_PERMISSIONS: 'freefall-permission-guide:check-permissions',
  OPEN_SYSTEM_SETTINGS: 'freefall-permission-guide:open-system-settings',
  REVEAL_HELPER: 'freefall-permission-guide:reveal-helper',
  RETURN_TO_APP: 'freefall-permission-guide:return-to-app',
  CLOSE: 'freefall-permission-guide:close',
  STATE_UPDATED: 'freefall-permission-guide:state-updated',
  LANGUAGE_CHANGED: 'freefall-permission-guide:language-changed',
  THEME_CHANGED: 'freefall-permission-guide:theme-changed'
} as const

export function isFreefallPermissionKey(value: unknown): value is FreefallPermissionKey {
  return value === 'screen_recording' || value === 'accessibility' || value === 'input_monitoring'
}

export function resolveMacosAccessibilityTier(macosVersion?: string): MacosAccessibilityTier {
  if (!macosVersion) {
    return 'legacy'
  }
  const match = macosVersion.trim().match(/^(\d+)(?:\.(\d+))?/)
  if (!match) {
    return 'legacy'
  }
  const major = Number.parseInt(match[1], 10)
  const minor = match[2] ? Number.parseInt(match[2], 10) : 0
  if (!Number.isFinite(major) || !Number.isFinite(minor)) {
    return 'legacy'
  }
  if (major > 27 || (major === 27 && minor >= 3)) {
    return 'protectionOverride'
  }
  if (major === 27) {
    return 'deviceControl'
  }
  return 'legacy'
}

export function getFreefallPermissionState(
  snapshot: Pick<
    FreefallPermissionsSnapshot,
    'screenRecording' | 'accessibility' | 'inputMonitoring'
  >,
  key: FreefallPermissionKey
): FreefallPermissionState {
  if (key === 'screen_recording') return snapshot.screenRecording
  if (key === 'accessibility') return snapshot.accessibility
  return snapshot.inputMonitoring
}

export function countGrantedFreefallPermissions(
  snapshot: Pick<
    FreefallPermissionsSnapshot,
    'screenRecording' | 'accessibility' | 'inputMonitoring'
  >
): number {
  return FREEFALL_PERMISSION_ORDER.filter(
    (key) => getFreefallPermissionState(snapshot, key) === 'granted'
  ).length
}

export function getFirstMissingFreefallPermission(
  snapshot: Pick<
    FreefallPermissionsSnapshot,
    'screenRecording' | 'accessibility' | 'inputMonitoring'
  >
): FreefallPermissionKey | null {
  return (
    FREEFALL_PERMISSION_ORDER.find(
      (key) => getFreefallPermissionState(snapshot, key) !== 'granted'
    ) ?? null
  )
}

export function parseFreefallPermissionsSnapshot(
  value: unknown
): FreefallPermissionsSnapshot | null {
  if (!value || typeof value !== 'object' || Array.isArray(value)) {
    return null
  }
  const record = value as Record<string, unknown>
  if (typeof record.platform !== 'string') {
    return null
  }
  const toState = (raw: unknown): FreefallPermissionState =>
    raw === 'granted' || raw === 'missing' || raw === 'unknown' ? raw : 'unknown'
  const diagnostics =
    record.diagnostics &&
    typeof record.diagnostics === 'object' &&
    !Array.isArray(record.diagnostics)
      ? (record.diagnostics as Record<string, unknown>)
      : undefined
  const rawInput =
    record.inputMonitoring ??
    (typeof diagnostics?.input_monitoring === 'boolean'
      ? diagnostics.input_monitoring
        ? 'granted'
        : 'missing'
      : undefined)
  const macosVersion =
    typeof record.macosVersion === 'string' && record.macosVersion.trim()
      ? record.macosVersion.trim()
      : undefined
  const accessibilityTier: MacosAccessibilityTier | undefined =
    record.accessibilityTier === 'legacy' ||
    record.accessibilityTier === 'deviceControl' ||
    record.accessibilityTier === 'protectionOverride'
      ? record.accessibilityTier
      : macosVersion
        ? resolveMacosAccessibilityTier(macosVersion)
        : undefined
  return {
    platform: record.platform,
    macosVersion,
    accessibilityTier,
    hostAppName:
      typeof record.hostAppName === 'string' && record.hostAppName.trim()
        ? record.hostAppName.trim()
        : undefined,
    hostAppPath:
      typeof record.hostAppPath === 'string' && record.hostAppPath.trim()
        ? record.hostAppPath.trim()
        : undefined,
    helperAppPath:
      typeof record.helperAppPath === 'string' && record.helperAppPath.trim()
        ? record.helperAppPath.trim()
        : undefined,
    accessibility: toState(record.accessibility),
    screenRecording: toState(record.screenRecording),
    inputMonitoring: toState(rawInput),
    checkedAt: typeof record.checkedAt === 'number' ? record.checkedAt : undefined,
    error: typeof record.error === 'string' && record.error.trim() ? record.error.trim() : undefined
  }
}
