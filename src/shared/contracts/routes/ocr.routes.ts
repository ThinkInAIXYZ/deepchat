import { defineRouteContract, type } from '../common'
import { LOCAL_CONTROL_PROTOCOL_VERSION, LOCAL_CONTROL_SURFACE_VERSION } from '../localControl'
import {
  ATTACHMENT_OCR_MAX_TEXT_CHARACTERS,
  ATTACHMENT_PDF_OCR_MAX_PAGE_SPANS,
  ATTACHMENT_PDF_OCR_MAX_TOKENS,
  PDF_PAGE_COUNT_SANITY_LIMIT
} from '../../types/attachment'
import type { ArtifactId } from './artifacts.routes'

export const OCR_EXTRACTION_MAX_INPUT_BYTES = 50 * 1024 * 1024

export type OcrBackend = 'auto' | 'cpu'

export type OcrRecognitionStrategy = 'bounded-960' | 'tiled-v1'

export type OcrRuntimeUnavailableReason =
  | 'asset_identity_mismatch'
  | 'assets_missing'
  | 'runtime_manifest_invalid'
  | 'service_closed'
  | 'unsupported_platform'
  | 'toolchain_unavailable'
  | 'version_mismatch'
  | 'abi_mismatch'

type OcrAvailability =
  | {
      status: 'available'
      lightOcrVersion: string
      bundleId: string
    }
  | {
      status: 'unavailable'
      reason: OcrRuntimeUnavailableReason
      lightOcrVersion: string
      bundleId: string
    }

type OcrEngineStage = { providerChain: string[]; precision: string }

export type OcrEngine = {
  coreVersion: string
  modelBundleId: string
  requestedBackend: OcrBackend
  strategy: OcrRecognitionStrategy
  detection: OcrEngineStage
  recognition: OcrEngineStage
}

type OcrProcess = {
  state: 'idle' | 'starting' | 'ready' | 'busy' | 'stopping' | 'closed'
  nodeVersion: string | null
  queuedRequests: number
  pendingInputBytes: number
  engine: OcrEngine | null
}

type OcrCache = {
  mode: 'memory' | 'persistent'
  persistenceUnavailableReason?: 'database_error' | 'safe_storage_unavailable'
  entryCount: number
  logicalBytes: number
  maxBytes: number
}

export type OcrRuntimeStatus = {
  platform: string
  arch: string
  availability: OcrAvailability
  process: OcrProcess | null
  cache: OcrCache | null
}

export const ocrGetRuntimeStatusRoute = defineRouteContract({
  name: 'ocr.getRuntimeStatus',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<OcrRuntimeStatus>()
})

export const ocrClearCacheRoute = defineRouteContract({
  name: 'ocr.clearCache',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ cache: OcrCache }>()
})

export type OcrInputMimeType =
  | 'application/pdf'
  | 'image/bmp'
  | 'image/gif'
  | 'image/jpeg'
  | 'image/png'
  | 'image/tiff'
  | 'image/webp'

type OcrExtractionOptions = {
  backend: OcrBackend
  sourcePageCountHint?: number
  generationTokenLimit?: number
}

type OcrExtractionOptionsInput = {
  backend?: OcrBackend
  sourcePageCountHint?: number
  generationTokenLimit?: number
}

export type OcrExtractUploadInput = OcrExtractionOptions & { mimeType: OcrInputMimeType }

export type OcrExtractUploadInputInput = OcrExtractionOptionsInput & { mimeType: OcrInputMimeType }

export type OcrExtractArtifactInput = OcrExtractionOptions & { artifactId: ArtifactId }

export type OcrExtractArtifactInputInput = OcrExtractionOptionsInput & { artifactId: ArtifactId }

export type OcrBenchmark = {
  state: 'hit' | 'miss-warm' | 'cold-runtime'
  runtimeStateBefore: 'not-started' | 'idle' | 'starting' | 'ready' | 'busy' | 'stopping' | 'closed'
  runtimeWasReady: boolean
  inputBytes: number
  durationMs: number
  appVersion: string
  protocolVersion: typeof LOCAL_CONTROL_PROTOCOL_VERSION
  surfaceVersion: typeof LOCAL_CONTROL_SURFACE_VERSION
}

type OcrExtractionCommon = {
  text: string
  tokenCount: number
  truncated: boolean
  engine: OcrEngine
  cacheHit: boolean
  benchmark: OcrBenchmark
}

type OcrImageExtractionOutput = OcrExtractionCommon & {
  kind: 'image'
  mimeType: Exclude<OcrInputMimeType, 'application/pdf'>
  imageWidth: number
  imageHeight: number
  strategy: OcrRecognitionStrategy
  timingMs: {
    snapshot: number
    preprocessing: number
    recognition: number
    total: number
  }
}

type OcrDocumentPageSpan = {
  pageNumber: number
  start: number
  end: number
  complete: boolean
}

type OcrDocumentExtractionOutput = OcrExtractionCommon & {
  kind: 'document'
  mimeType: 'application/pdf'
  pageSpans: OcrDocumentPageSpan[]
  artifactTermination: 'request_complete' | 'stopped_by_output_limit' | 'resource_limited'
  generationOutputLimitReached: boolean
  generationTokenLimit: number
  emittedPages: number
  sourcePageCountHint?: number
  resourceLimit?: { code: 'resource_limit_exceeded'; message: string }
  timingMs: {
    snapshot: number
    recognition: number
    total: number
  }
}

export type OcrExtractionOutput = OcrImageExtractionOutput | OcrDocumentExtractionOutput

export const ocrExtractUploadRoute = defineRouteContract({
  name: 'ocr.extractUpload',
  input: type<OcrExtractUploadInputInput>(),
  output: type<OcrExtractionOutput>()
})

export const ocrExtractArtifactRoute = defineRouteContract({
  name: 'ocr.extractArtifact',
  input: type<OcrExtractArtifactInputInput>(),
  output: type<OcrExtractionOutput>()
})
