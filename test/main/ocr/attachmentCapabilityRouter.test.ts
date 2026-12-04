import { describe, expect, it, vi } from 'vitest'

import {
  AttachmentCapabilityRouter,
  type AttachmentOcrRuntimePort
} from '@/ocr/attachmentCapabilityRouter'
import { ImageTextExtractionError } from '@/ocr/imageTextExtractionService'
import { type DocumentTextExtractionResult } from '@/ocr/documentTextExtractionService'
import type { MessageFile, SendMessageInput } from '@shared/types/agent-interface'
import type { PdfEmbeddedTextCoverage } from '@shared/types/attachment'

const AVAILABLE = {
  status: 'available' as const,
  assets: {
    nodeExecutable: '/runtime/node',
    helperEntryPath: '/runtime/helper.js',
    facadeDir: '/runtime/facade',
    runtimeDir: '/runtime/runtime',
    bundlePath: '/runtime/bundle',
    nativePackageDir: '/runtime/native',
    nativePayloadEncoding: 'gzip-base64-v1' as const,
    nativePackage: '@arcships/light-ocr-native-test',
    lightOcrVersion: '0.5.5',
    bundleId: 'bundle-v1'
  }
}

const extractionResult = (text = 'recognized text') => ({
  text,
  tokenCount: text ? 3 : 0,
  truncated: false,
  mimeType: 'image/png',
  imageWidth: 100,
  imageHeight: 50,
  strategy: 'bounded-960' as const,
  engine: {
    modelBundleId: 'bundle-v1',
    requestedProvider: 'auto' as const,
    strategy: 'bounded-960' as const,
    detection: {
      actualProviderChain: ['coreml'],
      precision: 'fp16',
      qualificationId: 'detection-v1'
    },
    recognition: {
      actualProviderChain: ['cpu'],
      precision: 'fp32',
      qualificationId: 'recognition-v1'
    }
  },
  cacheHit: false,
  timingMs: { snapshot: 1, preprocessing: 2, recognition: 3, total: 6 }
})

const documentExtractionResult = (
  overrides: Partial<DocumentTextExtractionResult> = {}
): DocumentTextExtractionResult => {
  const text = overrides.text ?? '## Page 1\n\nrecognized PDF text'
  return {
    text,
    tokenCount: overrides.tokenCount ?? 7,
    pageSpans: overrides.pageSpans ?? [
      { pageNumber: 1, start: 0, end: text.length, complete: true }
    ],
    artifactTermination: 'request_complete',
    generationOutputLimitReached: false,
    generationTokenLimit: 16_000,
    emittedPages: 1,
    sourcePageCountHint: 1,
    engine: {
      modelBundleId: 'bundle-v1',
      requestedProvider: 'auto',
      strategy: 'bounded-960',
      detection: {
        actualProviderChain: ['coreml'],
        precision: 'fp16',
        qualificationId: 'detection-v1'
      },
      recognition: {
        actualProviderChain: ['cpu'],
        precision: 'fp32',
        qualificationId: 'recognition-v1'
      }
    },
    cacheHit: false,
    timingMs: { snapshot: 1, recognition: 4, total: 5 },
    ...overrides
  }
}

function image(index = 1, overrides: Partial<MessageFile> = {}): MessageFile {
  return {
    name: `image-${index}.png`,
    path: `/tmp/image-${index}.png`,
    mimeType: 'image/png',
    content: 'data:image/png;base64,AA==',
    ...overrides
  }
}

function pdfCoverage(
  pageCount: number,
  substantivePageCount: number,
  overrides: Partial<PdfEmbeddedTextCoverage> = {}
): PdfEmbeddedTextCoverage {
  const lowTextPageCount = pageCount - substantivePageCount
  return {
    routingRevision: 'pdf-text-coverage-v1',
    pageCount,
    substantivePageCount,
    lowTextPageCount,
    lowTextPageSamples: Array.from(
      { length: Math.min(20, lowTextPageCount) },
      (_, index) => substantivePageCount + index + 1
    ),
    hasEmbeddedText: substantivePageCount > 0,
    ...overrides
  }
}

