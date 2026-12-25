import { mkdir } from 'node:fs/promises'
import path from 'node:path'

import type { ToolchainKind } from '@shared/types/toolchains'
import { getHostPorts } from '@/host/runtime'
import runtimeVersions from '../../../resources/runtime-versions.json'
import {
  DocumentTextExtractionService,
  type DocumentTextExtractionInput,
  type DocumentTextExtractionResult
} from './documentTextExtractionService'
import {
  ImageTextExtractionService,
  type ImageTextExtractionBatchItem,
  type ImageTextExtractionInput,
  type ImageTextExtractionResult
} from './imageTextExtractionService'
import { LightOcrProcessHost, type LightOcrProcessHostStatus } from './lightOcrProcessHost'
import { OcrArtifactStore, type OcrArtifactStoreStats } from './ocrArtifactStore'
import { SafeStorageOcrCacheKeyProvider } from './ocrCacheKeyProvider'
import { OcrExtractionScheduler } from './ocrExtractionScheduler'
import { OcrRuntimeAssetResolver, type OcrRuntimeAvailability } from './ocrRuntimeAssetResolver'
import { OcrSourceSnapshotBudget } from './ocrSourceSnapshotBudget'

export interface OcrRuntimeServiceOptions {
  appPath: string
  isPackaged: boolean
  nodeRuntimePath: string | null
  resolveNode?: () => { executable: string; version: string }
  tempBaseDir: string
  userDataDir: string
  platform?: NodeJS.Platform
  arch?: string
  onDiagnostic?: (event: { code: 'cache_read_failed' | 'cache_write_failed' }) => void
}

export interface OcrRuntimeServiceStatus {
  availability: OcrRuntimeAvailability
  process: LightOcrProcessHostStatus | null
  cache: OcrArtifactStoreStats | null
}

interface RuntimeResources {
  host: LightOcrProcessHost
  store: OcrArtifactStore
  scheduler: OcrExtractionScheduler
  extraction: ImageTextExtractionService
  documentExtraction: DocumentTextExtractionService
}

export class OcrRuntimeBusyError extends Error {
  constructor() {
    super('OCR cache cannot be cleared while extraction is active')
    this.name = 'OcrRuntimeBusyError'
  }
}

export class OcrRuntimeService {
  private readonly resolver: OcrRuntimeAssetResolver
  private availabilityPromise: Promise<OcrRuntimeAvailability> | null = null
  private resourcesPromise: Promise<RuntimeResources> | null = null
  private closingResources: Promise<void> = Promise.resolve()
  private closed = false
  private resourcesStale = false

  constructor(private readonly options: OcrRuntimeServiceOptions) {
    this.resolver = new OcrRuntimeAssetResolver({
      appPath: options.appPath,
      isPackaged: options.isPackaged,
      nodeRuntimePath: options.nodeRuntimePath,
      resolveNode: options.resolveNode,
      platform: options.platform,
      arch: options.arch
    })
  }

  refreshAvailability(kind?: ToolchainKind): void {
    this.availabilityPromise = null
    if (kind === 'uv') return
    const existing = this.resourcesPromise
    if (!existing) return
    this.closingResources = this.closingResources
      .then(async () => {
        const resources = await existing.catch(() => null)
        if (!resources) {
          if (this.resourcesPromise === existing) this.resourcesPromise = null
          return
        }
        if (this.isResourcesBusy(resources)) {
          this.resourcesStale = true
          return
        }
        if (this.resourcesPromise === existing) this.resourcesPromise = null
        this.resourcesStale = false
        await this.disposeResources(resources)
      })
      .catch(() => {})
  }

  async getAvailability(): Promise<OcrRuntimeAvailability> {
    if (this.closed) {
      return {
        status: 'unavailable',
        reason: 'service_closed',
        lightOcrVersion: runtimeVersions.lightOcr.facadeVersion,
        bundleId: runtimeVersions.lightOcr.bundleId
      }
    }
    if (this.availabilityPromise) {
      const current = await this.availabilityPromise
      if (current.status === 'available') return current
      this.availabilityPromise = null
    }
    this.availabilityPromise = this.resolver.resolve()
    return await this.availabilityPromise
  }

