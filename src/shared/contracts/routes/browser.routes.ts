import { defineRouteContract, type } from '../common'
import type { Rectangle, YoBrowserStatus } from '../domainSchemas'

type BrowserSessionInput = { sessionId: string }

type BrowserStatusResult = { status: YoBrowserStatus }

export const browserGetStatusRoute = defineRouteContract({
  name: 'browser.getStatus',
  input: type<BrowserSessionInput>(),
  output: type<BrowserStatusResult>()
})

export const browserLoadUrlRoute = defineRouteContract({
  name: 'browser.loadUrl',
  input: type<{
    sessionId: string
    url: string
    timeoutMs?: number
  }>(),
  output: type<BrowserStatusResult>()
})

export const browserAttachCurrentWindowRoute = defineRouteContract({
  name: 'browser.attachCurrentWindow',
  input: type<BrowserSessionInput>(),
  output: type<{ attached: boolean }>()
})

export const browserUpdateCurrentWindowBoundsRoute = defineRouteContract({
  name: 'browser.updateCurrentWindowBounds',
  input: type<{
    sessionId: string
    bounds: Rectangle
    visible: boolean
  }>(),
  output: type<{ updated: boolean }>()
})

export const browserDetachRoute = defineRouteContract({
  name: 'browser.detach',
  input: type<BrowserSessionInput>(),
  output: type<{ detached: boolean }>()
})

export const browserSetPreviewModeRoute = defineRouteContract({
  name: 'browser.setPreviewMode',
  input: type<{
    sessionId: string
    mode: 'capturing' | 'rendering' | 'stopped'
    runId?: string
  }>(),
  output: type<{ updated: boolean; surface: 'native-overlay' | 'renderer-canvas' | 'none' }>()
})

export const browserDismissPreviewRoute = defineRouteContract({
  name: 'browser.dismissPreview',
  input: type<{ sessionId: string; runId: string }>(),
  output: type<{ dismissed: boolean }>()
})

export const browserDestroyRoute = defineRouteContract({
  name: 'browser.destroy',
  input: type<BrowserSessionInput>(),
  output: type<{ destroyed: boolean }>()
})

export const browserGoBackRoute = defineRouteContract({
  name: 'browser.goBack',
  input: type<BrowserSessionInput>(),
  output: type<BrowserStatusResult>()
})

export const browserGoForwardRoute = defineRouteContract({
  name: 'browser.goForward',
  input: type<BrowserSessionInput>(),
  output: type<BrowserStatusResult>()
})

export const browserReloadRoute = defineRouteContract({
  name: 'browser.reload',
  input: type<BrowserSessionInput>(),
  output: type<BrowserStatusResult>()
})

export const browserClearSandboxDataRoute = defineRouteContract({
  name: 'browser.clearSandboxData',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ cleared: boolean }>()
})

type BrowserImportCapabilityReason =
  | 'platform_unsupported'
  | 'browser_not_found'
  | 'profile_data_missing'

type BrowserImportProfile = {
  id: string
  browser: 'chrome' | 'arc'
  browserName: string
  profileName: string
  supported: boolean
  reason?: BrowserImportCapabilityReason
}

export const browserScanImportSourcesRoute = defineRouteContract({
  name: 'browser.import.scan',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{
    platformSupported: boolean
    profiles: BrowserImportProfile[]
    reason?: BrowserImportCapabilityReason
  }>()
})

export const browserPreviewImportRoute = defineRouteContract({
  name: 'browser.import.preview',
  input: type<{ profileId: string }>(),
  output: type<{
    token: string
    profile: BrowserImportProfile
    cookieCount: number
    skippedExpired: number
    skippedPartitioned: number
  }>()
})

export const browserApplyImportRoute = defineRouteContract({
  name: 'browser.import.apply',
  input: type<{ token: string }>(),
  output: type<{
    importedCookies: number
    failedCount?: number
    unconfirmedCount?: number
    failureReasons?: string[]
    skippedCount?: number
    skippedEmpty?: number
    skippedExpired: number
    skippedPartitioned: number
    syncedAt: number
  }>()
})

export const browserFocusContentRoute = defineRouteContract({
  name: 'browser.focusContent',
  input: type<BrowserSessionInput>(),
  output: type<{ focused: boolean }>()
})
