type OcrCacheDiagnosticCode = 'cache_read_failed' | 'cache_write_failed'

export interface OcrCacheDiagnostics {
  readonly onDiagnostic?: (event: { code: OcrCacheDiagnosticCode }) => void
}

export async function readCachedOcrArtifact<T>(
  options: OcrCacheDiagnostics,
  read: () => Promise<T | null>
): Promise<T | null> {
  try {
    return await read()
  } catch {
    emitDiagnostic(options, 'cache_read_failed')
    return null
  }
}

export async function writeCachedOcrArtifact(
  options: OcrCacheDiagnostics,
  write: () => Promise<unknown>
): Promise<void> {
  try {
    await write()
  } catch {
    emitDiagnostic(options, 'cache_write_failed')
  }
}

function emitDiagnostic(options: OcrCacheDiagnostics, code: OcrCacheDiagnosticCode): void {
  try {
    options.onDiagnostic?.({ code })
  } catch {}
}
