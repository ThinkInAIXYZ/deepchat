import { expect, test } from 'nsh/test'
import { DEEPCHAT_EVENT_CATALOG, browserPreviewFrameEvent } from '@shared/contracts/events'
import { isJsonValue } from '@shared/contracts/json'
import { DEEPCHAT_ROUTE_CATALOG } from '@shared/contracts/routes'
import {
  decodeMemoryPageCursor,
  encodeMemoryPageCursor
} from '@shared/contracts/routes/memory.routes'
import {
  decodeProgrammaticToolJsonPointer,
  parseProgrammaticToolBindingSource
} from '@shared/contracts/routes/tools.routes'
import {
  createChildAgentResultEnvelope,
  parseChildAgentResultEnvelope,
  parseChildAgentResultEnvelopeText
} from '@shared/orchestration/resultSafety'
import {
  canonicalizeProviderCustomHeaders,
  supportsProviderCustomHeaders,
  validateProviderCustomHeaders
} from '@shared/providerCustomHeaders'
import { getSessionReferenceText } from '@shared/sessionReferences'
import { normalizeToolModeOverride, resolveToolMode } from '@shared/toolMode'
import { validateSampleSharedContract } from './sharedContracts'

test('route and event catalogs keep names aligned and expose empty-input metadata', () => {
  const routeEntries = Object.entries(DEEPCHAT_ROUTE_CATALOG)
  expect(routeEntries.length).toBeGreaterThan(500)
  for (const [name, contract] of routeEntries) {
    expect(contract.name).toBe(name)
  }

  expect(DEEPCHAT_ROUTE_CATALOG['browser.clearSandboxData'].acceptsEmptyInput).toBe(true)
  expect(DEEPCHAT_ROUTE_CATALOG['providers.listSummaries'].acceptsEmptyInput).toBe(true)
  expect(DEEPCHAT_ROUTE_CATALOG['sessions.getActive'].acceptsEmptyInput).toBe(true)
  expect(DEEPCHAT_ROUTE_CATALOG['sessions.restore'].acceptsEmptyInput).toBeUndefined()

  const eventEntries = Object.entries(DEEPCHAT_EVENT_CATALOG)
  expect(eventEntries.length).toBeGreaterThan(50)
  for (const [name, contract] of eventEntries) {
    expect(contract.name).toBe(name)
  }

  expect(validateSampleSharedContract()).toEqual({
    routeName: 'config.getLanguage',
    registered: true
  })
})

test('isJsonValue accepts plain JSON trees and rejects non-JSON values', () => {
  expect(isJsonValue(null)).toBe(true)
  expect(isJsonValue(true)).toBe(true)
  expect(isJsonValue(42)).toBe(true)
  expect(isJsonValue('ok')).toBe(true)
  expect(isJsonValue([1, 'two', { nested: null }])).toBe(true)

  expect(isJsonValue(undefined)).toBe(false)
  expect(isJsonValue(Number.NaN)).toBe(false)
  expect(isJsonValue(Number.POSITIVE_INFINITY)).toBe(false)
  expect(isJsonValue(() => 'nope')).toBe(false)
  expect(isJsonValue({ invalid: () => 'nope' })).toBe(false)
})

test('browserPreviewFrameEvent transforms base64, number arrays, and Uint8Array frames', () => {
  const transform = browserPreviewFrameEvent.transform
  expect(transform).toBeDefined()

  const fromBase64 = transform!({
    sessionId: 's-1',
    data: 'AQID',
    mimeType: 'image/png',
    width: 10,
    height: 10
  })
  expect(Array.from(fromBase64.data)).toEqual([1, 2, 3])

  const fromArray = transform!({
    sessionId: 's-2',
    data: [4, 5, 6],
    mimeType: 'image/jpeg',
    width: 20,
    height: 20
  })
  expect(Array.from(fromArray.data)).toEqual([4, 5, 6])

  const rawBytes = new Uint8Array([7, 8])
  const fromUint8 = transform!({
    sessionId: 's-3',
    data: rawBytes,
    mimeType: 'image/webp',
    width: 30,
    height: 30
  })
  expect(fromUint8.data).toBe(rawBytes)
})

