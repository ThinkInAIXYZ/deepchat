import { execFileSync, spawn, type ChildProcess } from 'node:child_process'
import * as fs from 'node:fs'
import * as path from 'node:path'
import {
  BrowserPageStatus,
  type BrowserImportApplyResult,
  type BrowserImportPreview,
  type BrowserImportScanResult,
  type BrowserPageInfo,
  type BrowserPreviewMode,
  type BrowserPreviewModeResult,
  type DownloadInfo,
  type ScreenshotOptions,
  type YoBrowserStatus
} from '@shared/types/browser'
import type { IYoBrowserPresenter } from '@shared/types/desktop'
import { TOOL_EXECUTION, type MCPToolDefinition } from '@shared/types/mcp'

export interface ExternalCdpBrowserAdapterOptions {
  userDataPath: string
  browserExecutablePath?: string
  cdpEndpointUrl?: string
  headless?: boolean
  emitEvent?: (name: string, payload: unknown) => void
  previewCaptureIntervalMs?: number
}

export class ExternalCdpToolError extends Error {
  readonly code: string
  readonly details?: unknown

  constructor(code: string, message: string, details?: unknown) {
    super(message)
    this.name = 'ExternalCdpToolError'
    this.code = code
    this.details = details
  }
}

class TabSwitchedDuringCommandError extends Error {
  readonly nextTargetId: string
  readonly isPopupSwitch: boolean

  constructor(nextTargetId: string, isPopupSwitch: boolean) {
    super('Switched active browser tab')
    this.name = 'TabSwitchedDuringCommandError'
    this.nextTargetId = nextTargetId
    this.isPopupSwitch = isPopupSwitch
  }
}

interface NavigationOutcome {
  errorText?: string
  unreachableUrl?: string
  timedOut?: boolean
  superseded?: boolean
  aborted?: boolean
}

interface NavigationWaiter {
  navSeq: number
  resolve: (outcome: NavigationOutcome) => void
  timer: ReturnType<typeof setTimeout>
  cleanupAbort?: () => void
  targetUrl?: string
  sawTargetCommit?: boolean
  checkReadyOnFrameNavigated?: boolean
  resolveOnSameDocument?: boolean
}

interface TypeTargetSnapshot {
  editable: boolean
  crossOriginFrame?: boolean
  tag: string
  kind?: 'value' | 'contenteditable'
  inputType?: string | null
  value?: string
  selStart?: number | null
  selEnd?: number | null
  badInput?: boolean
  token?: string
}

interface TypeInputEventRecord {
  inputType: string
  data: string | null
}

interface TypeAfterSnapshot {
  connected: boolean
  value: string
  selStart: number | null
  selEnd: number | null
  badInput: boolean
  inputFired: boolean
  beforeInputPrevented: boolean
  inputEvents?: TypeInputEventRecord[]
  valueAtInputCapture?: string | null
}

interface TypeVerificationOutcome {
  status: 'written' | 'written_normalized_whitespace' | 'partial' | 'not_written' | 'unverified'
  typed: number | null
  requestedLength: number
  actualText?: string
  actualValue?: string
  pageModified?: boolean
  verified: boolean
  nbspConvertedCount?: number
}

interface PendingSessionInit {
  generation: number
  abortController: AbortController
  promise: Promise<CdpSessionState>
}

interface CdpSessionState {
  sessionId: string
  targetId: string
  ownedTargetIds: Set<string>
  targetStack: string[]
  switchingTargetPromise: Promise<void> | null
  lastPopupSeq: number
  wsUrl: string
  mainFrameId: string | null
  url: string
  title: string
  loading: boolean
  frameLoading: boolean
  documentLoading: boolean
  pageStatus: BrowserPageStatus
  lastError: string | null
  canGoBack: boolean
  canGoForward: boolean
  createdAt: number
  updatedAt: number
  nextCmdId: number
  navigationSeq: number
  ws: WebSocket | null
  pending: Map<number, { resolve: (val: unknown) => void; reject: (err: Error) => void }>
  navWaiter: NavigationWaiter | null
  previewMode: BrowserPreviewMode
  previewRunId: string
  previewSequence: number
  previewTimer: ReturnType<typeof setInterval> | null
  previewInFlight: boolean
}

interface CdpNavigationHistoryEntry {
  id: number
  url: string
  title?: string
}

interface CdpNavigationHistoryResult {
  currentIndex?: number
  entries?: CdpNavigationHistoryEntry[]
}

interface CdpExceptionDetails {
  text?: string
  lineNumber?: number
  columnNumber?: number
  exception?: {
    description?: string
    value?: unknown
    className?: string
  }
}

interface CdpEvaluateResponse {
  result?: {
    type?: string
    subtype?: string
    value?: unknown
    description?: string
  }
  exceptionDetails?: CdpExceptionDetails
}

interface ProfileOwnerRecord {
  pid: number
  profileDir: string
  createdAt: number
}

const MAX_PREVIEW_FRAME_BYTES = 512 * 1024
const DEFAULT_PREVIEW_INTERVAL_MS = 500
const DEFAULT_NAV_TIMEOUT_MS = 15_000
const PROFILE_OWNER_FILE = '.deepchat-cdp-owner.json'
const TITLE_CHANGE_BINDING = '__deepchatTitleChanged'
// W17: install an earliest-possible window capture-phase input hook before any page script
// runs so synchronous page listeners registered in window capture phase cannot rewrite el.value
// before yo_browser_type snapshots the raw browser-inserted value.
const INPUT_CAPTURE_OBSERVER_SCRIPT = `(() => {
  if (window.__deepchatInputCaptureInstalled) return;
  window.__deepchatInputCaptureInstalled = true;
  window.addEventListener('input', (ev) => {
    const tracker = window.__dcTypeProbe;
    if (!tracker || !ev || tracker.valueAtInputCapture !== null) return;
    const path = typeof ev.composedPath === 'function' ? ev.composedPath() : null;
    const isTarget = ev.target === tracker.el || (Array.isArray(path) && path[0] === tracker.el);
    if (!isTarget) return;
    try {
      tracker.valueAtInputCapture = tracker.readSnapshot().value;
    } catch {}
  }, true);
})();`
const TITLE_OBSERVER_SCRIPT = `(() => {
  if (window.top !== window || window.__deepchatTitleObserverInstalled) return;
  window.__deepchatTitleObserverInstalled = true;
  let lastTitle = document.title || '';
  const notify = () => {
    const next = document.title || '';
    if (next === lastTitle) return;
    lastTitle = next;
    try {
      if (typeof window.${TITLE_CHANGE_BINDING} === 'function') {
        window.${TITLE_CHANGE_BINDING}(next);
      }
    } catch {}
  };
  const startObserving = () => {
    notify();
    const target = document.head || document.documentElement || document;
    if (!target || typeof MutationObserver === 'undefined') return;
    new MutationObserver(notify).observe(target, {
      subtree: true,
      childList: true,
      characterData: true
    });
  };
  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', startObserving, { once: true });
  } else {
    startObserving();
  }
})();`

const MAC_CANDIDATES = [
  '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome',
  '/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge',
  '/Applications/Chromium.app/Contents/MacOS/Chromium',
  '/Applications/Brave Browser.app/Contents/MacOS/Brave Browser'
]

const WIN_CANDIDATES = [
  'C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe',
  'C:\\Program Files (x86)\\Google\\Chrome\\Application\\chrome.exe',
  'C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe',
  'C:\\Program Files\\Microsoft\\Edge\\Application\\msedge.exe'
]

const LINUX_CANDIDATES = [
  '/usr/bin/google-chrome',
  '/usr/bin/google-chrome-stable',
  '/usr/bin/chromium',
  '/usr/bin/chromium-browser',
  '/usr/bin/microsoft-edge'
]

export function detectExternalChromiumBinary(
  overridePath?: string,
  platform: NodeJS.Platform = process.platform
): string | null {
  const candidates = [
    overridePath?.trim(),
    process.env.DEEPCHAT_EXTERNAL_BROWSER_BIN?.trim(),
    ...(platform === 'darwin'
      ? MAC_CANDIDATES
      : platform === 'win32'
        ? WIN_CANDIDATES
        : LINUX_CANDIDATES)
  ].filter((p): p is string => Boolean(p))

  for (const candidate of candidates) {
    try {
      if (fs.existsSync(candidate)) {
        return candidate
      }
    } catch {
      // continue searching
    }
  }
  return null
}

function createAbortError(signal?: AbortSignal): Error {
  if (signal?.reason instanceof Error) {
    return signal.reason
  }
  const message =
    typeof signal?.reason === 'string' && signal.reason.trim()
      ? signal.reason
      : 'The operation was aborted.'
  const err = new Error(message)
  err.name = 'AbortError'
  return err
}

async function awaitWithSignals<T>(
  promise: Promise<T>,
  signals: Array<AbortSignal | undefined>
): Promise<T> {
  const active = signals.filter((s): s is AbortSignal => Boolean(s))
  if (active.length === 0) {
    return await promise
  }
  for (const s of active) {
    if (s.aborted) {
      throw createAbortError(s)
    }
  }
  return await new Promise<T>((resolve, reject) => {
    let settled = false
    const cleanups: Array<() => void> = []
    const finish = () => {
      for (const fn of cleanups) {
        fn()
      }
      cleanups.length = 0
    }
    for (const s of active) {
      const onAbort = () => {
        if (settled) return
        settled = true
        finish()
        reject(createAbortError(s))
      }
      s.addEventListener('abort', onAbort, { once: true })
      cleanups.push(() => s.removeEventListener('abort', onAbort))
    }
    promise.then(
      (value) => {
        if (settled) return
        settled = true
        finish()
        resolve(value)
      },
      (err) => {
        if (settled) return
        settled = true
        finish()
        reject(err)
      }
    )
  })
}

function formatCdpException(details: CdpExceptionDetails): string {
  const desc = details.exception?.description?.trim()
  if (desc) return desc
  if (details.exception?.value !== undefined) {
    return String(details.exception.value)
  }
  return details.text?.trim() || 'JavaScript evaluation threw an uncaught exception'
}

function isProcessAlive(pid: number): boolean {
  if (!Number.isInteger(pid) || pid <= 1) return false
  try {
    process.kill(pid, 0)
    return true
  } catch (error) {
    const code = (error as NodeJS.ErrnoException | undefined)?.code
    return code === 'EPERM'
  }
}

function processOwnsProfileDir(pid: number, profileDir: string): boolean {
  if (!isProcessAlive(pid)) return false
  if (process.platform === 'win32') return false
  try {
    const cmd = execFileSync('ps', ['-p', String(pid), '-o', 'command='], {
      encoding: 'utf8',
      timeout: 1_500
    })
    return cmd.includes(`--user-data-dir=${profileDir}`)
  } catch {
    return false
  }
}

function waitMsSync(ms: number): void {
  const end = Date.now() + ms
  while (Date.now() < end) {
    // brief bounded wait during orphan recovery
  }
}

function createCdpToolDefinitions(): MCPToolDefinition[] {
  return [
    {
      type: 'function',
      function: {
        name: 'yo_browser_navigate',
        description:
          'Navigate the external Chromium CDP browser session to a URL. Returns a point-in-time snapshot taken when navigation completes; dynamic SPAs or scripts may populate document.title or content asynchronously after load, so if page.title is empty or metadata looks incomplete, re-check with yo_browser_evaluate (e.g. document.title) before concluding the page is untitled.',
        parameters: {
          type: 'object',
          properties: {
            url: { type: 'string', description: 'HTTP(S) URL to navigate to.' }
          },
          required: ['url']
        }
      },
      server: { name: 'yobrowser-cdp', icons: '', description: 'External Chromium CDP adapter' },
      execution: TOOL_EXECUTION.write
    },
    {
      type: 'function',
      function: {
        name: 'yo_browser_screenshot',
        description:
          'Capture a base64 PNG screenshot from the active external CDP browser page. Note: fullPage screenshots include content below the current viewport; coordinates outside [0, innerWidth) x [0, innerHeight) cannot be clicked directly with yo_browser_click without scrolling first.',
        parameters: {
          type: 'object',
          properties: {
            fullPage: { type: 'boolean', description: 'Capture full scrollable page.' }
          }
        }
      },
      server: { name: 'yobrowser-cdp', icons: '', description: 'External Chromium CDP adapter' },
      execution: TOOL_EXECUTION.read.sequential
    },
    {
      type: 'function',
      function: {
        name: 'yo_browser_evaluate',
        description: 'Evaluate a JavaScript expression inside the external CDP browser page.',
        parameters: {
          type: 'object',
          properties: {
            expression: { type: 'string', description: 'JavaScript expression to evaluate.' }
          },
          required: ['expression']
        }
      },
      server: { name: 'yobrowser-cdp', icons: '', description: 'External Chromium CDP adapter' },
      execution: TOOL_EXECUTION.write
    },
    {
      type: 'function',
      function: {
        name: 'yo_browser_click',
        description:
          'Click at viewport coordinates (x, y) inside the active external CDP browser page. Coordinates must lie strictly within the current viewport: 0 <= x < window.innerWidth and 0 <= y < window.innerHeight. For elements outside the viewport (e.g. seen in a fullPage screenshot), scroll them into view first and re-measure viewport coordinates.',
        parameters: {
          type: 'object',
          properties: {
            x: { type: 'number', description: 'Viewport X coordinate in [0, innerWidth).' },
            y: { type: 'number', description: 'Viewport Y coordinate in [0, innerHeight).' }
          },
          required: ['x', 'y']
        }
      },
      server: { name: 'yobrowser-cdp', icons: '', description: 'External Chromium CDP adapter' },
      execution: TOOL_EXECUTION.write
    },
    {
      type: 'function',
      function: {
        name: 'yo_browser_type',
        description: 'Insert text into the currently focused element in the external CDP browser.',
        parameters: {
          type: 'object',
          properties: {
            text: { type: 'string' }
          },
          required: ['text']
        }
      },
      server: { name: 'yobrowser-cdp', icons: '', description: 'External Chromium CDP adapter' },
      execution: TOOL_EXECUTION.write
    }
  ]
}

function canBeSelectionReplacement(before: string, after: string, inserted: string): boolean {
  if (!inserted) return false
  let idx = after.indexOf(inserted)
  while (idx !== -1) {
    if (idx <= before.length && before.slice(0, idx) === after.slice(0, idx)) {
      const restAfter = after.slice(idx + inserted.length)
      if (restAfter.length <= before.length - idx && before.endsWith(restAfter)) {
        return true
      }
    }
    idx = after.indexOf(inserted, idx + 1)
  }
  return false
}

function computeCommonAffixDiff(before: string, after: string): string {
  const minLen = Math.min(before.length, after.length)
  let lcp = 0
  while (lcp < minLen && before.charCodeAt(lcp) === after.charCodeAt(lcp)) {
    lcp += 1
  }
  let lcs = 0
  while (
    lcs < minLen - lcp &&
    before.charCodeAt(before.length - 1 - lcs) === after.charCodeAt(after.length - 1 - lcs)
  ) {
    lcs += 1
  }
  return after.slice(lcp, after.length - lcs)
}

function extractInsertedInputData(
  events: TypeInputEventRecord[] | undefined,
  isMultiline: boolean
): string | null {
  if (!events || events.length === 0) return null
  const insertEvents = events.filter((ev) => !ev.inputType || ev.inputType.startsWith('insert'))
  if (insertEvents.length === 0) return null
  let out = ''
  for (const ev of insertEvents) {
    if (typeof ev.data === 'string') {
      out += ev.data
    } else if (
      isMultiline &&
      (ev.inputType === 'insertParagraph' ||
        ev.inputType === 'insertLineBreak' ||
        ev.inputType === 'insertText')
    ) {
      out += '\n'
    } else {
      return null
    }
  }
  return out
}

function countNbspWhitespaceConversions(expected: string, actual: string): number {
  if (expected.length !== actual.length) return -1
  let converted = 0
  for (let i = 0; i < expected.length; i += 1) {
    const expCode = expected.charCodeAt(i)
    const actCode = actual.charCodeAt(i)
    if (expCode === actCode) continue
    if (expCode === 0x20 && actCode === 0x00a0) {
      converted += 1
      continue
    }
    return -1
  }
  return converted
}