  async extract(input: ImageTextExtractionInput): Promise<ImageTextExtractionResult> {
    const bridge = getHostPorts().nativeBridge
    if (bridge?.isAvailable('infra_ocr')) {
      const raw = await bridge.request<Record<string, unknown>>(
        'ocr.extractImage',
        {
          filePath: input.filePath,
          backend: input.backend,
          priority: input.priority ?? 'interactive'
        },
        { timeoutMs: 120_000, capability: 'infra_ocr' }
      )
      return normalizeNativeImageResult(raw)
    }
    return await (await this.getResources()).extraction.extract(input)
  }

  async extractBatch(inputs: ImageTextExtractionInput[]): Promise<ImageTextExtractionBatchItem[]> {
    const bridge = getHostPorts().nativeBridge
    if (bridge?.isAvailable('infra_ocr')) {
      const results: ImageTextExtractionBatchItem[] = []
      for (const item of inputs) {
        try {
          const value = await this.extract(item)
          results.push({ status: 'fulfilled', value })
        } catch (reason) {
          results.push({ status: 'rejected', reason })
        }
      }
      return results
    }
    return await (await this.getResources()).extraction.extractBatch(inputs)
  }

  async extractDocument(input: DocumentTextExtractionInput): Promise<DocumentTextExtractionResult> {
    const bridge = getHostPorts().nativeBridge
    if (bridge?.isAvailable('infra_ocr')) {
      const raw = await bridge.request<Record<string, unknown>>(
        'ocr.extractDocument',
        {
          filePath: input.filePath,
          backend: input.backend,
          generationTokenLimit: input.generationTokenLimit,
          priority: input.priority ?? 'interactive'
        },
        { timeoutMs: 180_000, capability: 'infra_ocr' }
      )
      return normalizeNativeDocumentResult(raw, input.generationTokenLimit ?? 32_000)
    }
    return await (await this.getResources()).documentExtraction.extractDocument(input)
  }

  async getStatus(): Promise<OcrRuntimeServiceStatus> {
    const bridge = getHostPorts().nativeBridge
    if (bridge?.isAvailable('infra_ocr')) {
      const raw = await bridge.request<Record<string, unknown>>(
        'ocr.getRuntimeStatus',
        {},
        { capability: 'infra_ocr' }
      )
      return normalizeNativeStatus(raw)
    }
    const availability = await this.getAvailability()
    const resources = await this.resourcesPromise?.catch(() => null)
    return {
      availability,
      process: resources?.host.getStatus() ?? null,
      cache: resources ? await resources.store.getStats().catch(() => null) : null
    }
  }

  async clearCache(): Promise<void> {
    const bridge = getHostPorts().nativeBridge
    if (bridge?.isAvailable('infra_ocr')) {
      await bridge.request('ocr.clearCache', {}, { capability: 'infra_ocr' })
      return
    }
    const resources = await this.getResources()
    if (this.isResourcesBusy(resources)) {
      throw new OcrRuntimeBusyError()
    }
    await resources.store.clear()
  }

  async close(): Promise<void> {
    if (this.closed) return
    this.closed = true
    this.availabilityPromise = null
    const existing = this.resourcesPromise
    this.resourcesPromise = null
    await this.closingResources
    const resources = existing ? await existing.catch(() => null) : null
    if (!resources) return
    await this.disposeResources(resources)
  }

  private async getResources(): Promise<RuntimeResources> {
    if (this.closed) throw new Error('OCR runtime service is closed')
    await this.closingResources
    if (this.closed) throw new Error('OCR runtime service is closed')
    if (this.resourcesStale && this.resourcesPromise) {
      const resources = await this.resourcesPromise.catch(() => null)
      if (resources && !this.isResourcesBusy(resources)) {
        this.resourcesPromise = null
        this.resourcesStale = false
        this.closingResources = this.closingResources
          .then(() => this.disposeResources(resources))
          .catch(() => {})
        await this.closingResources
      }
    }
    this.resourcesPromise ??= this.createResources()
    try {
      return await this.resourcesPromise
    } catch (error) {
      this.resourcesPromise = null
      throw error
    }
  }

