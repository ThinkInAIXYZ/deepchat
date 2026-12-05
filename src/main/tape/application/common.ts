import { canonicalJsonEquals } from '../domain/canonicalJson'
import {
  TAPE_INCARNATION_META_KEY,
  type DeepChatTapeEntryRow,
  type DeepChatTapeSourceInput,
  type TapeEventAppendInput
} from '../domain/entry'
import { CANONICAL_UUID_PATTERN } from '../domain/primitives'

export function canonicalEventRowMatches(
  row: DeepChatTapeEntryRow,
  input: TapeEventAppendInput & { source: DeepChatTapeSourceInput; provenanceKey: string },
  createdAt: 'match' | 'ignore'
): boolean {
  return (
    row.session_id === input.sessionId &&
    row.kind === 'event' &&
    row.name === input.name &&
    row.source_type === input.source.type &&
    row.source_id === input.source.id &&
    row.source_seq === (input.source.seq ?? null) &&
    row.provenance_key === input.provenanceKey &&
    (createdAt === 'ignore' || row.created_at === input.createdAt) &&
    canonicalJsonEquals(row.payload_json, { name: input.name, data: input.data }) &&
    canonicalJsonEquals(row.meta_json, input.meta ?? {})
  )
}

export function parseJsonObject(raw: string): Record<string, unknown> {
  try {
    const parsed = JSON.parse(raw) as unknown
    if (parsed && typeof parsed === 'object' && !Array.isArray(parsed)) {
      return parsed as Record<string, unknown>
    }
  } catch {}
  return {}
}

export function readCanonicalTapeIncarnationId(row: DeepChatTapeEntryRow): string | null {
  if (
    row.entry_id !== 1 ||
    row.kind !== 'anchor' ||
    row.name !== 'session/start' ||
    row.source_type !== 'session' ||
    row.source_id !== row.session_id ||
    row.source_seq !== 0
  ) {
    return null
  }
  const value = parseJsonObject(row.meta_json)[TAPE_INCARNATION_META_KEY]
  return typeof value === 'string' && CANONICAL_UUID_PATTERN.test(value) ? value : null
}

export function parseJsonValue(raw: string): unknown {
  try {
    return JSON.parse(raw) as unknown
  } catch {
    return null
  }
}

export function isEntryIdPrefix(prefix: number[], values: number[]): boolean {
  if (prefix.length > values.length) return false
  for (let index = 0; index < prefix.length; index += 1) {
    if (prefix[index] !== values[index]) return false
  }
  return true
}

export function migrationProvenanceKey(sessionId: string): string {
  return `migration:${sessionId}:message-backfill:v1`
}