function matchesWithOptionalNbsp(beforePart: string, afterPart: string): boolean {
  if (beforePart === afterPart) return true
  if (beforePart.length !== afterPart.length) return false
  for (let i = 0; i < beforePart.length; i += 1) {
    const b = beforePart.charCodeAt(i)
    const a = afterPart.charCodeAt(i)
    if (b === a) continue
    if ((b === 0x20 && a === 0x00a0) || (b === 0x00a0 && a === 0x20)) continue
    return false
  }
  return true
}

function evaluateTypeInsertionOutcome(
  requestedText: string,
  before: TypeTargetSnapshot,
  after: TypeAfterSnapshot | null
): TypeVerificationOutcome {
  const isMultiline = before.tag === 'TEXTAREA' || before.kind === 'contenteditable'
  const expectedText = isMultiline ? requestedText.replace(/\r\n/g, '\n') : requestedText
  const requestedLength = expectedText.length

  if (requestedLength === 0) {
    return { status: 'written', typed: 0, requestedLength: 0, actualText: '', verified: true }
  }
  if (!after || !after.connected) {
    return { status: 'unverified', typed: null, requestedLength, verified: false }
  }

  const beforeValue = before.value ?? ''
  const afterValue = after.value ?? ''
  const insertedData = extractInsertedInputData(after.inputEvents, isMultiline)
  const pageModified =
    typeof after.valueAtInputCapture === 'string' && after.valueAtInputCapture !== afterValue

  if (after.beforeInputPrevented && !after.inputFired) {
    return {
      status: 'not_written',
      typed: 0,
      requestedLength,
      actualText: '',
      actualValue: afterValue,
      verified: true
    }
  }

  if (
    typeof before.selStart === 'number' &&
    typeof before.selEnd === 'number' &&
    before.selStart >= 0 &&
    before.selEnd >= before.selStart &&
    before.selEnd <= beforeValue.length
  ) {
    const prefix = beforeValue.slice(0, before.selStart)
    const suffix = beforeValue.slice(before.selEnd)
    const expectedFull = prefix + expectedText + suffix

    if (afterValue === expectedFull) {
      return {
        status: 'written',
        typed: requestedLength,
        requestedLength,
        actualText: expectedText,
        actualValue: afterValue,
        verified: true
      }
    }

    // W08: when a selection replacement triggers an input event (e.g. maxlength truncating
    // "ABCDE" to "ABC" over selected "ABC"), check prefix/suffix + input.data before treating
    // afterValue === beforeValue as zero characters written.
    if (afterValue === beforeValue && !after.inputFired) {
      return {
        status: 'not_written',
        typed: 0,
        requestedLength,
        actualText: '',
        actualValue: afterValue,
        verified: true
      }
    }

    const prefixMatches =
      afterValue.length >= prefix.length + suffix.length &&
      (afterValue.startsWith(prefix) ||
        (before.kind === 'contenteditable' &&
          matchesWithOptionalNbsp(prefix, afterValue.slice(0, prefix.length))))
    const suffixMatches =
      afterValue.length >= prefix.length + suffix.length &&
      (afterValue.endsWith(suffix) ||
        (before.kind === 'contenteditable' &&
          matchesWithOptionalNbsp(suffix, afterValue.slice(afterValue.length - suffix.length))))

    if (prefixMatches && suffixMatches) {
      const actualInserted = afterValue.slice(prefix.length, afterValue.length - suffix.length)
      if (afterValue === beforeValue) {
        if (before.selStart === before.selEnd) {
          return {
            status: 'not_written',
            typed: 0,
            requestedLength,
            actualText: '',
            actualValue: afterValue,
            verified: true
          }
        }
        if (insertedData !== null && insertedData === actualInserted && actualInserted.length > 0) {
          if (actualInserted.length < requestedLength) {
            return {
              status: 'partial',
              typed: actualInserted.length,
              requestedLength,
              actualText: actualInserted,
              actualValue: afterValue,
              verified: true
            }
          }
          return {
            status: 'unverified',
            typed: null,
            requestedLength,
            actualText: actualInserted,
            actualValue: afterValue,
            verified: false
          }
        }
        return {
          status: 'unverified',
          typed: null,
          requestedLength,
          actualText: afterValue,
          actualValue: afterValue,
          verified: false
        }
      }

      // W19: here afterValue !== beforeValue (e.g. a selected range was deleted and the page's
      // oninput filter stripped every inserted character, turning "A-old-Z" into "A--Z" or
      // clearing "OLD" to ""). Never conflate destructive selection loss with a no-op not_written.
      if (actualInserted.length === 0) {
        return {
          status: 'unverified',
          typed: null,
          requestedLength,
          actualText: '',
          actualValue: afterValue,
          pageModified: pageModified || after.inputFired,
          verified: false
        }
      }
      if (actualInserted === expectedText) {
        return {
          status: 'written',
          typed: requestedLength,
          requestedLength,
          actualText: actualInserted,
          verified: true
        }
      }
      // W12: distinguish Chrome's rich-text contenteditable ASCII space -> NBSP (U+00A0)
      // preservation from truncation or unreadable output while keeping raw actualText intact.
      if (before.kind === 'contenteditable') {
        const nbspConvertedCount = countNbspWhitespaceConversions(expectedText, actualInserted)
        if (nbspConvertedCount > 0) {
          return {
            status: 'written_normalized_whitespace',
            typed: requestedLength,
            requestedLength,
            actualText: actualInserted,
            verified: true,
            nbspConvertedCount
          }
        }
      }
      if (
        actualInserted.length < requestedLength &&
        (!pageModified || expectedText.startsWith(actualInserted))
      ) {
        return {
          status: 'partial',
          typed: actualInserted.length,
          requestedLength,
          actualText: actualInserted,
          actualValue: afterValue,
          verified: true
        }
      }
      return {
        status: 'unverified',
        typed: null,
        requestedLength,
        actualText: actualInserted,
        actualValue: afterValue,
        pageModified,
        verified: false
      }
    }
    if (pageModified) {
      return {
        status: 'unverified',
        typed: null,
        requestedLength,
        actualText: afterValue,
        actualValue: afterValue,
        pageModified: true,
        verified: false
      }
    }
    const diff = computeCommonAffixDiff(beforeValue, afterValue)
    if (diff.length > 0 && diff.length < requestedLength) {
      return {
        status: 'partial',
        typed: diff.length,
        requestedLength,
        actualText: diff,
        actualValue: afterValue,
        verified: true
      }
    }
    return {
      status: 'unverified',
      typed: null,
      requestedLength,
      actualText: diff,
      actualValue: afterValue,
      verified: false
    }
  }

  // W06 / W10 / W15 / W16: controls that do not expose selectionStart/selectionEnd (e.g.
  // <input type="email">, <input type="number">). Compare capture-phase raw value against final
  // DOM value so synchronous oninput rewrites (clamping 10 -> 100, lowercasing QA@X.COM ->
  // qa@x.com, reverting 12 -> 123) never report verified write or fake suffix-diff truncation.
  if (after.badInput) {
    if (afterValue === beforeValue || afterValue === '') {
      return {
        status: 'not_written',
        typed: 0,
        requestedLength,
        actualText: '',
        actualValue: afterValue,
        verified: true
      }
    }
  }

  if (pageModified) {
    if (afterValue === expectedText) {
      return {
        status: 'written',
        typed: requestedLength,
        requestedLength,
        actualText: expectedText,
        actualValue: afterValue,
        verified: true
      }
    }
    return {
      status: 'unverified',
      typed: null,
      requestedLength,
      actualText: afterValue,
      actualValue: afterValue,
      pageModified: true,
      verified: false
    }
  }

  if (afterValue === beforeValue) {
    if (!after.inputFired) {
      return {
        status: 'not_written',
        typed: 0,
        requestedLength,
        actualText: '',
        actualValue: afterValue,
        verified: true
      }
    }
    if (afterValue === expectedText) {
      return {
        status: 'written',
        typed: requestedLength,
        requestedLength,
        actualText: expectedText,
        actualValue: afterValue,
        verified: true
      }
    }
    if (
      insertedData !== null &&
      insertedData.length > 0 &&
      insertedData.length < requestedLength &&
      afterValue === insertedData
    ) {
      return {
        status: 'partial',
        typed: insertedData.length,
        requestedLength,
        actualText: insertedData,
        actualValue: afterValue,
        verified: true
      }
    }
    return {
      status: 'unverified',
      typed: null,
      requestedLength,
      actualText: afterValue,
      actualValue: afterValue,
      verified: false
    }
  }

  if (afterValue === expectedText && (after.inputFired || beforeValue === '')) {
    return {
      status: 'written',
      typed: requestedLength,
      requestedLength,
      actualText: expectedText,
      actualValue: afterValue,
      verified: true
    }
  }

  const diff = computeCommonAffixDiff(beforeValue, afterValue)
  if (
    beforeValue !== '' &&
    afterValue.length === beforeValue.length + requestedLength &&
    diff === expectedText
  ) {
    return {
      status: 'written',
      typed: requestedLength,
      requestedLength,
      actualText: expectedText,
      actualValue: afterValue,
      verified: true
    }
  }

  // Legitimate partial-selection replacement on a selectionless input (no page script rewrite).
  if (
    beforeValue !== '' &&
    insertedData === expectedText &&
    afterValue.length <= beforeValue.length + requestedLength &&
    canBeSelectionReplacement(beforeValue, afterValue, expectedText)
  ) {
    return {
      status: 'written',
      typed: requestedLength,
      requestedLength,
      actualText: expectedText,
      actualValue: afterValue,
      verified: true
    }
  }

  if (
    insertedData !== null &&
    insertedData.length > 0 &&
    insertedData.length < requestedLength &&
    afterValue.includes(insertedData)
  ) {
    return {
      status: 'partial',
      typed: insertedData.length,
      requestedLength,
      actualText: insertedData,
      actualValue: afterValue,
      verified: true
    }
  }

  if (
    beforeValue === '' &&
    afterValue.length > 0 &&
    afterValue.length < requestedLength &&
    expectedText.startsWith(afterValue)
  ) {
    return {
      status: 'partial',
      typed: afterValue.length,
      requestedLength,
      actualText: afterValue,
      actualValue: afterValue,
      verified: true
    }
  }

  return {
    status: 'unverified',
    typed: null,
    requestedLength,
    actualText: afterValue,
    actualValue: afterValue,
    verified: false
  }
}

function isChromeErrorUrl(url: string | undefined | null): boolean {
  if (!url) return false
  return url.startsWith('chrome-error://')
}

export class ExternalCdpBrowserAdapter implements IYoBrowserPresenter {
  private readonly userDataPath: string
  private readonly overrideExecutable?: string
  private readonly fixedEndpointUrl?: string
  private readonly headless: boolean
  private readonly emitEvent?: (name: string, payload: unknown) => void
  private readonly previewCaptureIntervalMs: number
  private browserChild: ChildProcess | null = null
  private debugHttpOrigin: string | null = null
  private launchingOriginPromise: Promise<string> | null = null
  private browserWs: WebSocket | null = null
  private browserWsPromise: Promise<void> | null = null
  private browserWsNextCmdId = 1
  private exitHandlerRegistered = false
  private readonly sessions = new Map<string, CdpSessionState>()
  private readonly sessionGenerations = new Map<string, number>()
  private readonly pendingSessionInits = new Map<string, PendingSessionInit>()
  private readonly recentWindowOpens: Array<{ sessionId: string; url: string; createdAt: number }> =
    []
  private creatingIsolatedTargetCount = 0
  private readonly onProcessExit = () => {
    this.killBrowserChildSync()
  }