function pdf(index = 1, overrides: Partial<MessageFile> = {}): MessageFile {
  return {
    name: `document-${index}.pdf`,
    path: `/tmp/document-${index}.pdf`,
    mimeType: 'application/pdf',
    content: '# PDF content\n\nembedded text',
    pdfTextCoverage: pdfCoverage(10, 9),
    ...overrides
  }
}

function createExtraction(
  overrides: Partial<AttachmentOcrRuntimePort> = {}
): AttachmentOcrRuntimePort {
  return {
    getAvailability: vi.fn(async () => AVAILABLE),
    extract: vi.fn(async () => extractionResult()),
    extractBatch: vi.fn(async (inputs) =>
      inputs.map(() => ({ status: 'fulfilled' as const, value: extractionResult() }))
    ),
    extractDocument: vi.fn(async () => documentExtractionResult()),
    ...overrides
  }
}

function createRouter(input?: {
  extraction?: AttachmentOcrRuntimePort
  automaticOcrEnabled?: boolean
  onDiagnostic?: ConstructorParameters<typeof AttachmentCapabilityRouter>[0]['onDiagnostic']
}) {
  const extraction = input?.extraction ?? createExtraction()
  return {
    extraction,
    router: new AttachmentCapabilityRouter({
      extraction,
      getAutomaticOcrEnabled: () => input?.automaticOcrEnabled ?? true,
      getBackendPreference: () => 'auto',
      getMaxFileSize: () => 30 * 1024 * 1024,
      onDiagnostic: input?.onDiagnostic
    })
  }
}

async function prepare(
  router: AttachmentCapabilityRouter,
  content: SendMessageInput,
  supportsVision = false,
  reusePreparedAttachmentRepresentations = false,
  preserveResolvedRepresentations = false
) {
  return await router.prepare({
    content,
    supportsVision,
    reusePreparedAttachmentRepresentations,
    preserveResolvedRepresentations
  })
}

