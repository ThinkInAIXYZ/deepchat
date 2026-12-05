export const SHA256_HEX_PATTERN = /^[0-9a-f]{64}$/

export const CANONICAL_UUID_PATTERN =
  /^[0-9a-f]{8}-[0-9a-f]{4}-[1-8][0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/

export function canonicalUuid(value: string): string | null {
  const lower = value.toLowerCase()
  return CANONICAL_UUID_PATTERN.test(lower) ? lower : null
}

export function utf8Length(value: string): number {
  return Buffer.byteLength(value, 'utf8')
}

export function compareUtf16(left: string, right: string): number {
  return left < right ? -1 : left > right ? 1 : 0
}

export function isRecordObject(value: unknown): value is Record<string, unknown> {
  return Boolean(value && typeof value === 'object' && !Array.isArray(value))
}

export function hasExactKeys(
  value: unknown,
  requiredKeys: readonly string[],
  optionalKeys: readonly string[] = []
): value is Record<string, unknown> {
  if (!isRecordObject(value)) return false
  const actualKeys = new Set(Object.keys(value))
  const allowedKeys = new Set([...requiredKeys, ...optionalKeys])
  return (
    requiredKeys.every((key) => actualKeys.has(key)) &&
    [...actualKeys].every((key) => allowedKeys.has(key))
  )
}

export function deepFreeze<T>(value: T): T {
  if (!value || typeof value !== 'object' || Object.isFrozen(value)) return value
  for (const nested of Object.values(value as Record<string, unknown>)) deepFreeze(nested)
  return Object.freeze(value)
}