  readonly toolHandler = {
    getToolDefinitions: (): MCPToolDefinition[] => createCdpToolDefinitions(),
    callTool: async (
      toolName: string,
      args: Record<string, unknown>,
      conversationId = 'default',
      _runId?: string,
      beforeMutation?: (normalizedArguments?: Record<string, unknown>) => void,
      signal?: AbortSignal
    ): Promise<string> => {
      if (signal?.aborted) {
        throw createAbortError(signal)
      }
      switch (toolName) {
        case 'yo_browser_navigate': {
          const url = String(args.url ?? '').trim()
          if (!/^https?:\/\//i.test(url)) {
            throw new Error('Only http:// and https:// URLs are allowed in external CDP browser')
          }
          beforeMutation?.({ url })
          const status = await this.loadUrl(conversationId, url, undefined, undefined, signal)
          if (signal?.aborted) {
            throw createAbortError(signal)
          }
          if (status.page?.status === BrowserPageStatus.Error) {
            const state = this.sessions.get(conversationId)
            throw new Error(state?.lastError || status.page.title || 'Navigation failed')
          }
          if (status.loading || status.page?.status === BrowserPageStatus.Loading) {
            throw new Error(`Timed out waiting for dom-ready: ${url}`)
          }
          const hasTitle = Boolean(status.page?.title?.trim())
          return JSON.stringify({
            ...status,
            snapshotAt: Date.now(),
            titleState: hasTitle ? 'populated' : 'empty_at_load_snapshot',
            ...(status.page && !hasTitle
              ? {
                  note: 'document.title was empty at the initial load snapshot. Client-side scripts may set it asynchronously; re-check with yo_browser_evaluate("document.title") if you need the page title before concluding the page is untitled.'
                }
              : {})
          })
        }
        case 'yo_browser_screenshot': {
          const state = await this.requireReadyActivePageSession(conversationId, toolName, signal)
          const res = await this.sendCdpCommandOnState<{ data?: string }>(
            state,
            'Page.captureScreenshot',
            {
              format: 'png',
              captureBeyondViewport: Boolean(args.fullPage)
            },
            20_000,
            signal
          )
          if (signal?.aborted) {
            throw createAbortError(signal)
          }
          return JSON.stringify({ mimeType: 'image/png', dataBase64: res.data ?? '' })
        }
        case 'yo_browser_evaluate': {
          const expression = String(args.expression ?? '')
          const state = await this.requireReadyActivePageSession(conversationId, toolName, signal)
          beforeMutation?.({ expression })
          const result = await this.sendCdpCommandOnState<CdpEvaluateResponse>(
            state,
            'Runtime.evaluate',
            {
              expression,
              returnByValue: true,
              awaitPromise: true
            },
            20_000,
            signal
          )
          if (signal?.aborted) {
            throw createAbortError(signal)
          }
          if (result && typeof result === 'object' && result.exceptionDetails) {
            throw new ExternalCdpToolError(
              'yobrowser_evaluate_failed',
              formatCdpException(result.exceptionDetails),
              result.exceptionDetails
            )
          }
          if (
            this.sessions.get(conversationId) === state &&
            (state.switchingTargetPromise || this.hasRecentWindowOpenForSession(conversationId))
          ) {
            await this.waitForPendingPopupSwitch(state, signal)
          }
          return JSON.stringify(result)
        }
        case 'yo_browser_click': {
          const x = Number(args.x)
          const y = Number(args.y)
          const state = await this.requireReadyActivePageSession(conversationId, toolName, signal)
          if (!Number.isFinite(x) || !Number.isFinite(y)) {
            throw new ExternalCdpToolError(
              'yobrowser_click_out_of_viewport',
              `Invalid click coordinates (${String(args.x)}, ${String(args.y)}). Provide finite viewport coordinates within [0, innerWidth) x [0, innerHeight).`,
              { x: args.x, y: args.y }
            )
          }
          // W22: validate viewport bounds BEFORE dispatching any mouse event so out-of-viewport
          // or fullPage screenshot coordinates never emit global click events or blur focus.
          const metrics = await this.readViewportMetrics(state, signal)
          if (metrics && metrics.width > 0 && metrics.height > 0) {
            if (x < 0 || y < 0 || x >= metrics.width || y >= metrics.height) {
              const withinDocument =
                x >= 0 && y >= 0 && x < metrics.scrollWidth && y < metrics.scrollHeight
              throw new ExternalCdpToolError(
                'yobrowser_click_out_of_viewport',
                `Click coordinates (${x}, ${y}) are outside the current viewport [0, ${metrics.width}) x [0, ${metrics.height}). ${
                  withinDocument
                    ? 'Coordinates from a fullPage screenshot cannot be clicked directly; scroll the target into view first (e.g. via yo_browser_evaluate with window.scrollTo or element.scrollIntoView) and re-measure viewport coordinates.'
                    : 'Scroll the page or adjust coordinates to lie within the visible viewport [0, innerWidth) x [0, innerHeight).'
                }`,
                {
                  x,
                  y,
                  viewport: { width: metrics.width, height: metrics.height },
                  scroll: { x: metrics.scrollX, y: metrics.scrollY },
                  document: { width: metrics.scrollWidth, height: metrics.scrollHeight }
                }
              )
            }
          }
          beforeMutation?.({ x, y })
          const beforePopupSeq = state.lastPopupSeq
          try {
            await this.sendCdpCommandOnState(
              state,
              'Input.dispatchMouseEvent',
              {
                type: 'mousePressed',
                x,
                y,
                button: 'left',
                clickCount: 1
              },
              20_000,
              signal
            )
            await this.sendCdpCommandOnState(
              state,
              'Input.dispatchMouseEvent',
              {
                type: 'mouseReleased',
                x,
                y,
                button: 'left',
                clickCount: 1
              },
              20_000,
              signal
            )
          } catch (err) {
            // W25: when a click handler calls window.open() and then runs synchronous JS work
            // on the opener's main thread, Chrome opens the popup target and triggers
            // switchSessionToTarget before Input.dispatchMouseEvent resolves on the old tab.
            // Treat a popup-triggered tab switch during the click itself as a successful click
            // without re-dispatching mouse events onto the new tab.
            if (!(err instanceof TabSwitchedDuringCommandError && err.isPopupSwitch)) {
              throw err
            }
          }
          if (signal?.aborted) {
            throw createAbortError(signal)
          }
          if (this.sessions.get(conversationId) === state) {
            await this.waitForPendingPopupSwitch(state, signal)
            if (this.sessions.get(conversationId) === state) {
              await this.syncNavigationState(conversationId).catch(() => {})
              if (state.previewMode !== 'stopped') {
                void this.captureAndEmitPreviewFrame(state)
              }
            }
          }
          const openedNewPage = state.lastPopupSeq !== beforePopupSeq
          return JSON.stringify(
            openedNewPage
              ? {
                  clicked: true,
                  x,
                  y,
                  openedNewPage: true,
                  url: state.url,
                  title: state.title
                }
              : { clicked: true, x, y }
          )
        }
        case 'yo_browser_type': {
          const text = String(args.text ?? '')
          const state = await this.requireReadyActivePageSession(conversationId, toolName, signal)
          beforeMutation?.({ text })

          // V01 + W03 + W02: resolve deep active element across ShadowRoot AND same-origin
          // iframes/frames, verify editability, and snapshot pre-insertion state + listeners.
          const probeToken = `dc-type-${Date.now()}-${Math.random().toString(36).slice(2, 8)}`
          const targetProbe = await this.sendCdpCommandOnState<CdpEvaluateResponse>(
            state,
            'Runtime.evaluate',
            {
              expression: `(() => {
                const token = ${JSON.stringify(probeToken)};
                let doc = document;
                let el = doc ? doc.activeElement : null;
                let crossOriginFrame = false;
                for (let depth = 0; depth < 16 && el; depth++) {
                  if (el.shadowRoot && el.shadowRoot.activeElement) {
                    el = el.shadowRoot.activeElement;
                    continue;
                  }
                  const frameTag = (el.tagName || '').toUpperCase();
                  if (frameTag === 'IFRAME' || frameTag === 'FRAME') {
                    try {
                      const innerDoc = el.contentDocument;
                      if (!innerDoc) {
                        crossOriginFrame = true;
                        break;
                      }
                      doc = innerDoc;
                      el = innerDoc.activeElement;
                      continue;
                    } catch {
                      crossOriginFrame = true;
                      break;
                    }
                  }
                  break;
                }
                if (crossOriginFrame) {
                  return { editable: false, crossOriginFrame: true, tag: 'IFRAME' };
                }
                if (!el) return { editable: false, tag: 'NONE' };
                const tag = (el.tagName || '').toUpperCase();
                let editable = false;
                let kind = 'value';
                let inputType = null;
                if (tag === 'TEXTAREA') {
                  editable = !el.disabled && !el.readOnly;
                  kind = 'value';
                } else if (tag === 'INPUT') {
                  const nonTextTypes = new Set(['button', 'submit', 'reset', 'checkbox', 'radio', 'file', 'image', 'hidden', 'range', 'color']);
                  inputType = String(el.type || 'text').toLowerCase();
                  editable = !el.disabled && !el.readOnly && !nonTextTypes.has(inputType);
                  kind = 'value';
                } else if (el.isContentEditable || (doc && doc.designMode === 'on')) {
                  editable = true;
                  kind = 'contenteditable';
                }
                if (!editable) {
                  return { editable: false, tag, inputType };
                }
                const BLOCK_TAGS = new Set(['DIV', 'P', 'LI', 'BLOCKQUOTE', 'PRE', 'H1', 'H2', 'H3', 'H4', 'H5', 'H6', 'TR']);
                const serializeContentEditable = (root, range) => {
                  let out = '';
                  let selStart = null;
                  let selEnd = null;
                  const recordBoundary = (container, offset) => {
                    if (!range) return;
                    if (container === range.startContainer && offset === range.startOffset) selStart = out.length;
                    if (container === range.endContainer && offset === range.endOffset) selEnd = out.length;
                  };
                  const walkChildren = (parent, isBlockContainer) => {
                    const children = parent.childNodes;
                    let hasInlineBefore = false;
                    let prevWasBlock = false;
                    for (let i = 0; i < children.length; i++) {
                      recordBoundary(parent, i);
                      const child = children[i];
                      if (child.nodeType === 3) {
                        const textVal = String(child.nodeValue || '').replace(/\\r\\n/g, '\\n');
                        if (range) {
                          if (child === range.startContainer) selStart = out.length + Math.min(range.startOffset, textVal.length);
                          if (child === range.endContainer) selEnd = out.length + Math.min(range.endOffset, textVal.length);
                        }
                        if (textVal.length > 0) {
                          if (prevWasBlock) {
                            out += '\\n';
                            prevWasBlock = false;
                          }
                          out += textVal;
                          hasInlineBefore = true;
                        }
                        continue;
                      }
                      if (child.nodeType !== 1) continue;
                      const cTag = (child.tagName || '').toUpperCase();
                      if (cTag === 'BR') {
                        const isLastChild = i === children.length - 1;
                        const isPlaceholderBr = isLastChild && isBlockContainer;
                        if (!isPlaceholderBr) {
                          if (prevWasBlock) {
                            out += '\\n';
                            prevWasBlock = false;
                          }
                          out += '\\n';
                          hasInlineBefore = true;
                        }
                        continue;
                      }
                      if (BLOCK_TAGS.has(cTag)) {
                        if (hasInlineBefore || prevWasBlock) {
                          out += '\\n';
                        }
                        walkChildren(child, true);
                        hasInlineBefore = false;
                        prevWasBlock = true;
                      } else {
                        if (prevWasBlock) {
                          out += '\\n';
                          prevWasBlock = false;
                        }
                        walkChildren(child, false);
                        hasInlineBefore = true;
                      }
                    }
                    recordBoundary(parent, children.length);
                  };
                  walkChildren(root, true);
                  return { value: out, selStart, selEnd };
                };
                const readSnapshot = () => {
                  if (kind === 'value') {
                    let selStart = null;
                    let selEnd = null;
                    try {
                      if (typeof el.selectionStart === 'number') selStart = el.selectionStart;
                      if (typeof el.selectionEnd === 'number') selEnd = el.selectionEnd;
                    } catch {}
                    return {
                      value: String(el.value ?? ''),
                      selStart,
                      selEnd,
                      badInput: Boolean(el.validity && el.validity.badInput)
                    };
                  }
                  let activeRange = null;
                  try {
                    const win = doc && doc.defaultView;
                    const sel = win && win.getSelection ? win.getSelection() : null;
                    if (sel && sel.rangeCount > 0) {
                      const candidate = sel.getRangeAt(0);
                      if (el.contains(candidate.startContainer) && el.contains(candidate.endContainer)) {
                        activeRange = candidate;
                      }
                    }
                  } catch {}
                  const serialized = serializeContentEditable(el, activeRange);
                  return {
                    value: serialized.value,
                    selStart: serialized.selStart,
                    selEnd: serialized.selEnd,
                    badInput: false
                  };
                };
                if (globalThis.__dcTypeProbe && typeof globalThis.__dcTypeProbe.cleanup === 'function') {
                  try { globalThis.__dcTypeProbe.cleanup(); } catch {}
                }
                const tracker = {
                  token,
                  el,
                  kind,
                  inputFired: false,
                  beforeInputPrevented: false,
                  inputEvents: [],
                  valueAtInputCapture: null,
                  readSnapshot,
                  cleanup: () => {}
                };
                const onBeforeInput = (ev) => {
                  if (ev && ev.defaultPrevented) tracker.beforeInputPrevented = true;
                };
                const captureTarget = (doc && doc.defaultView) || doc;
                const targetWindow = (doc && doc.defaultView) || globalThis;
                const onInputCapture = (ev) => {
                  if (!ev || tracker.valueAtInputCapture !== null) return;
                  const path = typeof ev.composedPath === 'function' ? ev.composedPath() : null;
                  const isTarget = ev.target === el || (Array.isArray(path) && path[0] === el);
                  if (!isTarget) return;
                  try {
                    tracker.valueAtInputCapture = readSnapshot().value;
                  } catch {}
                };
                const onInput = (ev) => {
                  tracker.inputFired = true;
                  if (ev) {
                    tracker.inputEvents.push({
                      inputType: String(ev.inputType || ''),
                      data: typeof ev.data === 'string' ? ev.data : null
                    });
                  }
                };
                if (captureTarget) captureTarget.addEventListener('input', onInputCapture, true);
                el.addEventListener('beforeinput', onBeforeInput, false);
                el.addEventListener('input', onInput, false);
                tracker.cleanup = () => {
                  if (captureTarget) captureTarget.removeEventListener('input', onInputCapture, true);
                  el.removeEventListener('beforeinput', onBeforeInput, false);
                  el.removeEventListener('input', onInput, false);
                  try {
                    if (targetWindow && targetWindow.__dcTypeProbe === tracker) {
                      delete targetWindow.__dcTypeProbe;
                    }
                  } catch {}
                };
                globalThis.__dcTypeProbe = tracker;
                try {
                  if (targetWindow && targetWindow !== globalThis) {
                    targetWindow.__dcTypeProbe = tracker;
                  }
                } catch {}
                const snap = readSnapshot();
                return {
                  editable: true,
                  tag,
                  kind,
                  inputType,
                  value: snap.value,
                  selStart: snap.selStart,
                  selEnd: snap.selEnd,
                  badInput: snap.badInput,
                  token
                };
              })()`,
              returnByValue: true
            },
            5_000,
            signal
          )
          const probeValue = targetProbe?.result?.value as TypeTargetSnapshot | undefined
          if (probeValue?.crossOriginFrame) {
            throw new ExternalCdpToolError(
              'yobrowser_type_unverified',
              'Focused element is inside a cross-origin iframe and cannot be inspected or verified.',
              {
                status: 'unverified',
                typed: null,
                requestedLength: text.length,
                targetTag: 'IFRAME'
              }
            )
          }
          if (!probeValue?.editable) {
            throw new ExternalCdpToolError(
              'yobrowser_no_editable_target',
              `No editable element is focused (activeElement: ${probeValue?.tag ?? 'NONE'}). Focus an input, textarea, or editable region with yo_browser_click before calling yo_browser_type.`
            )
          }

          let afterSnapshot: TypeAfterSnapshot | null = null
          try {
            await this.sendCdpCommandOnState(state, 'Input.insertText', { text }, 20_000, signal)
          } finally {
            const afterRes = await this.sendCdpCommandOnState<CdpEvaluateResponse>(
              state,
              'Runtime.evaluate',
              {
                expression: `(() => {
                  const tracker = globalThis.__dcTypeProbe;
                  if (!tracker || tracker.token !== ${JSON.stringify(probeToken)}) return null;
                  try { tracker.cleanup(); } catch {}
                  delete globalThis.__dcTypeProbe;
                  const connected = Boolean(tracker.el && tracker.el.isConnected);
                  const snap = connected ? tracker.readSnapshot() : { value: '', selStart: null, selEnd: null, badInput: false };
                  return {
                    connected,
                    value: snap.value,
                    selStart: snap.selStart,
                    selEnd: snap.selEnd,
                    badInput: snap.badInput,
                    inputFired: Boolean(tracker.inputFired),
                    beforeInputPrevented: Boolean(tracker.beforeInputPrevented),
                    inputEvents: Array.isArray(tracker.inputEvents) ? tracker.inputEvents : [],
                    valueAtInputCapture:
                      typeof tracker.valueAtInputCapture === 'string'
                        ? tracker.valueAtInputCapture
                        : null
                  };
                })()`,
                returnByValue: true
              },
              3_000
            ).catch(() => null)
            afterSnapshot =
              (afterRes?.result?.value as TypeAfterSnapshot | null | undefined) ?? null
          }

          if (signal?.aborted) {
            throw createAbortError(signal)
          }
          if (this.sessions.get(conversationId) === state && state.previewMode !== 'stopped') {
            void this.captureAndEmitPreviewFrame(state)
          }

          const outcome = evaluateTypeInsertionOutcome(text, probeValue, afterSnapshot)
          if (outcome.status === 'partial') {
            throw new ExternalCdpToolError(
              'yobrowser_type_partial',
              `Input truncated: wrote ${outcome.typed} of ${outcome.requestedLength} characters into ${probeValue.tag}.`,
              {
                status: outcome.status,
                typed: outcome.typed,
                requestedLength: outcome.requestedLength,
                actualText: outcome.actualText,
                verified: outcome.verified,
                targetTag: probeValue.tag
              }
            )
          }
          if (outcome.status === 'not_written') {
            const finalValue = outcome.actualValue ?? afterSnapshot?.value
            throw new ExternalCdpToolError(
              'yobrowser_type_rejected',
              `Input rejected: wrote 0 of ${outcome.requestedLength} characters into ${probeValue.tag} (value unchanged: ${JSON.stringify(finalValue ?? '')}).`,
              {
                status: outcome.status,
                typed: 0,
                requestedLength: outcome.requestedLength,
                actualText: '',
                actualValue: finalValue,
                valueChanged: false,
                verified: outcome.verified,
                targetTag: probeValue.tag
              }
            )
          }
          if (outcome.status === 'unverified') {
            const finalValue = outcome.actualValue ?? afterSnapshot?.value
            const message = outcome.pageModified
              ? `Input value was modified by page script: requested ${outcome.requestedLength} character(s), final value is ${JSON.stringify(finalValue ?? '')} in ${probeValue.tag}.`
              : `Could not verify that ${outcome.requestedLength} characters were written into ${probeValue.tag}${typeof finalValue === 'string' ? ` (current value: ${JSON.stringify(finalValue)})` : ''}.`
            throw new ExternalCdpToolError('yobrowser_type_unverified', message, {
              status: outcome.status,
              typed: null,
              requestedLength: outcome.requestedLength,
              actualText: outcome.actualText,
              actualValue: finalValue,
              pageModified: Boolean(outcome.pageModified),
              verified: false,
              targetTag: probeValue.tag
            })
          }

          if (outcome.status === 'written_normalized_whitespace') {
            const converted = outcome.nbspConvertedCount ?? 0
            return JSON.stringify({
              typed: outcome.typed,
              requestedLength: outcome.requestedLength,
              status: outcome.status,
              verified: true,
              targetTag: probeValue.tag,
              actualText: outcome.actualText,
              whitespaceNormalized: true,
              nbspConvertedCount: converted,
              note: `All ${outcome.requestedLength} characters were written into ${probeValue.tag}; the browser converted ${converted} ASCII space(s) (U+0020) to non-breaking spaces (U+00A0) in rich-text contenteditable.`
            })
          }

          return JSON.stringify({
            typed: outcome.typed,
            requestedLength: outcome.requestedLength,
            status: outcome.status,
            verified: outcome.verified,
            targetTag: probeValue.tag
          })
        }
        default:
          throw new Error(`Unsupported external CDP browser tool: ${toolName}`)
      }
    }
  }