describe('AttachmentCapabilityRouter', () => {
  it('does not treat whitespace or malformed base64 as provider-ready image content', async () => {
    const { router, extraction } = createRouter()

    for (const content of ['data:image/png;base64,   \n  ', 'data:image/png;base64,not@base64']) {
      const result = await prepare(
        router,
        { text: '', files: [image(1, { content, thumbnail: '' })] },
        true
      )
      expect(result.summary.status).toBe('needs_user_action')
      expect(result.content.files?.[0].resolvedRepresentation).toEqual({
        kind: 'unavailable',
        reason: 'image_payload_unavailable'
      })
    }
    expect(extraction.getAvailability).not.toHaveBeenCalled()
  })

  it('treats missing or stale PDF coverage as requiring Auto OCR', async () => {
    const { router, extraction } = createRouter()

    const result = await prepare(router, {
      text: '',
      files: [
        pdf(1, { pdfTextCoverage: undefined }),
        pdf(2, {
          pdfTextCoverage: pdfCoverage(10, 10, { routingRevision: 'stale-routing-rule' })
        })
      ]
    })

    expect(extraction.extractDocument).toHaveBeenCalledOnce()
    expect(result.content.files?.[0].resolvedRepresentation?.kind).toBe('ocr_text')
    expect(result.content.files?.[1].resolvedRepresentation).toEqual({
      kind: 'unavailable',
      reason: 'document_limit_exceeded'
    })
  })

  it('limits PDF OCR independently from the eight-image allowance', async () => {
    const { router, extraction } = createRouter()
    const files = [
      ...Array.from({ length: 8 }, (_, index) =>
        image(index + 1, { requestedRepresentation: 'ocr_text' })
      ),
      pdf(1, { pdfTextCoverage: pdfCoverage(10, 0) }),
      pdf(2, { pdfTextCoverage: pdfCoverage(10, 0) })
    ]

    const result = await prepare(router, { text: '', files })

    expect(vi.mocked(extraction.extractBatch).mock.calls[0][0]).toHaveLength(8)
    expect(extraction.extractDocument).toHaveBeenCalledOnce()
    expect(extraction.getAvailability).toHaveBeenCalledOnce()
    expect(result.content.files?.[8].resolvedRepresentation?.kind).toBe('ocr_text')
    expect(result.content.files?.[9].resolvedRepresentation).toEqual({
      kind: 'unavailable',
      reason: 'document_limit_exceeded'
    })
  })

  it('uses page-aware prefix truncation when packing persisted PDF OCR snapshots', async () => {
    const firstPage = `## Page 1\n\n${'alpha '.repeat(7_500)}`
    const secondPage = `\n\n## Page 2\n\n${'omega '.repeat(7_500)}TAIL_SECRET`
    const text = firstPage + secondPage
    const resolvedRepresentation = {
      kind: 'ocr_text' as const,
      text,
      tokenCount: 16_000,
      truncated: false,
      document: {
        pageSpans: [
          { pageNumber: 1, start: 0, end: firstPage.length, complete: true },
          {
            pageNumber: 2,
            start: firstPage.length,
            end: text.length,
            complete: true
          }
        ],
        sourcePageCountHint: 2,
        includedThroughPage: 2,
        includedThroughPageComplete: true,
        artifactTermination: 'request_complete' as const,
        generationOutputLimitReached: false
      }
    }
    const { router, extraction } = createRouter()

    const result = await prepare(
      router,
      {
        text: '',
        files: [pdf(1, { resolvedRepresentation }), pdf(2, { resolvedRepresentation })]
      },
      false,
      false,
      true
    )

    const representations = result.content.files?.map((file) => file.resolvedRepresentation)
    expect(
      representations?.reduce(
        (total, value) => total + (value?.kind === 'ocr_text' ? value.tokenCount : 0),
        0
      )
    ).toBeLessThanOrEqual(16_000)
    for (const representation of representations ?? []) {
      expect(representation).toMatchObject({
        kind: 'ocr_text',
        truncated: true,
        document: {
          generationOutputLimitReached: true,
          includedThroughPageComplete: false
        }
      })
      if (representation?.kind === 'ocr_text') {
        expect(representation.text).toContain('[… PDF OCR truncated …]')
        expect(representation.text).not.toContain('TAIL_SECRET')
      }
    }
    expect(resolvedRepresentation.document.generationOutputLimitReached).toBe(false)
    expect(resolvedRepresentation.text).toContain('TAIL_SECRET')
    expect(extraction.getAvailability).not.toHaveBeenCalled()
  })

  it('counts only OCR candidates when enforcing the eight-image OCR limit', async () => {
    const { router, extraction } = createRouter()
    const files = Array.from({ length: 18 }, (_, index) =>
      image(index + 1, {
        requestedRepresentation: index % 2 === 0 ? 'image' : 'ocr_text'
      })
    )

    const result = await prepare(router, { text: '', files }, true)

    expect(vi.mocked(extraction.extractBatch).mock.calls[0][0]).toHaveLength(8)
    expect(result.summary).toEqual({
      status: 'degraded',
      issues: [{ attachmentIndex: 17, reason: 'image_limit_exceeded' }],
      suggestedActions: []
    })
    expect(
      result.content.files
        ?.filter((_, index) => index % 2 === 0)
        .every((file) => file.resolvedRepresentation?.kind === 'image')
    ).toBe(true)
    expect(
      result.content.files
        ?.slice(0, 17)
        .filter((_, index) => index % 2 === 1)
        .every((file) => file.resolvedRepresentation?.kind === 'ocr_text')
    ).toBe(true)
    expect(result.content.files?.[17].resolvedRepresentation).toEqual({
      kind: 'unavailable',
      reason: 'image_limit_exceeded'
    })
  })

  it('keeps retry guidance when issue reporting reaches its cap', async () => {
    const extraction = createExtraction({
      extractBatch: vi.fn(async () => [
        { status: 'rejected', reason: new ImageTextExtractionError('runtime_failure', 'failed') }
      ])
    })
    const { router } = createRouter({ extraction, automaticOcrEnabled: false })
    const result = await prepare(router, {
      text: '',
      files: [
        image(1, { requestedRepresentation: 'ocr_text' }),
        ...Array.from({ length: 64 }, (_, index) => image(index + 2))
      ]
    })

    expect(result.summary.issues).toHaveLength(64)
    expect(result.summary.suggestedActions).toContain('retry')
    expect(result.content.files?.[0].resolvedRepresentation).toEqual({
      kind: 'unavailable',
      reason: 'ocr_failed'
    })
  })
})
