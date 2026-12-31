/**
 * Shared binary/path utilities scoped strictly to the side panel feature.
 */

export function uint8ArrayToBase64(bytes: Uint8Array): string {
  if (bytes.byteLength === 0) return ''
  if (typeof Buffer !== 'undefined') {
    return Buffer.from(bytes.buffer, bytes.byteOffset, bytes.byteLength).toString('base64')
  }
  const CHUNK_SIZE = 0x8000
  const chunks: string[] = []
  for (let offset = 0; offset < bytes.byteLength; offset += CHUNK_SIZE) {
    const slice = bytes.subarray(offset, Math.min(offset + CHUNK_SIZE, bytes.byteLength))
    let binary = ''
    for (let i = 0; i < slice.length; i += 1) {
      binary += String.fromCharCode(slice[i])
    }
    chunks.push(binary)
  }
  return btoa(chunks.join(''))
}

export function normalizeWorkspaceKey(value: string | null | undefined): string | null {
  if (!value) return null
  const trimmed = value.trim()
  if (!trimmed) return null
  const forward = trimmed.replace(/\\/g, '/')
  if (forward === '/') return '/'
  return forward.replace(/\/+$/, '') || '/'
}