  constructor(options: ExternalCdpBrowserAdapterOptions) {
    this.userDataPath = options.userDataPath
    this.overrideExecutable = options.browserExecutablePath
    this.fixedEndpointUrl = options.cdpEndpointUrl?.replace(/\/+$/, '')
    this.headless = options.headless ?? true
    this.emitEvent = options.emitEvent
    this.previewCaptureIntervalMs = Math.max(
      150,
      options.previewCaptureIntervalMs ?? DEFAULT_PREVIEW_INTERVAL_MS
    )
  }

  private getProfileDir(): string {
    return path.join(this.userDataPath, 'external-cdp-profile')
  }

  private getProfileOwnerPath(profileDir: string): string {
    return path.join(profileDir, PROFILE_OWNER_FILE)
  }

  private writeProfileOwner(profileDir: string, pid: number | undefined): void {
    if (!pid || !Number.isInteger(pid) || pid <= 1) return
    try {
      const record: ProfileOwnerRecord = {
        pid,
        profileDir,
        createdAt: Date.now()
      }
      fs.writeFileSync(this.getProfileOwnerPath(profileDir), JSON.stringify(record), 'utf8')
    } catch {
      // non-fatal
    }
  }

  private clearProfileOwner(profileDir: string, expectedPid?: number): void {
    const ownerPath = this.getProfileOwnerPath(profileDir)
    try {
      if (!fs.existsSync(ownerPath)) return
      if (expectedPid !== undefined) {
        const parsed = JSON.parse(fs.readFileSync(ownerPath, 'utf8')) as Partial<ProfileOwnerRecord>
        if (parsed.pid !== expectedPid) return
      }
      fs.rmSync(ownerPath, { force: true })
    } catch {
      // ignore
    }
  }

  /**
   * Reclaims ONLY an orphaned Chromium process previously spawned by DeepChat for this exact
   * external-cdp-profile directory (verified via --user-data-dir=<profileDir>), never touching
   * any user Chrome instance (X14).
   */
  private reclaimStaleOwnedProfileProcess(profileDir: string): boolean {
    const ownerPath = this.getProfileOwnerPath(profileDir)
    let reclaimed = false
    try {
      if (fs.existsSync(ownerPath)) {
        const raw = fs.readFileSync(ownerPath, 'utf8')
        const parsed = JSON.parse(raw) as Partial<ProfileOwnerRecord>
        const pid = typeof parsed.pid === 'number' ? parsed.pid : -1
        if (pid > 1 && pid !== process.pid && processOwnsProfileDir(pid, profileDir)) {
          try {
            process.kill(pid, 'SIGTERM')
          } catch {
            // ignore
          }
          const deadline = Date.now() + 1_500
          while (Date.now() < deadline && isProcessAlive(pid)) {
            waitMsSync(40)
          }
          if (isProcessAlive(pid) && processOwnsProfileDir(pid, profileDir)) {
            try {
              process.kill(pid, 'SIGKILL')
            } catch {
              // ignore
            }
            waitMsSync(80)
          }
          reclaimed = !isProcessAlive(pid)
        }
        fs.rmSync(ownerPath, { force: true })
        for (const lockName of ['SingletonLock', 'SingletonSocket', 'SingletonCookie']) {
          const lockPath = path.join(profileDir, lockName)
          try {
            if (fs.lstatSync(lockPath)) {
              fs.rmSync(lockPath, { force: true })
            }
          } catch {
            // lock file not present
          }
        }
      }
    } catch {
      // ignore malformed owner metadata
    }
    return reclaimed
  }

  private registerProcessExitCleanup(): void {
    if (this.exitHandlerRegistered) return
    this.exitHandlerRegistered = true
    process.once('exit', this.onProcessExit)
  }

  private unregisterProcessExitCleanup(): void {
    if (!this.exitHandlerRegistered) return
    this.exitHandlerRegistered = false
    process.off('exit', this.onProcessExit)
  }

  private killBrowserChildSync(): void {
    const child = this.browserChild
    if (!child) return
    const pid = child.pid
    if (child.exitCode === null) {
      try {
        child.kill('SIGTERM')
      } catch {
        // ignore
      }
    }
    this.clearProfileOwner(this.getProfileDir(), pid)
  }

  private getSessionGeneration(sessionId: string): number {
    return this.sessionGenerations.get(sessionId) ?? 0
  }

  private bumpSessionGeneration(sessionId: string): number {
    const next = this.getSessionGeneration(sessionId) + 1
    this.sessionGenerations.set(sessionId, next)
    return next
  }

  private requireActivePageSession(sessionId: string, toolName: string): CdpSessionState {
    const state = this.sessions.get(sessionId)
    if (
      !state ||
      !state.ws ||
      state.ws.readyState !== WebSocket.OPEN ||
      !state.url ||
      state.url === 'about:blank'
    ) {
      throw new ExternalCdpToolError(
        'yobrowser_not_ready',
        `No active webpage is open for this session. Call yo_browser_navigate first before calling ${toolName}.`
      )
    }
    return state
  }

  private async requireReadyActivePageSession(
    sessionId: string,
    toolName: string,
    signal?: AbortSignal
  ): Promise<CdpSessionState> {
    const existing = this.sessions.get(sessionId)
    if (existing?.switchingTargetPromise) {
      await awaitWithSignals(existing.switchingTargetPromise, [signal]).catch(() => {})
    }
    return this.requireActivePageSession(sessionId, toolName)
  }

  private hasRecentWindowOpenForSession(sessionId: string): boolean {
    const cutoff = Date.now() - 3_000
    return this.recentWindowOpens.some((e) => e.sessionId === sessionId && e.createdAt >= cutoff)
  }

  private async waitForPendingPopupSwitch(
    state: CdpSessionState,
    signal?: AbortSignal
  ): Promise<void> {
    // Allow Page.windowOpen / Target.targetCreated events from a just-dispatched click/script
    // to land and initiate switchSessionToTarget before returning control to the caller.
    if (!state.switchingTargetPromise && this.hasRecentWindowOpenForSession(state.sessionId)) {
      const deadline = Date.now() + 250
      while (
        !state.switchingTargetPromise &&
        this.hasRecentWindowOpenForSession(state.sessionId) &&
        Date.now() < deadline &&
        !signal?.aborted &&
        this.sessions.get(state.sessionId) === state
      ) {
        await new Promise((resolve) => setTimeout(resolve, 15))
      }
    }
    if (!state.switchingTargetPromise && !signal?.aborted) {
      // Brief micro-window in case Target.targetCreated arrives right after mouseReleased
      // on fast local links before Page.windowOpen is processed.
      await new Promise((resolve) => setTimeout(resolve, 25))
    }
    while (
      state.switchingTargetPromise &&
      !signal?.aborted &&
      this.sessions.get(state.sessionId) === state
    ) {
      const pending = state.switchingTargetPromise
      await awaitWithSignals(pending, [signal]).catch(() => {})
      if (state.switchingTargetPromise === pending) break
    }
  }

  private async readViewportMetrics(
    state: CdpSessionState,
    signal?: AbortSignal
  ): Promise<{
    width: number
    height: number
    scrollX: number
    scrollY: number
    scrollWidth: number
    scrollHeight: number
  } | null> {
    const evalRes = await this.sendCdpCommandOnState<CdpEvaluateResponse>(
      state,
      'Runtime.evaluate',
      {
        expression: `(() => ({
          width: typeof window.innerWidth === 'number' ? window.innerWidth : 0,
          height: typeof window.innerHeight === 'number' ? window.innerHeight : 0,
          scrollX: typeof window.scrollX === 'number' ? window.scrollX : 0,
          scrollY: typeof window.scrollY === 'number' ? window.scrollY : 0,
          scrollWidth: document.documentElement ? document.documentElement.scrollWidth : 0,
          scrollHeight: document.documentElement ? document.documentElement.scrollHeight : 0
        }))()`,
        returnByValue: true
      },
      3_000,
      signal
    ).catch(() => null)
    const val = evalRes?.result?.value as
      | {
          width?: number
          height?: number
          scrollX?: number
          scrollY?: number
          scrollWidth?: number
          scrollHeight?: number
        }
      | undefined
    if (
      val &&
      typeof val === 'object' &&
      typeof val.width === 'number' &&
      typeof val.height === 'number' &&
      val.width > 0 &&
      val.height > 0
    ) {
      return {
        width: val.width,
        height: val.height,
        scrollX: typeof val.scrollX === 'number' ? val.scrollX : 0,
        scrollY: typeof val.scrollY === 'number' ? val.scrollY : 0,
        scrollWidth: typeof val.scrollWidth === 'number' ? val.scrollWidth : val.width,
        scrollHeight: typeof val.scrollHeight === 'number' ? val.scrollHeight : val.height
      }
    }
    const layout = await this.sendCdpCommandOnState<{
      cssLayoutViewport?: {
        clientWidth?: number
        clientHeight?: number
        pageX?: number
        pageY?: number
      }
      cssContentSize?: { width?: number; height?: number }
      layoutViewport?: {
        clientWidth?: number
        clientHeight?: number
        pageX?: number
        pageY?: number
      }
      contentSize?: { width?: number; height?: number }
    }>(state, 'Page.getLayoutMetrics', {}, 2_000, signal).catch(() => null)
    const vp = layout?.cssLayoutViewport ?? layout?.layoutViewport
    const cs = layout?.cssContentSize ?? layout?.contentSize
    if (
      vp &&
      typeof vp.clientWidth === 'number' &&
      typeof vp.clientHeight === 'number' &&
      vp.clientWidth > 0 &&
      vp.clientHeight > 0
    ) {
      return {
        width: vp.clientWidth,
        height: vp.clientHeight,
        scrollX: vp.pageX ?? 0,
        scrollY: vp.pageY ?? 0,
        scrollWidth: cs?.width ?? vp.clientWidth,
        scrollHeight: cs?.height ?? vp.clientHeight
      }
    }
    return null
  }

  private emitStatusChanged(
    sessionId: string,
    reason: 'created' | 'updated' | 'closed' | 'focused' | 'visibility',
    status: YoBrowserStatus | null
  ): void {
    if (!this.emitEvent) return
    try {
      this.emitEvent('browser.status.changed', {
        sessionId,
        reason,
        windowId: 1,
        visible: false,
        status,
        version: Date.now()
      })
    } catch {
      // ignore event emission failures
    }
  }

  private async spawnExternalChromiumOnce(
    binary: string,
    profileDir: string
  ): Promise<{
    child: ChildProcess
    origin: string
  }> {
    const args = [
      '--remote-debugging-port=0',
      `--user-data-dir=${profileDir}`,
      '--no-first-run',
      '--no-default-browser-check',
      ...(this.headless ? ['--headless=new'] : []),
      'about:blank'
    ]

    const child = spawn(binary, args, {
      stdio: ['ignore', 'pipe', 'pipe'],
      windowsHide: true
    })
    this.browserChild = child
    this.registerProcessExitCleanup()
    this.writeProfileOwner(profileDir, child.pid)

    child.once('exit', () => {
      if (this.browserChild === child) {
        this.browserChild = null
        this.debugHttpOrigin = null
      }
      this.clearProfileOwner(profileDir, child.pid)
    })

    const wsUrl = await new Promise<string>((resolve, reject) => {
      let stderrBuf = ''
      const timer = setTimeout(() => {
        try {
          child.kill('SIGTERM')
        } catch {
          // ignore
        }
        reject(new Error('Timed out waiting for external Chromium CDP debugging endpoint'))
      }, 15_000)

      const onData = (chunk: Buffer | string) => {
        stderrBuf += typeof chunk === 'string' ? chunk : chunk.toString('utf8')
        const match = stderrBuf.match(/DevTools listening on (ws:\/\/[^\s]+)/)
        if (match) {
          clearTimeout(timer)
          child.stderr?.off('data', onData)
          resolve(match[1])
        }
      }
      child.stderr?.on('data', onData)
      child.once('exit', (code) => {
        clearTimeout(timer)
        child.stderr?.off('data', onData)
        const err = new Error(`External Chromium exited early with code ${code ?? -1}`) as Error & {
          exitCode?: number | null
        }
        err.exitCode = code
        reject(err)
      })
    })

    const parsed = new URL(wsUrl)
    return {
      child,
      origin: `http://${parsed.host}`
    }
  }

  private async ensureDebugHttpOrigin(): Promise<string> {
    if (this.fixedEndpointUrl) {
      return this.fixedEndpointUrl
    }
    if (this.debugHttpOrigin && this.browserChild && this.browserChild.exitCode === null) {
      return this.debugHttpOrigin
    }
    if (this.launchingOriginPromise) {
      return await this.launchingOriginPromise
    }

    const launchPromise = (async () => {
      const binary = detectExternalChromiumBinary(this.overrideExecutable)
      if (!binary) {
        throw new Error(
          'No external Chrome/Edge/Chromium installation found. Set DEEPCHAT_EXTERNAL_BROWSER_BIN or install Chrome/Edge.'
        )
      }

      const profileDir = this.getProfileDir()
      fs.mkdirSync(profileDir, { recursive: true })
      this.reclaimStaleOwnedProfileProcess(profileDir)

      try {
        const spawned = await this.spawnExternalChromiumOnce(binary, profileDir)
        this.debugHttpOrigin = spawned.origin
        return spawned.origin
      } catch (err) {
        const exitCode = (err as { exitCode?: number | null }).exitCode
        if (exitCode === 21) {
          const reclaimed = this.reclaimStaleOwnedProfileProcess(profileDir)
          if (reclaimed) {
            const retried = await this.spawnExternalChromiumOnce(binary, profileDir)
            this.debugHttpOrigin = retried.origin
            return retried.origin
          }
          throw new Error(
            `External Chromium exited early with code 21: profile directory "${profileDir}" is locked (SingletonLock) by another running browser process.`
          )
        }
        throw err
      }
    })()

    this.launchingOriginPromise = launchPromise
    try {
      return await launchPromise
    } finally {
      if (this.launchingOriginPromise === launchPromise) {
        this.launchingOriginPromise = null
      }
    }
  }