  private async createResources(): Promise<RuntimeResources> {
    const availability = await this.getAvailability()
    if (availability.status === 'unavailable') {
      throw new Error(`OCR runtime unavailable: ${availability.reason}`)
    }
    if (this.closed) throw new Error('OCR runtime service is closed')

    const cacheDir = path.join(this.options.userDataDir, 'ocr')
    await mkdir(cacheDir, { recursive: true, mode: 0o700 })
    let host: LightOcrProcessHost | null = null
    let store: OcrArtifactStore | null = null
    let extraction: ImageTextExtractionService | null = null
    let documentExtraction: DocumentTextExtractionService | null = null
    let scheduler: OcrExtractionScheduler | null = null
    try {
      host = new LightOcrProcessHost({
        nodeExecutable: availability.assets.nodeExecutable,
        helperEntryPath: availability.assets.helperEntryPath,
        bundlePath: availability.assets.bundlePath,
        expectedBundleId: availability.assets.bundleId,
        expectedNodeVersion: availability.assets.nodeVersion,
        nativePackageDir: availability.assets.nativePackageDir,
        nativePayloadEncoding: availability.assets.nativePayloadEncoding,
        tempBaseDir: this.options.tempBaseDir
      })
      store = new OcrArtifactStore({
        dbPath: path.join(cacheDir, 'ocr-cache.db'),
        keyProvider: new SafeStorageOcrCacheKeyProvider(path.join(cacheDir, 'cache-key.json'))
      })
      scheduler = new OcrExtractionScheduler()
      const snapshotBudget = new OcrSourceSnapshotBudget()
      extraction = new ImageTextExtractionService({
        processHost: host,
        artifactStore: store,
        scheduler,
        closeSchedulerOnClose: false,
        snapshotBudget,
        lightOcrVersion: availability.assets.lightOcrVersion,
        bundleId: availability.assets.bundleId,
        onDiagnostic: this.options.onDiagnostic
      })
      documentExtraction = new DocumentTextExtractionService({
        processHost: host,
        artifactStore: store,
        scheduler,
        closeSchedulerOnClose: false,
        snapshotBudget,
        facadeVersion: availability.assets.lightOcrVersion,
        bundleId: availability.assets.bundleId,
        onDiagnostic: this.options.onDiagnostic
      })
      if (this.closed) throw new Error('OCR runtime service is closed')
      return { host, store, scheduler, extraction, documentExtraction }
    } catch (error) {
      extraction?.close()
      documentExtraction?.close()
      scheduler?.close()
      await Promise.allSettled([host?.close(), store?.close()])
      throw error
    }
  }

  private isResourcesBusy(resources: RuntimeResources): boolean {
    const processStatus = resources.host.getStatus()
    return (
      resources.extraction.hasActiveExtractions() ||
      resources.documentExtraction.hasActiveExtractions() ||
      processStatus.queuedRequests > 0 ||
      processStatus.state === 'starting' ||
      processStatus.state === 'busy' ||
      processStatus.state === 'stopping'
    )
  }

  private async disposeResources(resources: RuntimeResources): Promise<void> {
    resources.extraction.close()
    resources.documentExtraction.close()
    resources.scheduler.close()
    await Promise.allSettled([resources.host.close(), resources.store.close()])
  }
}

function toLightOcrEngineFromNative(raw: Record<string, unknown> | undefined) {
  const det = (raw?.detection as Record<string, unknown> | undefined) ?? {}
  const rec = (raw?.recognition as Record<string, unknown> | undefined) ?? {}
  return {
    coreVersion: String(raw?.coreVersion ?? 'dim-ocr-native-1.0.0'),
    modelBundleId: String(raw?.modelBundleId ?? 'deepchat-native-ocr-v1'),
    requestedProvider: (raw?.requestedBackend === 'cpu' ? 'cpu' : 'auto') as 'auto' | 'cpu',
    strategy: (raw?.strategy === 'tiled-v1' ? 'tiled-v1' : 'bounded-960') as
      | 'bounded-960'
      | 'tiled-v1',
    detection: {
      actualProviderChain: Array.isArray(det.providerChain)
        ? det.providerChain.map(String)
        : ['apple-vision'],
      precision: String(det.precision ?? 'auto'),
      qualificationId: 'native'
    },
    recognition: {
      actualProviderChain: Array.isArray(rec.providerChain)
        ? rec.providerChain.map(String)
        : ['apple-vision'],
      precision: String(rec.precision ?? 'auto'),
      qualificationId: 'native'
    }
  }
}

