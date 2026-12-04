import { describe, expect, it } from 'vitest'

import {
  DocumentOcrTextAssembler,
  PDF_OCR_ARTIFACT_REVISION,
  PDF_OCR_TRUNCATION_MARKER,
  estimateDocumentOcrTokens,
  isValidDocumentOcrArtifact,
  type DocumentOcrArtifactIdentity,
  type DocumentOcrArtifactValue
} from '../../../src/main/ocr/documentOcrArtifact'
import type {
  LightOcrDocumentPage,
  LightOcrEngineStatus
} from '../../../src/main/ocr/lightOcrProtocol'

function engine(): LightOcrEngineStatus {
  return {
    coreVersion: 'core-1',
    modelBundleId: 'bundle-1',
    requestedProvider: 'auto',
    strategy: 'bounded-960',
    detection: {
      actualProviderChain: ['coreml', 'cpu'],
      precision: 'fp16',
      qualificationId: 'detection-q'
    },
    recognition: {
      actualProviderChain: ['coreml', 'cpu'],
      precision: 'fp16',
      qualificationId: 'recognition-q'
    }
  }
}

function identity(): DocumentOcrArtifactIdentity {
  return {
    sourceSha256: 'a'.repeat(64),
    facadeVersion: '0.5.5',
    runtimeVersion: '0.1.5',
    nativeVersion: '0.5.5',
    modelVersion: '0.3.4',
    bundleId: 'bundle-1',
    artifactRevision: PDF_OCR_ARTIFACT_REVISION,
    strategy: 'bounded-960',
    requestedBackend: 'auto',
    detectionProviderChain: ['coreml', 'cpu'],
    detectionPrecision: 'fp16',
    recognitionProviderChain: ['coreml', 'cpu'],
    recognitionPrecision: 'fp16',
    dpi: 150,
    pageRangeStart: 1,
    pageRangeEnd: 100,
    maxPages: 100,
    maxFileBytes: 50 * 1024 * 1024,
    maxPagePixels: 4096 * 4096,
    maxTotalPixels: 100 * 1024 * 1024
  }
}

function page(index: number, text: string): LightOcrDocumentPage {
  return {
    index,
    width: 100,
    height: 200,
    lines: [text],
    modelBundleId: 'bundle-1',
    timingUs: { total: 3, decode: 1, ocr: 2 }
  }
}

function artifact(overrides: Partial<DocumentOcrArtifactValue> = {}): DocumentOcrArtifactValue {
  const text = '## Page 1\n\nfirst page'
  return {
    text,
    tokenCount: estimateDocumentOcrTokens(text),
    pageSpans: [{ pageNumber: 1, start: 0, end: text.length, complete: true }],
    artifactTermination: 'request_complete',
    generationOutputLimitReached: false,
    generationTokenLimit: 16_000,
    emittedPages: 1,
    sourcePageCountHint: 1,
    engine: engine(),
    ...overrides
  }
}

describe('document OCR artifacts', () => {
  it('backs up to the preceding page when a new page heading and marker do not fit', () => {
    const firstText = 'A'.repeat(60)
    const assembler = new DocumentOcrTextAssembler(1, 16_000, 80)
    expect(assembler.append(page(0, firstText))).toBe('continue')
    expect(assembler.append(page(1, 'B'.repeat(60)))).toBe('output_limit_reached')

    const result = assembler.snapshot()
    expect(result.text).toContain('## Page 1')
    expect(result.text).not.toContain('## Page 2')
    expect(result.text).toContain(PDF_OCR_TRUNCATION_MARKER)
    expect(result.pageSpans).toHaveLength(1)
    expect(result.pageSpans[0]).toMatchObject({ pageNumber: 1, complete: false })
  })

  it('rejects illegal termination, coverage, and engine identity combinations', () => {
    expect(isValidDocumentOcrArtifact(artifact(), identity())).toBe(true)
    expect(
      isValidDocumentOcrArtifact(
        artifact({
          artifactTermination: 'stopped_by_output_limit',
          generationOutputLimitReached: false
        }),
        identity()
      )
    ).toBe(false)
    expect(
      isValidDocumentOcrArtifact(
        artifact({
          artifactTermination: 'resource_limited',
          resourceLimit: undefined
        }),
        identity()
      )
    ).toBe(false)
    expect(
      isValidDocumentOcrArtifact(
        artifact({
          pageSpans: [{ pageNumber: 2, start: 0, end: 5, complete: true }]
        }),
        identity()
      )
    ).toBe(false)
    expect(
      isValidDocumentOcrArtifact(
        artifact({
          engine: {
            ...engine(),
            detection: {
              ...engine().detection,
              actualProviderChain: ['cpu']
            }
          }
        }),
        identity()
      )
    ).toBe(false)
  })
})