  /**
   * Connects to Chrome's browser-level CDP endpoint to receive push Target.targetInfoChanged
   * (dynamic document.title changes — W01) and Target.targetDestroyed (external tab close — V03).
   */
  private async ensureBrowserTargetMonitor(origin: string): Promise<void> {
    if (this.browserWs && this.browserWs.readyState === WebSocket.OPEN) {
      return
    }
    if (this.browserWsPromise) {
      await this.browserWsPromise
      return
    }
    const connectPromise = (async () => {
      try {
        const resp = await fetch(`${origin}/json/version`)
        if (!resp.ok) return
        const info = (await resp.json()) as { webSocketDebuggerUrl?: string }
        if (!info?.webSocketDebuggerUrl) return

        const ws = new WebSocket(info.webSocketDebuggerUrl)
        await new Promise<void>((resolve, reject) => {
          const timer = setTimeout(() => reject(new Error('browser ws timeout')), 3_000)
          ws.addEventListener('open', () => {
            clearTimeout(timer)
            resolve()
          })
          ws.addEventListener('error', () => {
            clearTimeout(timer)
            reject(new Error('browser ws error'))
          })
        })

        this.browserWs = ws
        ws.addEventListener('message', (event) => {
          try {
            const msg = JSON.parse(String(event.data)) as {
              method?: string
              params?: Record<string, unknown>
            }
            if (!msg.method) return
            if (msg.method === 'Target.targetCreated') {
              const targetInfo = msg.params?.targetInfo as
                | {
                    targetId?: string
                    type?: string
                    title?: string
                    url?: string
                    openerId?: string
                  }
                | undefined
              if (!targetInfo?.targetId || targetInfo.type !== 'page') return
              if (this.findSessionByOwnedTargetId(targetInfo.targetId)) return

              // W21: attribute popup pages (<a target="_blank">, window.open) strictly to their
              // owning session via openerId (or a matching recent Page.windowOpen for noopener),
              // never claiming unrelated sessions or external Chrome tabs.
              let ownerState =
                typeof targetInfo.openerId === 'string'
                  ? this.findSessionByOwnedTargetId(targetInfo.openerId)
                  : null
              let expectedUrl = typeof targetInfo.url === 'string' ? targetInfo.url : ''
              if (!ownerState && this.creatingIsolatedTargetCount === 0) {
                const matched = this.consumeMatchingWindowOpen(expectedUrl)
                if (matched) {
                  ownerState = this.sessions.get(matched.sessionId) ?? null
                  if (!expectedUrl || expectedUrl === 'about:blank') {
                    expectedUrl = matched.url
                  }
                }
              } else if (ownerState) {
                // Consume any matching Page.windowOpen record for this session so it cannot
                // later match an unrelated target.
                this.consumeMatchingWindowOpen(expectedUrl, ownerState.sessionId)
              }

              if (ownerState && this.sessions.get(ownerState.sessionId) === ownerState) {
                ownerState.ownedTargetIds.add(targetInfo.targetId)
                void this.switchSessionToTarget(ownerState, targetInfo.targetId, {
                  pushCurrentToStack: true,
                  expectedUrl
                })
              }
            } else if (msg.method === 'Target.targetInfoChanged') {
              const targetInfo = msg.params?.targetInfo as
                | { targetId?: string; type?: string; title?: string; url?: string }
                | undefined
              if (!targetInfo?.targetId || targetInfo.type !== 'page') return
              const state = this.findSessionByTargetId(targetInfo.targetId)
              if (!state || state.loading || this.isSessionInErrorState(state)) return
              if (isChromeErrorUrl(targetInfo.url)) return
              if (typeof targetInfo.title === 'string' && targetInfo.title !== state.title) {
                void this.refreshLiveTitle(state)
              }
            } else if (msg.method === 'Target.targetDestroyed') {
              const targetId = typeof msg.params?.targetId === 'string' ? msg.params.targetId : null
              if (!targetId) return
              const state = this.findSessionByOwnedTargetId(targetId)
              if (!state) return
              state.ownedTargetIds.delete(targetId)
              const stackIdx = state.targetStack.indexOf(targetId)
              if (stackIdx !== -1) {
                state.targetStack.splice(stackIdx, 1)
              }
              if (state.targetId === targetId) {
                this.handleActiveTargetLost(state)
              }
            }
          } catch {
            // ignore malformed browser-level CDP events
          }
        })
        ws.addEventListener('close', () => {
          if (this.browserWs === ws) {
            this.browserWs = null
          }
        })
        ws.send(
          JSON.stringify({
            id: this.browserWsNextCmdId++,
            method: 'Target.setDiscoverTargets',
            params: { discover: true }
          })
        )
      } catch {
        // Optional on minimal CDP mocks that do not implement /json/version
      }
    })()

    this.browserWsPromise = connectPromise
    try {
      await connectPromise
    } finally {
      if (this.browserWsPromise === connectPromise) {
        this.browserWsPromise = null
      }
    }
  }

  private findSessionByTargetId(targetId: string): CdpSessionState | null {
    for (const state of this.sessions.values()) {
      if (state.targetId === targetId) {
        return state
      }
    }
    return null
  }

  private findSessionByOwnedTargetId(targetId: string): CdpSessionState | null {
    for (const state of this.sessions.values()) {
      if (state.targetId === targetId || state.ownedTargetIds.has(targetId)) {
        return state
      }
    }
    return null
  }

  private consumeMatchingWindowOpen(
    targetUrl: string,
    restrictSessionId?: string
  ): { sessionId: string; url: string } | null {
    const now = Date.now()
    for (let i = this.recentWindowOpens.length - 1; i >= 0; i -= 1) {
      if (now - this.recentWindowOpens[i].createdAt > 4_000) {
        this.recentWindowOpens.splice(i, 1)
      }
    }
    const idx = this.recentWindowOpens.findIndex((entry) => {
      if (restrictSessionId && entry.sessionId !== restrictSessionId) return false
      if (!targetUrl || targetUrl === 'about:blank') {
        return now - entry.createdAt <= 1_500
      }
      return (
        entry.url === targetUrl ||
        targetUrl.startsWith(entry.url) ||
        entry.url.startsWith(targetUrl)
      )
    })
    if (idx === -1) return null
    const [matched] = this.recentWindowOpens.splice(idx, 1)
    return { sessionId: matched.sessionId, url: matched.url }
  }

  private handleActiveTargetLost(state: CdpSessionState): void {
    if (this.sessions.get(state.sessionId) !== state) return
    const lostTargetId = state.targetId
    state.ownedTargetIds.delete(lostTargetId)
    while (state.targetStack.length > 0) {
      const fallbackTargetId = state.targetStack.pop()!
      if (!state.ownedTargetIds.has(fallbackTargetId)) continue
      const oldWs = state.ws
      state.ws = null
      state.targetId = fallbackTargetId
      if (oldWs) {
        try {
          oldWs.close()
        } catch {
          // ignore
        }
      }
      void this.switchSessionToTarget(state, fallbackTargetId, {
        pushCurrentToStack: false
      })
      return
    }
    this.handleSessionTargetClosed(state)
  }

  private attachPageSessionWebSocket(state: CdpSessionState, ws: WebSocket): void {
    ws.addEventListener('message', (event) => {
      if (state.ws !== ws) return
      try {
        const msg = JSON.parse(String(event.data)) as {
          id?: number
          method?: string
          params?: Record<string, unknown>
          result?: unknown
          error?: { message?: string }
        }
        if (typeof msg.id === 'number') {
          const waiter = state.pending.get(msg.id)
          if (waiter) {
            state.pending.delete(msg.id)
            if (msg.error) {
              waiter.reject(new Error(msg.error.message ?? 'CDP command failed'))
            } else {
              waiter.resolve(msg.result)
            }
          }
          return
        }
        if (typeof msg.method === 'string') {
          this.handleCdpEvent(state, msg.method, msg.params ?? {})
        }
      } catch {
        // ignore malformed CDP message
      }
    })

    ws.addEventListener('close', () => {
      // Ignore detach of an old tab's WS after switching active targets within the same session.
      if (state.ws !== ws) return
      this.handleActiveTargetLost(state)
    })
  }

  private async initializePageSessionProtocol(
    state: CdpSessionState,
    signal?: AbortSignal
  ): Promise<void> {
    await this.sendCdpCommandOnState(state, 'Page.enable', {}, 5_000, signal).catch(() => {})
    await this.sendCdpCommandOnState(state, 'Runtime.enable', {}, 5_000, signal).catch(() => {})
    await this.sendCdpCommandOnState(
      state,
      'Runtime.addBinding',
      { name: TITLE_CHANGE_BINDING },
      5_000,
      signal
    ).catch(() => {})
    await this.sendCdpCommandOnState(
      state,
      'Page.addScriptToEvaluateOnNewDocument',
      { source: TITLE_OBSERVER_SCRIPT },
      5_000,
      signal
    ).catch(() => {})
    await this.sendCdpCommandOnState(
      state,
      'Page.addScriptToEvaluateOnNewDocument',
      { source: INPUT_CAPTURE_OBSERVER_SCRIPT },
      5_000,
      signal
    ).catch(() => {})
  }

  private async resolveTargetWsUrl(origin: string, targetId: string): Promise<string> {
    try {
      const resp = await fetch(`${origin}/json/list`)
      if (resp.ok) {
        const list = (await resp.json()) as Array<{ id?: string; webSocketDebuggerUrl?: string }>
        const found = list.find((item) => item.id === targetId && item.webSocketDebuggerUrl)
        if (found?.webSocketDebuggerUrl) {
          return found.webSocketDebuggerUrl
        }
      }
    } catch {
      // fall back to conventional CDP page WS URL
    }
    return `${origin.replace(/^http/i, 'ws')}/devtools/page/${encodeURIComponent(targetId)}`
  }

  private async switchSessionToTarget(
    state: CdpSessionState,
    nextTargetId: string,
    options: { pushCurrentToStack: boolean; expectedUrl?: string }
  ): Promise<void> {
    const prevSwitch = state.switchingTargetPromise
    const runSwitch = (async () => {
      if (prevSwitch) {
        await prevSwitch.catch(() => {})
      }
      if (this.sessions.get(state.sessionId) !== state) return
      if (!state.ownedTargetIds.has(nextTargetId)) return
      if (state.targetId === nextTargetId && state.ws && state.ws.readyState === WebSocket.OPEN) {
        return
      }

      const origin = this.fixedEndpointUrl || this.debugHttpOrigin
      if (!origin) return

      const previousTargetId = state.targetId
      if (
        options.pushCurrentToStack &&
        previousTargetId &&
        previousTargetId !== nextTargetId &&
        state.ownedTargetIds.has(previousTargetId)
      ) {
        const existingIdx = state.targetStack.indexOf(previousTargetId)
        if (existingIdx !== -1) state.targetStack.splice(existingIdx, 1)
        state.targetStack.push(previousTargetId)
      }

      const nextWsUrl = await this.resolveTargetWsUrl(origin, nextTargetId)
      if (this.sessions.get(state.sessionId) !== state) return

      const newWs = new WebSocket(nextWsUrl)
      try {
        await new Promise<void>((resolve, reject) => {
          const timer = setTimeout(
            () => reject(new Error('Popup CDP WebSocket open timed out')),
            5_000
          )
          newWs.addEventListener('open', () => {
            clearTimeout(timer)
            resolve()
          })
          newWs.addEventListener('error', () => {
            clearTimeout(timer)
            reject(new Error('Popup CDP WebSocket connection failed'))
          })
        })
      } catch {
        try {
          newWs.close()
        } catch {
          // ignore
        }
        return
      }

      if (this.sessions.get(state.sessionId) !== state) {
        try {
          newWs.close()
        } catch {
          // ignore
        }
        return
      }

      const oldWs = state.ws
      state.ws = null
      if (options.pushCurrentToStack) {
        state.lastPopupSeq += 1
      }
      this.settleNavWaiter(state, { superseded: true })
      const switchError = new TabSwitchedDuringCommandError(
        nextTargetId,
        options.pushCurrentToStack
      )
      for (const waiter of state.pending.values()) {
        waiter.reject(switchError)
      }
      state.pending.clear()
      if (oldWs) {
        try {
          oldWs.close()
        } catch {
          // ignore
        }
      }

      state.targetId = nextTargetId
      state.wsUrl = nextWsUrl
      state.mainFrameId = null
      state.frameLoading = false
      state.documentLoading = false
      state.loading = false
      state.lastError = null
      state.pageStatus = BrowserPageStatus.Ready
      if (options.expectedUrl && options.expectedUrl !== 'about:blank') {
        state.url = options.expectedUrl
      }
      state.ws = newWs
      this.attachPageSessionWebSocket(state, newWs)
      await this.initializePageSessionProtocol(state)

      // Give a freshly opened popup target a short window to finish initial navigation/load.
      if (options.pushCurrentToStack) {
        const expectRealUrl = Boolean(options.expectedUrl && options.expectedUrl !== 'about:blank')
        const deadline = Date.now() + (expectRealUrl ? 4_000 : 200)
        while (
          this.sessions.get(state.sessionId) === state &&
          state.targetId === nextTargetId &&
          state.ws === newWs &&
          Date.now() < deadline
        ) {
          const snap = await this.sendCdpCommandOnState<CdpEvaluateResponse>(
            state,
            'Runtime.evaluate',
            {
              expression: '({ href: location.href || "", readyState: document.readyState || "" })',
              returnByValue: true
            },
            1_000
          ).catch(() => null)
          const val = snap?.result?.value as { href?: string; readyState?: string } | undefined
          if (val && typeof val === 'object') {
            const hrefReady = !expectRealUrl || (Boolean(val.href) && val.href !== 'about:blank')
            if (hrefReady && val.readyState === 'complete') {
              break
            }
          }
          await new Promise((resolve) => setTimeout(resolve, 25))
        }
      }

      if (this.sessions.get(state.sessionId) === state && state.targetId === nextTargetId) {
        await this.syncNavigationState(state.sessionId).catch(() => {})
        this.emitStatusChanged(state.sessionId, 'updated', this.toStatus(state.sessionId))
        if (state.previewMode !== 'stopped') {
          void this.captureAndEmitPreviewFrame(state)
        }
      }
    })()

    state.switchingTargetPromise = runSwitch
    try {
      await runSwitch
    } finally {
      if (state.switchingTargetPromise === runSwitch) {
        state.switchingTargetPromise = null
      }
    }
  }

  private async refreshLiveTitle(state: CdpSessionState): Promise<void> {
    if (
      this.sessions.get(state.sessionId) !== state ||
      !state.ws ||
      state.ws.readyState !== WebSocket.OPEN ||
      state.loading ||
      this.isSessionInErrorState(state)
    ) {
      return
    }
    const evalRes = await this.sendCdpCommandOnState<CdpEvaluateResponse>(
      state,
      'Runtime.evaluate',
      {
        expression: '({ title: document.title, href: location.href })',
        returnByValue: true
      },
      2_000
    ).catch(() => null)

    if (
      this.sessions.get(state.sessionId) !== state ||
      state.loading ||
      this.isSessionInErrorState(state)
    ) {
      return
    }
    const live = evalRes?.result?.value as { title?: string; href?: string } | undefined
    if (!live || typeof live !== 'object' || isChromeErrorUrl(live.href)) {
      return
    }
    const nextTitle = typeof live.title === 'string' ? live.title : ''
    if (nextTitle !== state.title) {
      state.title = nextTitle
      state.updatedAt = Date.now()
      this.emitStatusChanged(state.sessionId, 'updated', this.toStatus(state.sessionId))
    }
  }

  /**
   * Allocates a dedicated Chrome page target per sessionId (T02) so independent sessions never
   * share DOM state, navigation history, or destruction lifecycle.
   */
  private async createIsolatedPageTarget(origin: string): Promise<{
    id: string
    url: string
    title: string
    webSocketDebuggerUrl: string
  }> {
    this.creatingIsolatedTargetCount += 1
    try {
      const newUrl = `${origin}/json/new?about:blank`
      let resp = await fetch(newUrl, { method: 'PUT' })
      if (resp.status === 405) {
        resp = await fetch(newUrl, { method: 'GET' })
      }
      if (resp.ok) {
        const created = (await resp.json()) as {
          id?: string
          url?: string
          title?: string
          webSocketDebuggerUrl?: string
        }
        if (created?.id && created.webSocketDebuggerUrl) {
          return {
            id: created.id,
            url: created.url ?? 'about:blank',
            title: created.title ?? '',
            webSocketDebuggerUrl: created.webSocketDebuggerUrl
          }
        }
      }

      // Fallback for minimal CDP endpoints that do not expose /json/new: pick an unclaimed page target.
      const listResp = await fetch(`${origin}/json/list`)
      if (!listResp.ok) {
        throw new Error(`CDP target discovery failed with HTTP ${listResp.status}`)
      }
      const targets = (await listResp.json()) as Array<{
        id?: string
        type?: string
        url?: string
        title?: string
        webSocketDebuggerUrl?: string
      }>
      const claimed = new Set(Array.from(this.sessions.values()).map((s) => s.targetId))
      const pageTarget =
        targets.find(
          (t) => t.type === 'page' && t.webSocketDebuggerUrl && (!t.id || !claimed.has(t.id))
        ) ??
        targets.find((t) => t.type === 'page' && t.webSocketDebuggerUrl) ??
        targets[0]
      if (!pageTarget?.webSocketDebuggerUrl) {
        throw new Error('No debuggable page target available on external Chromium CDP endpoint')
      }
      return {
        id: pageTarget.id ?? `target-${Date.now()}`,
        url: pageTarget.url ?? 'about:blank',
        title: pageTarget.title ?? '',
        webSocketDebuggerUrl: pageTarget.webSocketDebuggerUrl
      }
    } finally {
      this.creatingIsolatedTargetCount = Math.max(0, this.creatingIsolatedTargetCount - 1)
    }
  }