function normalizeNativeImageResult(raw: Record<string, unknown>): ImageTextExtractionResult {
  const timing = (raw.timingMs as Record<string, unknown> | undefined) ?? {}
  return {
    text: String(raw.text ?? ''),
    tokenCount: Number(raw.tokenCount ?? 0),
    truncated: Boolean(raw.truncated),
    mimeType: String(raw.mimeType ?? 'image/png'),
    imageWidth: Number(raw.imageWidth ?? 1),
    imageHeight: Number(raw.imageHeight ?? 1),
    strategy: raw.strategy === 'tiled-v1' ? 'tiled-v1' : 'bounded-960',
    engine: toLightOcrEngineFromNative(raw.engine as Record<string, unknown> | undefined),
    cacheHit: Boolean(raw.cacheHit),
    timingMs: {
      snapshot: Number(timing.snapshot ?? 0),
      preprocessing: Number(timing.preprocessing ?? 0),
      recognition: Number(timing.recognition ?? 0),
      total: Number(timing.total ?? 0)
    }
  }
}

function normalizeNativeDocumentResult(
  raw: Record<string, unknown>,
  fallbackLimit: number
): DocumentTextExtractionResult {
  const timing = (raw.timingMs as Record<string, unknown> | undefined) ?? {}
  const spans = Array.isArray(raw.pageSpans)
    ? (raw.pageSpans as DocumentTextExtractionResult['pageSpans'])
    : []
  return {
    text: String(raw.text ?? ''),
    tokenCount: Number(raw.tokenCount ?? 0),
    pageSpans: spans,
    artifactTermination:
      raw.artifactTermination === 'stopped_by_output_limit' ||
      raw.artifactTermination === 'resource_limited'
        ? raw.artifactTermination
        : 'request_complete',
    generationOutputLimitReached: Boolean(raw.generationOutputLimitReached),
    generationTokenLimit: Number(raw.generationTokenLimit ?? fallbackLimit),
    emittedPages: Number(raw.emittedPages ?? spans.length),
    engine: toLightOcrEngineFromNative(raw.engine as Record<string, unknown> | undefined),
    cacheHit: Boolean(raw.cacheHit),
    timingMs: {
      snapshot: Number(timing.snapshot ?? 0),
      recognition: Number(timing.recognition ?? 0),
      total: Number(timing.total ?? 0)
    }
  }
}

function normalizeNativeStatus(raw: Record<string, unknown>): OcrRuntimeServiceStatus {
  const avail = (raw.availability as Record<string, unknown> | undefined) ?? {}
  const proc = raw.process as Record<string, unknown> | null | undefined
  const cache = raw.cache as OcrArtifactStoreStats | null | undefined
  const version = String(avail.lightOcrVersion ?? 'dim-ocr-native-1.0.0')
  const bundleId = String(avail.bundleId ?? 'deepchat-native-ocr-v1')

  const availability: OcrRuntimeAvailability =
    avail.status === 'available'
      ? {
          status: 'available',
          assets: {
            nodeExecutable: '',
            helperEntryPath: '',
            facadeDir: '',
            runtimeDir: '',
            bundlePath: '',
            nativePackageDir: '',
            nativePayloadEncoding: 'direct',
            nativePackage: 'deepchat-native-ocr',
            lightOcrVersion: version,
            bundleId
          }
        }
      : {
          status: 'unavailable',
          reason:
            (avail.reason as Extract<
              OcrRuntimeAvailability,
              { status: 'unavailable' }
            >['reason']) ?? 'unsupported_platform',
          lightOcrVersion: version,
          bundleId
        }

  return {
    availability,
    process: proc
      ? {
          state: (proc.state as LightOcrProcessHostStatus['state']) ?? 'ready',
          pid: null,
          nodeVersion: typeof proc.nodeVersion === 'string' ? proc.nodeVersion : null,
          queuedRequests: Number(proc.queuedRequests ?? 0),
          pendingInputBytes: Number(proc.pendingInputBytes ?? 0),
          engine: proc.engine
            ? toLightOcrEngineFromNative(proc.engine as Record<string, unknown>)
            : null,
          stderrBytesCaptured: 0
        }
      : null,
    cache: cache ?? null
  }
}