test('memory cursor codec and programmatic tool pointer helpers stay exact', () => {
  const cursor = { v: 1 as const, createdAt: 1_700_000_000, id: 'mem-1' }
  const encoded = encodeMemoryPageCursor(cursor)
  expect(decodeMemoryPageCursor(encoded)).toEqual(cursor)
  expect(() => decodeMemoryPageCursor('not-valid-base64!!!')).toThrow()
  expect(() =>
    decodeMemoryPageCursor(btoa(JSON.stringify({ v: 2, createdAt: 1, id: 'a' })))
  ).toThrow()

  expect(decodeProgrammaticToolJsonPointer('/a~1b/c~0d/0')).toEqual(['a/b', 'c~d', '0'])
  expect(parseProgrammaticToolBindingSource('$steps/0/result/items/0/id')).toEqual({
    stepIndex: 0,
    resultPointer: '/items/0/id'
  })
  expect(parseProgrammaticToolBindingSource('$steps[current]/result/id')).toBeNull()
})

test('child agent result envelopes, custom headers, session references, and tool modes', () => {
  const envelope = createChildAgentResultEnvelope('spawn', { status: 'ok', count: 2 })
  expect(parseChildAgentResultEnvelope(envelope)).toEqual(envelope)
  expect(parseChildAgentResultEnvelopeText(JSON.stringify(envelope))).toEqual(envelope)
  expect(parseChildAgentResultEnvelope({ ...envelope, trust: 'trusted' })).toBeNull()
  expect(
    parseChildAgentResultEnvelope({
      ...envelope,
      payload: { ...envelope.payload, utf8Bytes: 999 }
    })
  ).toBeNull()

  expect(validateProviderCustomHeaders({ 'X-Trace-Id': 'abc' })).toEqual({
    ok: true,
    value: { 'X-Trace-Id': 'abc' }
  })
  expect(validateProviderCustomHeaders({ Authorization: 'Bearer x' })).toEqual({
    ok: false,
    code: 'reserved_name',
    headerName: 'Authorization'
  })
  expect(validateProviderCustomHeaders({ 'X-Test': '1', 'x-test': '2' })).toEqual({
    ok: false,
    code: 'duplicate_name',
    headerName: 'x-test'
  })
  expect(canonicalizeProviderCustomHeaders({ 'X-B': '2', 'x-a': '1' })).toBe(
    '[["x-a","1"],["x-b","2"]]'
  )
  expect(
    supportsProviderCustomHeaders({
      id: 'openai',
      apiType: 'openai',
      baseUrl: 'https://api.openai.com/v1'
    })
  ).toBe(true)
  expect(
    supportsProviderCustomHeaders({
      id: 'acp',
      apiType: 'acp',
      baseUrl: 'https://example.com'
    })
  ).toBe(false)

  expect(
    getSessionReferenceText([
      {
        type: 'session',
        sessionId: 'sess-1',
        title: 'Design Doc',
        projectDir: '/repo',
        tapeIncarnationId: 'inc-1'
      },
      { type: 'skill', skillName: 'notes', offset: 0 }
    ])
  ).toBe('[Session: Design Doc (sess-1)]')

  expect(normalizeToolModeOverride('code')).toBe('code')
  expect(normalizeToolModeOverride('invalid')).toBeNull()
  expect(resolveToolMode('code', 'minimal')).toEqual({ mode: 'code', source: 'session' })
  expect(resolveToolMode(null, 'minimal')).toEqual({ mode: 'minimal', source: 'model-catalog' })
  expect(resolveToolMode(null, undefined)).toEqual({ mode: 'agent', source: 'fallback' })
})