  private settleNavWaiter(state: CdpSessionState, outcome: NavigationOutcome): void {
    const waiter = state.navWaiter
    if (!waiter) return
    state.navWaiter = null
    clearTimeout(waiter.timer)
    waiter.cleanupAbort?.()
    waiter.resolve(outcome)
  }

  private beginNavWaiter(
    state: CdpSessionState,
    timeoutMs: number,
    options: {
      navSeq: number
      targetUrl?: string
      requireCommit?: boolean
      checkReadyOnFrameNavigated?: boolean
      resolveOnSameDocument?: boolean
      signal?: AbortSignal
    }
  ): Promise<NavigationOutcome> {
    if (state.navWaiter) {
      this.settleNavWaiter(state, { superseded: true })
    }
    if (options.signal?.aborted) {
      return Promise.resolve({ aborted: true })
    }
    return new Promise((resolve) => {
      let waiterRef: NavigationWaiter | null = null
      const timer = setTimeout(() => {
        if (state.navWaiter === waiterRef) {
          state.navWaiter = null
        }
        waiterRef?.cleanupAbort?.()
        resolve({ timedOut: true })
      }, timeoutMs)

      let cleanupAbort: (() => void) | undefined
      if (options.signal) {
        const onAbort = () => {
          if (state.navWaiter === waiterRef) {
            // Queue Page.stopLoading on the WS stream BEFORE settling abort so any immediate
            // follow-up Page.navigate sent by the caller is guaranteed to arrive AFTER stopLoading (V04).
            if (state.ws && state.ws.readyState === WebSocket.OPEN) {
              try {
                state.ws.send(
                  JSON.stringify({
                    id: state.nextCmdId++,
                    method: 'Page.stopLoading',
                    params: {}
                  })
                )
              } catch {
                // ignore
              }
            }
            this.settleNavWaiter(state, { aborted: true })
          }
        }
        options.signal.addEventListener('abort', onAbort, { once: true })
        cleanupAbort = () => options.signal?.removeEventListener('abort', onAbort)
      }

      waiterRef = {
        navSeq: options.navSeq,
        resolve,
        timer,
        cleanupAbort,
        targetUrl: options.targetUrl,
        sawTargetCommit: !(options.targetUrl || options.requireCommit),
        checkReadyOnFrameNavigated: options.checkReadyOnFrameNavigated,
        resolveOnSameDocument: options.resolveOnSameDocument
      }
      state.navWaiter = waiterRef
    })
  }

  private handleSessionTargetClosed(state: CdpSessionState): void {
    this.stopPreviewLoop(state)
    this.settleNavWaiter(state, { errorText: 'Browser page was closed' })
    for (const waiter of state.pending.values()) {
      waiter.reject(new Error('CDP WebSocket closed'))
    }
    state.pending.clear()
    state.ws = null
    // V03: remove closed target from active sessions with strict identity guard so a delayed
    // close notification from an older target can never wipe out a newly created session target.
    if (this.sessions.get(state.sessionId) === state) {
      this.sessions.delete(state.sessionId)
      this.emitStatusChanged(state.sessionId, 'closed', null)
    }
  }

  private async ensureSession(sessionId: string, signal?: AbortSignal): Promise<CdpSessionState> {
    if (signal?.aborted) {
      throw createAbortError(signal)
    }
    const existing = this.sessions.get(sessionId)
    if (existing?.switchingTargetPromise) {
      await awaitWithSignals(existing.switchingTargetPromise, [signal]).catch(() => {})
    }
    const afterSwitch = this.sessions.get(sessionId)
    if (afterSwitch && afterSwitch.ws && afterSwitch.ws.readyState === WebSocket.OPEN) {
      return afterSwitch
    }
    const currentGen = this.getSessionGeneration(sessionId)
    const inflight = this.pendingSessionInits.get(sessionId)
    if (
      inflight &&
      inflight.generation === currentGen &&
      !inflight.abortController.signal.aborted
    ) {
      return await awaitWithSignals(inflight.promise, [signal])
    }

    const initAbort = new AbortController()
    const initEntry: PendingSessionInit = {
      generation: currentGen,
      abortController: initAbort,
      promise: null as unknown as Promise<CdpSessionState>
    }

    const isDestroyed = () =>
      this.getSessionGeneration(sessionId) !== currentGen || initAbort.signal.aborted

    const initPromise = (async () => {
      let createdOrigin: string | null = null
      let createdTargetId: string | null = null
      let openedWs: WebSocket | null = null

      const cleanupAbortedInit = async () => {
        if (openedWs) {
          try {
            openedWs.close()
          } catch {
            // ignore
          }
          openedWs = null
        }
        if (createdOrigin && createdTargetId) {
          const targetId = createdTargetId
          createdTargetId = null
          await fetch(`${createdOrigin}/json/close/${encodeURIComponent(targetId)}`).catch(() => {})
        }
      }

      try {
        const origin = await awaitWithSignals(this.ensureDebugHttpOrigin(), [
          initAbort.signal,
          signal
        ])
        if (isDestroyed()) {
          throw new Error('Session browser destroyed')
        }
        if (signal?.aborted) {
          throw createAbortError(signal)
        }
        createdOrigin = origin

        const target = await this.createIsolatedPageTarget(origin)
        createdTargetId = target.id

        if (isDestroyed()) {
          await cleanupAbortedInit()
          throw new Error('Session browser destroyed')
        }
        if (signal?.aborted) {
          await cleanupAbortedInit()
          throw createAbortError(signal)
        }

        const now = Date.now()
        const state: CdpSessionState = {
          sessionId,
          targetId: target.id,
          ownedTargetIds: new Set([target.id]),
          targetStack: [],
          switchingTargetPromise: null,
          lastPopupSeq: 0,
          wsUrl: target.webSocketDebuggerUrl,
          mainFrameId: null,
          url: target.url,
          title: target.title === target.url ? '' : target.title,
          loading: false,
          frameLoading: false,
          documentLoading: false,
          pageStatus: BrowserPageStatus.Idle,
          lastError: null,
          canGoBack: false,
          canGoForward: false,
          createdAt: now,
          updatedAt: now,
          nextCmdId: 1,
          navigationSeq: 0,
          ws: null,
          pending: new Map(),
          navWaiter: null,
          previewMode: 'stopped',
          previewRunId: `cdp-${sessionId}-${now}`,
          previewSequence: 0,
          previewTimer: null,
          previewInFlight: false
        }

        const ws = new WebSocket(state.wsUrl)
        openedWs = ws
        await awaitWithSignals(
          new Promise<void>((resolve, reject) => {
            const timer = setTimeout(
              () => reject(new Error('CDP WebSocket open timed out')),
              10_000
            )
            ws.addEventListener('open', () => {
              clearTimeout(timer)
              resolve()
            })
            ws.addEventListener('error', () => {
              clearTimeout(timer)
              reject(new Error('CDP WebSocket connection failed'))
            })
          }),
          [initAbort.signal, signal]
        )

        if (isDestroyed() || signal?.aborted) {
          await cleanupAbortedInit()
          throw signal?.aborted ? createAbortError(signal) : new Error('Session browser destroyed')
        }

        state.ws = ws
        this.attachPageSessionWebSocket(state, ws)
        await this.initializePageSessionProtocol(state, initAbort.signal)

        // V02: final generation check before registering session or emitting created event
        if (isDestroyed() || signal?.aborted) {
          await cleanupAbortedInit()
          throw signal?.aborted ? createAbortError(signal) : new Error('Session browser destroyed')
        }

        this.sessions.set(sessionId, state)
        await this.ensureBrowserTargetMonitor(origin).catch(() => {})
        this.emitStatusChanged(sessionId, 'created', this.toStatus(sessionId))
        return state
      } catch (err) {
        await cleanupAbortedInit()
        throw err
      }
    })()

    initEntry.promise = initPromise
    this.pendingSessionInits.set(sessionId, initEntry)
    try {
      return await initPromise
    } finally {
      if (this.pendingSessionInits.get(sessionId) === initEntry) {
        this.pendingSessionInits.delete(sessionId)
      }
    }
  }

  private handleCdpEvent(
    state: CdpSessionState,
    method: string,
    params: Record<string, unknown>
  ): void {
    if (method === 'Inspector.detached') {
      this.handleActiveTargetLost(state)
      return
    }

    if (method === 'Page.windowOpen') {
      const url = typeof params.url === 'string' ? params.url : ''
      this.recentWindowOpens.push({
        sessionId: state.sessionId,
        url,
        createdAt: Date.now()
      })
      if (this.recentWindowOpens.length > 32) {
        this.recentWindowOpens.splice(0, this.recentWindowOpens.length - 32)
      }
      return
    }

    if (method === 'Runtime.bindingCalled') {
      if (params.name === TITLE_CHANGE_BINDING && typeof params.payload === 'string') {
        if (state.loading || this.isSessionInErrorState(state) || isChromeErrorUrl(state.url)) {
          return
        }
        if (params.payload !== state.title) {
          state.title = params.payload
          state.updatedAt = Date.now()
          this.emitStatusChanged(state.sessionId, 'updated', this.toStatus(state.sessionId))
        }
      }
      return
    }

    if (method === 'Page.frameStartedLoading') {
      const frameId = typeof params.frameId === 'string' ? params.frameId : null
      if (state.mainFrameId && frameId && frameId !== state.mainFrameId) {
        return
      }
      if (!state.mainFrameId && frameId) {
        state.mainFrameId = frameId
      }
      state.frameLoading = true
      state.loading = true
      state.lastError = null
      state.pageStatus = BrowserPageStatus.Loading
      state.updatedAt = Date.now()
      this.emitStatusChanged(state.sessionId, 'updated', this.toStatus(state.sessionId))
      return
    }

    if (method === 'Page.frameNavigated') {
      const frame = params.frame as
        | { id?: string; parentId?: string; url?: string; unreachableUrl?: string }
        | undefined
      if (!frame || frame.parentId) return
      if (frame.id) {
        state.mainFrameId = frame.id
      }
      state.updatedAt = Date.now()

      if (frame.unreachableUrl || isChromeErrorUrl(frame.url)) {
        const failedUrl = frame.unreachableUrl || state.url
        // Ignore stale error interstitial notifications left over from a previous failed URL
        // after a new navigation to a different targetUrl has already started (T06 recovery).
        if (
          state.navWaiter?.targetUrl &&
          frame.unreachableUrl &&
          frame.unreachableUrl !== state.navWaiter.targetUrl
        ) {
          return
        }
        state.frameLoading = false
        state.documentLoading = false
        state.loading = false
        state.pageStatus = BrowserPageStatus.Error
        if (!state.lastError) {
          state.lastError = `Failed to load ${failedUrl}`
        }
        state.title = state.lastError
        this.settleNavWaiter(state, { unreachableUrl: failedUrl })
        this.emitStatusChanged(state.sessionId, 'updated', this.toStatus(state.sessionId))
        return
      }

      const navType = typeof params.type === 'string' ? params.type : null
      if (frame.url) {
        state.url = frame.url
        state.lastError = null
        if (state.navWaiter) {
          state.navWaiter.sawTargetCommit = true
        }
        if (navType === 'BackForwardCacheRestore') {
          state.frameLoading = false
          state.documentLoading = false
          state.loading = false
          state.pageStatus = BrowserPageStatus.Ready
        } else {
          // W05 / W09 / W11: a cross-document main-frame commit (from click, script, or loadUrl)
          // starts an active document load until loadEventFired / frameStoppedLoading.
          state.title = ''
          state.frameLoading = true
          state.documentLoading = true
          state.loading = true
          state.pageStatus = BrowserPageStatus.Loading
        }
        this.emitStatusChanged(state.sessionId, 'updated', this.toStatus(state.sessionId))
        if (navType !== 'BackForwardCacheRestore') {
          // W20: refresh canGoBack / canGoForward immediately upon commit so sidebar buttons
          // reflect the new history position while slow subresources are still loading.
          void this.refreshNavigationHistoryFlags(state)
        }
      }
      if (navType === 'BackForwardCacheRestore') {
        if (state.navWaiter?.checkReadyOnFrameNavigated) {
          this.settleNavWaiter(state, {})
        } else if (this.sessions.get(state.sessionId) === state) {
          void this.syncNavigationState(state.sessionId)
            .then(() => {
              if (this.sessions.get(state.sessionId) !== state) return
              this.emitStatusChanged(state.sessionId, 'updated', this.toStatus(state.sessionId))
            })
            .catch(() => {})
        }
      } else if (state.navWaiter?.checkReadyOnFrameNavigated && !navType) {
        const waiter = state.navWaiter
        const committedUrl = frame.url
        void this.sendCdpCommandOnState<CdpEvaluateResponse>(
          state,
          'Runtime.evaluate',
          {
            expression: '({ readyState: document.readyState, href: location.href })',
            returnByValue: true
          },
          1_500
        )
          .then((res) => {
            const val = res?.result?.value as { readyState?: string; href?: string } | undefined
            if (
              state.navWaiter === waiter &&
              this.sessions.get(state.sessionId) === state &&
              val?.readyState === 'complete' &&
              (!committedUrl || val.href === committedUrl)
            ) {
              this.settleNavWaiter(state, {})
            }
          })
          .catch(() => {})
      }
      return
    }

    if (method === 'Page.navigatedWithinDocument') {
      const frameId = typeof params.frameId === 'string' ? params.frameId : null
      const url = typeof params.url === 'string' ? params.url : null
      if (url && (!state.mainFrameId || !frameId || frameId === state.mainFrameId)) {
        state.url = url
        state.updatedAt = Date.now()
        // W11 + W14 + W18 + W20: if a cross-document commit is still actively loading resources
        // (documentLoading === true), preserve Loading while updating the URL and history flags.
        // When a goBack/goForward waiter triggered this same-document switch during loading (W18),
        // mark sawTargetCommit so Page.loadEventFired / frameStoppedLoading settles it promptly
        // once resources finish (instead of waiting until the 15s navigation timeout).
        if (state.documentLoading) {
          const sameDocWaiter = state.navWaiter?.resolveOnSameDocument ? state.navWaiter : null
          if (sameDocWaiter) {
            sameDocWaiter.sawTargetCommit = true
          }
          this.emitStatusChanged(state.sessionId, 'updated', this.toStatus(state.sessionId))
          void this.refreshNavigationHistoryFlags(state, {
            checkReadyForSameDocWaiter: sameDocWaiter
          })
          return
        }
        state.lastError = null
        state.frameLoading = false
        state.loading = false
        state.pageStatus = BrowserPageStatus.Ready
        const settledSameDocWaiter = Boolean(state.navWaiter?.resolveOnSameDocument)
        if (settledSameDocWaiter) {
          this.settleNavWaiter(state, {})
          return
        }
        void this.syncNavigationState(state.sessionId)
          .then(() => {
            if (this.sessions.get(state.sessionId) !== state) return
            this.emitStatusChanged(state.sessionId, 'updated', this.toStatus(state.sessionId))
            if (state.previewMode !== 'stopped') {
              void this.captureAndEmitPreviewFrame(state)
            }
          })
          .catch(() => {})
      }
      return
    }

    if (method === 'Page.loadEventFired' || method === 'Page.frameStoppedLoading') {
      if (
        method === 'Page.frameStoppedLoading' &&
        state.mainFrameId &&
        typeof params.frameId === 'string' &&
        params.frameId !== state.mainFrameId
      ) {
        return
      }
      // Do not let a stale load-stop from a previous error page prematurely finish a newly started navigation.
      if (state.navWaiter && !state.navWaiter.sawTargetCommit) {
        return
      }
      state.frameLoading = false
      state.documentLoading = false
      state.loading = false
      state.updatedAt = Date.now()
      if (!state.lastError && state.pageStatus !== BrowserPageStatus.Error) {
        state.pageStatus = BrowserPageStatus.Ready
      }
      this.settleNavWaiter(state, {})
      if (this.sessions.get(state.sessionId) === state) {
        void this.syncNavigationState(state.sessionId)
          .then(() => {
            if (this.sessions.get(state.sessionId) !== state) return
            this.emitStatusChanged(state.sessionId, 'updated', this.toStatus(state.sessionId))
            if (state.previewMode !== 'stopped') {
              void this.captureAndEmitPreviewFrame(state)
            }
          })
          .catch(() => {})
      }
    }
  }

