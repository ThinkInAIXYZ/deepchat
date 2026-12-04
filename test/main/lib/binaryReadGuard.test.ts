import { describe, expect, it } from 'vitest'
import {
  buildBinaryReadGuidance,
  decodeAgentFileBytes,
  shouldRejectAgentBinaryRead
} from '../../../src/main/lib/binaryReadGuard'

describe('binaryReadGuard', () => {
  it.each(['application/zip', 'application/wasm', 'audio/mpeg', 'video/mp4'])(
    'still rejects known binary MIME %s',
    (mimeType) => {
      expect(shouldRejectAgentBinaryRead(mimeType)).toBe(true)
    }
  )

  it('guides NUL hits on source and config MIME as an encoding problem', () => {
    expect(buildBinaryReadGuidance('app.log', 'text/plain', 'agent')).toContain(
      'UTF-16 without a BOM'
    )
    expect(buildBinaryReadGuidance('Cargo.toml', 'application/toml', 'agent')).toContain(
      'UTF-16 without a BOM'
    )
    expect(buildBinaryReadGuidance('payload.tar', 'application/x-tar', 'agent')).toContain(
      'conversion/extraction tool'
    )
  })

  it.each([
    [
      'UTF-16LE BOM',
      Buffer.from('\uFEFFdiff --git a/file.ts b/file.ts\n+const value = 1\n', 'utf16le'),
      'diff --git a/file.ts b/file.ts'
    ],
    [
      'UTF-16BE BOM',
      Buffer.from('\uFEFFdiff --git a/file.ts b/file.ts\n+const value = 1\n', 'utf16le').swap16(),
      'diff --git a/file.ts b/file.ts'
    ],
    [
      'UTF-8 BOM',
      Buffer.concat([
        Buffer.from([0xef, 0xbb, 0xbf]),
        Buffer.from('diff --git a/file.ts b/file.ts\n+const value = 1\n', 'utf8')
      ]),
      'diff --git a/file.ts b/file.ts'
    ]
  ])('decodes %s as text without a BOM mark', (_label, bytes, snippet) => {
    const decoded = decodeAgentFileBytes(bytes)
    expect(decoded).toEqual({ kind: 'text', content: expect.stringContaining(snippet) })
    if (decoded.kind === 'text') {
      expect(decoded.content).not.toContain('\uFEFF')
      expect(decoded.content).not.toContain('\u0000')
    }
  })
})