  private async sendCdpCommandOnState<T = Record<string, unknown>>(
    state: CdpSessionState,
    method: string,
    params: Record<string, unknown> = {},
    timeoutMs = 20_000,
    signal?: AbortSignal
  ): Promise<T> {
    if (signal?.aborted) {
      throw createAbortError(signal)
    }
    if (!state.ws || state.ws.readyState !== WebSocket.OPEN) {
      throw new Error('CDP WebSocket is not open')
    }
    const id = state.nextCmdId++
    return await new Promise<T>((resolve, reject) => {
      let settled = false
      const cleanup = () => {
        clearTimeout(timer)
        signal?.removeEventListener('abort', onAbort)
      }
      const onAbort = () => {
        if (settled) return
        settled = true
        state.pending.delete(id)
        cleanup()
        reject(createAbortError(signal))
      }
      const timer = setTimeout(() => {
        if (settled) return
        settled = true
        state.pending.delete(id)
        cleanup()
        reject(new Error(`CDP command timed out: ${method}`))
      }, timeoutMs)

      signal?.addEventListener('abort', onAbort, { once: true })

      state.pending.set(id, {
        resolve: (value) => {
          if (settled) return
          settled = true
          cleanup()
          resolve(value as T)
        },
        reject: (err) => {
          if (settled) return
          settled = true
          cleanup()
          reject(err)
        }
      })
      state.ws!.send(JSON.stringify({ id, method, params }))
    })
  }

  private async refreshNavigationHistoryFlags(
    state: CdpSessionState,
    options?: { checkReadyForSameDocWaiter?: NavigationWaiter | null }
  ): Promise<void> {
    if (
      this.sessions.get(state.sessionId) !== state ||
      !state.ws ||
      state.ws.readyState !== WebSocket.OPEN
    ) {
      return
    }
    const history = await this.sendCdpCommandOnState<CdpNavigationHistoryResult>(
      state,
      'Page.getNavigationHistory',
      {},
      3_000
    ).catch(() => null)
    if (this.sessions.get(state.sessionId) !== state) return
    if (history && Array.isArray(history.entries) && typeof history.currentIndex === 'number') {
      const idx = history.currentIndex
      const entries = history.entries
      const firstRealIdx = entries.findIndex((e) => e.url && e.url !== 'about:blank')
      const minBackIdx = firstRealIdx >= 0 ? firstRealIdx : 0
      const nextCanGoBack = idx > minBackIdx
      const nextCanGoForward = idx >= 0 && idx < entries.length - 1
      if (state.canGoBack !== nextCanGoBack || state.canGoForward !== nextCanGoForward) {
        state.canGoBack = nextCanGoBack
        state.canGoForward = nextCanGoForward
        state.updatedAt = Date.now()
        this.emitStatusChanged(state.sessionId, 'updated', this.toStatus(state.sessionId))
      }
    }

    const waiter = options?.checkReadyForSameDocWaiter
    if (waiter && state.navWaiter === waiter && state.documentLoading) {
      const readyRes = await this.sendCdpCommandOnState<CdpEvaluateResponse>(
        state,
        'Runtime.evaluate',
        { expression: 'document.readyState', returnByValue: true },
        1_500
      ).catch(() => null)
      if (
        this.sessions.get(state.sessionId) === state &&
        state.navWaiter === waiter &&
        readyRes?.result?.value === 'complete'
      ) {
        state.frameLoading = false
        state.documentLoading = false
        state.loading = false
        if (!state.lastError && state.pageStatus !== BrowserPageStatus.Error) {
          state.pageStatus = BrowserPageStatus.Ready
        }
        this.settleNavWaiter(state, {})
      }
    }
  }

  private async syncNavigationState(sessionId: string): Promise<void> {
    const state = this.sessions.get(sessionId)
    if (!state || !state.ws || state.ws.readyState !== WebSocket.OPEN) return

    const history = await this.sendCdpCommandOnState<CdpNavigationHistoryResult>(
      state,
      'Page.getNavigationHistory',
      {},
      5_000
    ).catch(() => null)

    if (this.sessions.get(sessionId) !== state) return

    let historyTitle: string | null = null
    if (history && Array.isArray(history.entries) && typeof history.currentIndex === 'number') {
      const idx = history.currentIndex
      const entries = history.entries
      const firstRealIdx = entries.findIndex((e) => e.url && e.url !== 'about:blank')
      const minBackIdx = firstRealIdx >= 0 ? firstRealIdx : 0
      state.canGoBack = idx > minBackIdx
      state.canGoForward = idx >= 0 && idx < entries.length - 1

      const current = entries[idx]
      if (current) {
        if (isChromeErrorUrl(current.url)) {
          state.pageStatus = BrowserPageStatus.Error
          state.loading = false
          state.title = state.lastError || state.title || state.url
          state.updatedAt = Date.now()
          return
        }
        if (state.pageStatus === BrowserPageStatus.Error && state.lastError) {
          state.updatedAt = Date.now()
          return
        }
        if (current.url) {
          state.url = current.url
        }
        if (typeof current.title === 'string') {
          historyTitle = current.title === current.url ? '' : current.title
        }
      }
    }

    if (state.pageStatus === BrowserPageStatus.Error && state.lastError) {
      state.updatedAt = Date.now()
      return
    }

    const evalRes = await this.sendCdpCommandOnState<{
      result?: { value?: string | { title?: string; href?: string; readyState?: string } }
    }>(
      state,
      'Runtime.evaluate',
      {
        expression:
          '({ title: document.title || "", href: location.href || "", readyState: document.readyState || "" })',
        returnByValue: true
      },
      3_000
    ).catch(() => null)

    if (this.sessions.get(sessionId) !== state) return

    const live = evalRes?.result?.value
    if (typeof live === 'string') {
      state.title = live
    } else if (live && typeof live === 'object') {
      if (isChromeErrorUrl(live.href)) {
        state.pageStatus = BrowserPageStatus.Error
        state.loading = false
        state.title = state.lastError || state.title || state.url
      } else {
        if (live.href && live.href !== 'about:blank') {
          state.url = live.href
        }
        // U08: always assign document.title including empty string "" so untitled pages
        // never inherit the previous site's title.
        if (typeof live.title === 'string') {
          state.title = live.title
        }
        // W04/W05/W09/W11: keep loading status truthful to document.readyState and in-flight
        // resource loading (interactive while subresources like <img> are still loading).
        if (
          live.readyState === 'loading' ||
          (live.readyState === 'interactive' && state.frameLoading)
        ) {
          state.loading = true
          state.pageStatus = BrowserPageStatus.Loading
        } else if (
          live.readyState === 'complete' &&
          !state.navWaiter &&
          !state.frameLoading &&
          state.pageStatus === BrowserPageStatus.Loading
        ) {
          state.loading = false
          state.pageStatus = BrowserPageStatus.Ready
        }
      }
    } else if (historyTitle !== null) {
      state.title = historyTitle
    }
    state.updatedAt = Date.now()
  }

  private toStatus(sessionId: string): YoBrowserStatus {
    const state = this.sessions.get(sessionId)
    const status = state
      ? state.pageStatus === BrowserPageStatus.Error
        ? BrowserPageStatus.Error
        : state.loading
          ? BrowserPageStatus.Loading
          : state.pageStatus === BrowserPageStatus.Idle
            ? BrowserPageStatus.Ready
            : state.pageStatus
      : BrowserPageStatus.Idle
    const page: BrowserPageInfo | null = state
      ? {
          id: state.targetId || sessionId,
          url: state.url,
          title: state.title,
          status,
          createdAt: state.createdAt,
          updatedAt: state.updatedAt
        }
      : null
    return {
      initialized: Boolean(state),
      page,
      canGoBack: state?.canGoBack ?? false,
      canGoForward: state?.canGoForward ?? false,
      visible: false,
      loading: state?.loading ?? false
    }
  }

  async getBrowserStatus(sessionId: string): Promise<YoBrowserStatus> {
    const state = this.sessions.get(sessionId)
    if (state?.switchingTargetPromise) {
      await state.switchingTargetPromise.catch(() => {})
    }
    const latest = this.sessions.get(sessionId)
    if (latest && latest.ws && latest.ws.readyState === WebSocket.OPEN) {
      await this.syncNavigationState(sessionId).catch(() => {})
    }
    return this.toStatus(sessionId)
  }

  async loadUrl(
    sessionId: string,
    url: string,
    timeoutMs?: number,
    _hostWindowId?: number,
    signal?: AbortSignal
  ): Promise<YoBrowserStatus> {
    if (signal?.aborted) {
      throw createAbortError(signal)
    }
    const state = await this.ensureSession(sessionId, signal)
    if (signal?.aborted) {
      throw createAbortError(signal)
    }
    if (this.sessions.get(sessionId) !== state) {
      throw new Error('Session browser destroyed')
    }

    const navSeq = ++state.navigationSeq
    const effectiveTimeout = Math.min(Math.max(1_000, timeoutMs ?? DEFAULT_NAV_TIMEOUT_MS), 30_000)
    state.loading = true
    state.pageStatus = BrowserPageStatus.Loading
    state.lastError = null
    state.url = url
    // U08: reset previous site's title immediately when starting navigation to a new URL.
    state.title = ''
    state.updatedAt = Date.now()
    this.emitStatusChanged(sessionId, 'updated', this.toStatus(sessionId))

    const navWait = this.beginNavWaiter(state, effectiveTimeout, {
      navSeq,
      targetUrl: url,
      signal
    })
    try {
      const navRes = await this.sendCdpCommandOnState<{
        frameId?: string
        loaderId?: string
        errorText?: string
      }>(state, 'Page.navigate', { url }, 20_000, signal)

      if (signal?.aborted) {
        throw createAbortError(signal)
      }
      if (this.sessions.get(sessionId) !== state) {
        throw new Error('Session browser destroyed')
      }
      if (state.navigationSeq !== navSeq) {
        throw new ExternalCdpToolError(
          'yobrowser_navigation_superseded',
          `Navigation to ${url} was superseded by a newer navigation`
        )
      }

      if (navRes?.frameId) {
        state.mainFrameId = navRes.frameId
      }

      if (navRes?.errorText) {
        this.settleNavWaiter(state, { errorText: navRes.errorText })
        state.frameLoading = false
        state.documentLoading = false
        state.loading = false
        state.pageStatus = BrowserPageStatus.Error
        state.lastError = navRes.errorText
        state.url = url
        state.title = navRes.errorText
        state.updatedAt = Date.now()
        await this.syncNavigationState(sessionId).catch(() => {})
        if (state.navigationSeq !== navSeq) {
          throw new ExternalCdpToolError(
            'yobrowser_navigation_superseded',
            `Navigation to ${url} was superseded by a newer navigation`
          )
        }
        this.emitStatusChanged(sessionId, 'updated', this.toStatus(sessionId))
        return this.toStatus(sessionId)
      }

      if (!navRes?.loaderId) {
        this.settleNavWaiter(state, {})
      }

      const outcome = await navWait

      if (outcome.aborted || signal?.aborted) {
        if (state.navigationSeq === navSeq) {
          state.navigationSeq += 1
          state.frameLoading = false
          state.documentLoading = false
          state.loading = false
          if (state.pageStatus === BrowserPageStatus.Loading) {
            state.pageStatus = BrowserPageStatus.Idle
          }
          state.updatedAt = Date.now()
          void this.sendCdpCommandOnState(state, 'Page.stopLoading', {}, 1_500).catch(() => {})
          this.emitStatusChanged(sessionId, 'updated', this.toStatus(sessionId))
        }
        throw createAbortError(signal)
      }

      if (outcome.superseded || state.navigationSeq !== navSeq) {
        throw new ExternalCdpToolError(
          'yobrowser_navigation_superseded',
          `Navigation to ${url} was superseded by a newer navigation`
        )
      }

      if (this.sessions.get(sessionId) !== state) {
        throw new Error('Session browser destroyed')
      }

      if (outcome.unreachableUrl || outcome.errorText || state.lastError) {
        state.frameLoading = false
        state.documentLoading = false
        state.loading = false
        state.pageStatus = BrowserPageStatus.Error
        state.lastError = state.lastError || outcome.errorText || `Failed to load ${url}`
        state.url = url
        state.title = state.lastError
        state.updatedAt = Date.now()
        await this.syncNavigationState(sessionId).catch(() => {})
        if (state.navigationSeq !== navSeq) {
          throw new ExternalCdpToolError(
            'yobrowser_navigation_superseded',
            `Navigation to ${url} was superseded by a newer navigation`
          )
        }
        this.emitStatusChanged(sessionId, 'updated', this.toStatus(sessionId))
        return this.toStatus(sessionId)
      }

      // U06: when the navigation wait expires, verify document.readyState instead of blindly
      // claiming ready / loading=false while the response body is still streaming.
      if (outcome.timedOut) {
        const readyStateRes = await this.sendCdpCommandOnState<CdpEvaluateResponse>(
          state,
          'Runtime.evaluate',
          { expression: 'document.readyState', returnByValue: true },
          1_500
        ).catch(() => null)
        if (state.navigationSeq !== navSeq) {
          throw new ExternalCdpToolError(
            'yobrowser_navigation_superseded',
            `Navigation to ${url} was superseded by a newer navigation`
          )
        }
        const readyState = readyStateRes?.result?.value
        if (readyState !== 'complete') {
          state.loading = true
          state.pageStatus = BrowserPageStatus.Loading
          await this.syncNavigationState(sessionId).catch(() => {})
          if (state.navigationSeq !== navSeq) {
            throw new ExternalCdpToolError(
              'yobrowser_navigation_superseded',
              `Navigation to ${url} was superseded by a newer navigation`
            )
          }
          state.loading = true
          if (!this.isSessionInErrorState(state)) {
            state.pageStatus = BrowserPageStatus.Loading
          }
          this.emitStatusChanged(sessionId, 'updated', this.toStatus(sessionId))
          return this.toStatus(sessionId)
        }
      }

      state.frameLoading = false
      state.documentLoading = false
      state.loading = false
      if (!this.isSessionInErrorState(state)) {
        state.pageStatus = BrowserPageStatus.Ready
      }
      await this.syncNavigationState(sessionId).catch(() => {})
      if (state.navigationSeq !== navSeq) {
        throw new ExternalCdpToolError(
          'yobrowser_navigation_superseded',
          `Navigation to ${url} was superseded by a newer navigation`
        )
      }
      this.emitStatusChanged(sessionId, 'updated', this.toStatus(sessionId))
      if (state.previewMode !== 'stopped') {
        void this.captureAndEmitPreviewFrame(state)
      }
      return this.toStatus(sessionId)
    } catch (error) {
      const isAbort =
        (error instanceof Error && error.name === 'AbortError') || Boolean(signal?.aborted)
      const isSuperseded =
        error instanceof ExternalCdpToolError && error.code === 'yobrowser_navigation_superseded'
      if (isAbort) {
        if (state.navWaiter?.navSeq === navSeq) {
          this.settleNavWaiter(state, { aborted: true })
        }
        if (state.navigationSeq === navSeq) {
          state.navigationSeq += 1
          state.frameLoading = false
          state.documentLoading = false
          state.loading = false
          if (state.pageStatus === BrowserPageStatus.Loading) {
            state.pageStatus = BrowserPageStatus.Idle
          }
          void this.sendCdpCommandOnState(state, 'Page.stopLoading', {}, 1_500).catch(() => {})
          this.emitStatusChanged(sessionId, 'updated', this.toStatus(sessionId))
        }
        throw error
      }
      if (isSuperseded) {
        throw error
      }
      if (state.navigationSeq === navSeq && this.sessions.get(sessionId) === state) {
        this.settleNavWaiter(state, {
          errorText: error instanceof Error ? error.message : String(error)
        })
        state.frameLoading = false
        state.documentLoading = false
        state.loading = false
        state.pageStatus = BrowserPageStatus.Error
        state.lastError = error instanceof Error ? error.message : String(error)
        state.title = state.lastError
        state.updatedAt = Date.now()
        this.emitStatusChanged(sessionId, 'updated', this.toStatus(sessionId))
      }
      throw error
    }
  }

  focusSessionBrowser(): boolean {
    return false
  }

  async attachSessionBrowser(): Promise<boolean> {
    return false
  }

  async updateSessionBrowserBounds(): Promise<void> {}

  async detachSessionBrowser(): Promise<void> {}

  private isSessionInErrorState(state: CdpSessionState): boolean {
    return state.pageStatus === BrowserPageStatus.Error || Boolean(state.lastError)
  }

  private isPreviewStopped(state: CdpSessionState): boolean {
    return state.previewMode === 'stopped'
  }

  private stopPreviewLoop(state: CdpSessionState): void {
    if (state.previewTimer) {
      clearInterval(state.previewTimer)
      state.previewTimer = null
    }
    state.previewMode = 'stopped'
  }

  private async captureAndEmitPreviewFrame(state: CdpSessionState): Promise<void> {
    if (
      !this.emitEvent ||
      state.previewMode === 'stopped' ||
      state.previewInFlight ||
      !state.ws ||
      state.ws.readyState !== WebSocket.OPEN
    ) {
      return
    }
    state.previewInFlight = true
    try {
      let shot = await this.sendCdpCommandOnState<{ data?: string }>(
        state,
        'Page.captureScreenshot',
        { format: 'jpeg', quality: 65 },
        5_000
      )
      let base64 = shot?.data ?? ''
      if (!base64) return

      if (Buffer.byteLength(base64, 'base64') > MAX_PREVIEW_FRAME_BYTES) {
        shot = await this.sendCdpCommandOnState<{ data?: string }>(
          state,
          'Page.captureScreenshot',
          { format: 'jpeg', quality: 35 },
          5_000
        )
        base64 = shot?.data ?? ''
        if (!base64 || Buffer.byteLength(base64, 'base64') > MAX_PREVIEW_FRAME_BYTES) {
          return
        }
      }

      // Guard against pause/stop or session teardown while screenshot was in flight (T04)
      if (this.isPreviewStopped(state) || this.sessions.get(state.sessionId) !== state) {
        return
      }

      let width = 1280
      let height = 720
      const metrics = await this.sendCdpCommandOnState<{
        layoutViewport?: { clientWidth?: number; clientHeight?: number }
      }>(state, 'Page.getLayoutMetrics', {}, 2_000).catch(() => null)
      if (metrics?.layoutViewport?.clientWidth && metrics?.layoutViewport?.clientHeight) {
        width = Math.max(1, Math.min(1920, Math.round(metrics.layoutViewport.clientWidth)))
        height = Math.max(1, Math.min(1200, Math.round(metrics.layoutViewport.clientHeight)))
      }

      state.previewSequence += 1
      this.emitEvent('browser.preview.frame', {
        sessionId: state.sessionId,
        runId: state.previewRunId,
        sequence: state.previewSequence,
        width,
        height,
        mimeType: 'image/jpeg',
        data: base64,
        timestamp: Date.now()
      })

      // Fallback live title check for minimal CDP endpoints that do not expose browser-level /json/version.
      if (!this.browserWs || this.browserWs.readyState !== WebSocket.OPEN) {
        void this.refreshLiveTitle(state)
      }
    } catch {
      // ignore transient screenshot capture errors during page transitions
    } finally {
      state.previewInFlight = false
    }
  }

  async setPreviewMode(
    sessionId: string,
    mode: BrowserPreviewMode,
    _hostWindowId?: number,
    runId?: string
  ): Promise<BrowserPreviewModeResult> {
    const state = this.sessions.get(sessionId)
    if (mode === 'stopped') {
      if (state) {
        this.stopPreviewLoop(state)
      }
      return {
        updated: true,
        surface: 'none'
      }
    }

    if (!state || !state.ws || state.ws.readyState !== WebSocket.OPEN) {
      return {
        updated: false,
        surface: 'none'
      }
    }

    if (runId && runId !== state.previewRunId) {
      state.previewRunId = runId
      state.previewSequence = 0
    } else if (!state.previewRunId) {
      state.previewRunId = `cdp-${sessionId}-${Date.now()}`
      state.previewSequence = 0
    }

    state.previewMode = mode
    if (!state.previewTimer) {
      state.previewTimer = setInterval(() => {
        void this.captureAndEmitPreviewFrame(state)
      }, this.previewCaptureIntervalMs)
    }
    void this.captureAndEmitPreviewFrame(state)

    return {
      updated: true,
      surface: 'renderer-canvas'
    }
  }

  async releaseInactivePreview(): Promise<void> {}

  dismissPreview(sessionId?: string): boolean {
    if (sessionId) {
      const state = this.sessions.get(sessionId)
      if (state) {
        this.stopPreviewLoop(state)
      }
    }
    return true
  }

  async destroySessionBrowser(sessionId: string): Promise<void> {
    // V02: invalidate any in-flight cold launch or tab creation for this sessionId immediately.
    this.bumpSessionGeneration(sessionId)

    const inflight = this.pendingSessionInits.get(sessionId)
    if (inflight) {
      inflight.abortController.abort(new Error('Session browser destroyed'))
      await inflight.promise.catch(() => {})
    }

    const state = this.sessions.get(sessionId)
    if (!state) return

    this.stopPreviewLoop(state)
    this.settleNavWaiter(state, { errorText: 'Session browser destroyed' })
    this.sessions.delete(sessionId)
    for (let i = this.recentWindowOpens.length - 1; i >= 0; i -= 1) {
      if (this.recentWindowOpens[i].sessionId === sessionId) {
        this.recentWindowOpens.splice(i, 1)
      }
    }

    const targetsToClose = new Set<string>(state.ownedTargetIds)
    if (state.targetId) targetsToClose.add(state.targetId)
    for (const id of state.targetStack) {
      if (id) targetsToClose.add(id)
    }

    const oldWs = state.ws
    state.ws = null
    try {
      oldWs?.close()
    } catch {
      // ignore
    }

    const origin = this.fixedEndpointUrl || this.debugHttpOrigin
    if (origin && targetsToClose.size > 0) {
      await Promise.allSettled(
        Array.from(targetsToClose).map((targetId) =>
          fetch(`${origin}/json/close/${encodeURIComponent(targetId)}`).catch(() => {})
        )
      )
    }
    this.emitStatusChanged(sessionId, 'closed', null)
  }

  private async finalizeHistoryOrReloadOutcome(
    state: CdpSessionState,
    navSeq: number,
    outcome: NavigationOutcome
  ): Promise<void> {
    if (
      outcome.superseded ||
      outcome.aborted ||
      state.navigationSeq !== navSeq ||
      this.sessions.get(state.sessionId) !== state
    ) {
      return
    }

    if (outcome.unreachableUrl || outcome.errorText || state.lastError) {
      state.frameLoading = false
      state.documentLoading = false
      state.loading = false
      state.pageStatus = BrowserPageStatus.Error
      state.lastError = state.lastError || outcome.errorText || `Failed to load ${state.url}`
      state.title = state.lastError
      state.updatedAt = Date.now()
      await this.syncNavigationState(state.sessionId).catch(() => {})
      if (state.navigationSeq !== navSeq || this.sessions.get(state.sessionId) !== state) return
      this.emitStatusChanged(state.sessionId, 'updated', this.toStatus(state.sessionId))
      return
    }

    // W04 / W05: verify document.readyState instead of marking slow reloads or slow
    // no-store history navigations as Ready while the body is still streaming.
    if (outcome.timedOut) {
      const readyStateRes = await this.sendCdpCommandOnState<CdpEvaluateResponse>(
        state,
        'Runtime.evaluate',
        { expression: 'document.readyState', returnByValue: true },
        1_500
      ).catch(() => null)
      if (state.navigationSeq !== navSeq || this.sessions.get(state.sessionId) !== state) return
      const readyState = readyStateRes?.result?.value
      if (readyState !== 'complete') {
        state.loading = true
        state.pageStatus = BrowserPageStatus.Loading
        await this.syncNavigationState(state.sessionId).catch(() => {})
        if (state.navigationSeq !== navSeq || this.sessions.get(state.sessionId) !== state) return
        if (!this.isSessionInErrorState(state)) {
          state.loading = true
          state.pageStatus = BrowserPageStatus.Loading
        }
        this.emitStatusChanged(state.sessionId, 'updated', this.toStatus(state.sessionId))
        return
      }
    }

    state.frameLoading = false
    state.documentLoading = false
    state.loading = false
    if (!this.isSessionInErrorState(state)) {
      state.pageStatus = BrowserPageStatus.Ready
    }
    await this.syncNavigationState(state.sessionId).catch(() => {})
    if (state.navigationSeq !== navSeq || this.sessions.get(state.sessionId) !== state) return
    this.emitStatusChanged(state.sessionId, 'updated', this.toStatus(state.sessionId))
    if (state.previewMode !== 'stopped') {
      void this.captureAndEmitPreviewFrame(state)
    }
  }

  private async navigateHistoryByOffset(
    sessionId: string,
    delta: -1 | 1,
    timeoutMs?: number
  ): Promise<void> {
    const state = await this.ensureSession(sessionId)
    const history = await this.sendCdpCommandOnState<CdpNavigationHistoryResult>(
      state,
      'Page.getNavigationHistory',
      {}
    )
    const entries = history.entries ?? []
    const currentIndex = history.currentIndex ?? -1
    const firstRealIdx = entries.findIndex((e) => e.url && e.url !== 'about:blank')
    const minBackIdx = firstRealIdx >= 0 ? firstRealIdx : 0
    const targetIndex = currentIndex + delta

    if (targetIndex < minBackIdx || targetIndex >= entries.length) {
      await this.syncNavigationState(sessionId).catch(() => {})
      this.emitStatusChanged(sessionId, 'updated', this.toStatus(sessionId))
      return
    }

    const targetEntry = entries[targetIndex]
    const effectiveTimeout = Math.min(Math.max(1_000, timeoutMs ?? DEFAULT_NAV_TIMEOUT_MS), 30_000)
    const navSeq = ++state.navigationSeq
    state.loading = true
    state.lastError = null
    state.title = ''
    state.pageStatus = BrowserPageStatus.Loading
    state.updatedAt = Date.now()
    this.emitStatusChanged(sessionId, 'updated', this.toStatus(sessionId))

    const navWait = this.beginNavWaiter(state, effectiveTimeout, {
      navSeq,
      requireCommit: true,
      checkReadyOnFrameNavigated: true,
      resolveOnSameDocument: true
    })
    await this.sendCdpCommandOnState(state, 'Page.navigateToHistoryEntry', {
      entryId: targetEntry.id
    })
    const outcome = await navWait
    await this.finalizeHistoryOrReloadOutcome(state, navSeq, outcome)
  }

  async goBack(sessionId: string, timeoutMs?: number): Promise<void> {
    await this.navigateHistoryByOffset(sessionId, -1, timeoutMs)
  }

  async goForward(sessionId: string, timeoutMs?: number): Promise<void> {
    await this.navigateHistoryByOffset(sessionId, 1, timeoutMs)
  }

  async reload(sessionId: string, timeoutMs?: number): Promise<void> {
    const state = await this.ensureSession(sessionId)
    const effectiveTimeout = Math.min(Math.max(1_000, timeoutMs ?? DEFAULT_NAV_TIMEOUT_MS), 30_000)
    const navSeq = ++state.navigationSeq
    state.loading = true
    state.lastError = null
    state.title = ''
    state.pageStatus = BrowserPageStatus.Loading
    state.updatedAt = Date.now()
    this.emitStatusChanged(sessionId, 'updated', this.toStatus(sessionId))

    const navWait = this.beginNavWaiter(state, effectiveTimeout, {
      navSeq,
      requireCommit: true
    })
    await this.sendCdpCommandOnState(state, 'Page.reload', {})
    const outcome = await navWait
    await this.finalizeHistoryOrReloadOutcome(state, navSeq, outcome)
  }

  async getNavigationState(
    sessionId: string
  ): Promise<{ canGoBack: boolean; canGoForward: boolean }> {
    const state = this.sessions.get(sessionId)
    if (state && state.ws && state.ws.readyState === WebSocket.OPEN) {
      await this.syncNavigationState(sessionId).catch(() => {})
    }
    return {
      canGoBack: state?.canGoBack ?? false,
      canGoForward: state?.canGoForward ?? false
    }
  }

  async captureScreenshot(sessionId: string, options?: ScreenshotOptions): Promise<string> {
    const state = this.requireActivePageSession(sessionId, 'captureScreenshot')
    const res = await this.sendCdpCommandOnState<{ data?: string }>(
      state,
      'Page.captureScreenshot',
      {
        format: 'png',
        captureBeyondViewport: Boolean(options?.fullPage)
      }
    )
    return res.data ?? ''
  }

  async getBrowserPage(sessionId: string): Promise<BrowserPageInfo | null> {
    return (await this.getBrowserStatus(sessionId)).page
  }

  async startDownload(url: string, savePath?: string): Promise<DownloadInfo> {
    return {
      id: `dl-${Date.now()}`,
      url,
      filePath: savePath ?? '',
      mimeType: 'application/octet-stream',
      receivedBytes: 0,
      totalBytes: 0,
      status: 'failed',
      error: 'Direct downloads are handled by the external browser instance.'
    }
  }

  async clearSandboxData(): Promise<void> {
    const profileDir = this.getProfileDir()
    await this.shutdown()
    fs.rmSync(profileDir, { recursive: true, force: true })
  }

  async scanImportSources(): Promise<BrowserImportScanResult> {
    return {
      sources: [],
      scannedAt: Date.now()
    } as unknown as BrowserImportScanResult
  }

  async previewImport(): Promise<BrowserImportPreview> {
    throw new Error('Browser profile import is managed externally in NSH Headless Core mode')
  }

  async applyImport(): Promise<BrowserImportApplyResult> {
    throw new Error('Browser profile import is managed externally in NSH Headless Core mode')
  }

  async shutdown(): Promise<void> {
    this.unregisterProcessExitCleanup()

    for (const sid of Array.from(this.pendingSessionInits.keys())) {
      await this.destroySessionBrowser(sid)
    }
    for (const sid of Array.from(this.sessions.keys())) {
      await this.destroySessionBrowser(sid)
    }

    if (this.browserWs) {
      try {
        this.browserWs.close()
      } catch {
        // ignore
      }
      this.browserWs = null
    }
    this.browserWsPromise = null

    const child = this.browserChild
    this.browserChild = null
    this.debugHttpOrigin = null
    this.launchingOriginPromise = null

    if (child && child.exitCode === null) {
      const exitWait = new Promise<void>((resolve) => {
        const timer = setTimeout(resolve, 2_000)
        child.once('exit', () => {
          clearTimeout(timer)
          resolve()
        })
      })
      try {
        child.kill('SIGTERM')
      } catch {
        // ignore
      }
      await exitWait
      if (child.exitCode === null) {
        try {
          child.kill('SIGKILL')
        } catch {
          // ignore
        }
      }
    }
    this.clearProfileOwner(this.getProfileDir(), child?.pid)
  }
}

export function createExternalCdpBrowserAdapter(
  options: ExternalCdpBrowserAdapterOptions
): ExternalCdpBrowserAdapter {
  return new ExternalCdpBrowserAdapter(options)
}
