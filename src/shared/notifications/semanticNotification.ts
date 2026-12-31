import { NOTIFICATION_POLICY_DEFAULTS, NOTIFICATION_PRIORITIES } from './notificationPolicy'

export const PROVIDER_DEEPLINK_FAILURE_REASONS = [
  'unsupported-version',
  'invalid-payload',
  'provider-not-found',
  'unsupported-provider',
  'settings-unavailable'
] as const

export type ProviderDeeplinkFailureReason = (typeof PROVIDER_DEEPLINK_FAILURE_REASONS)[number]

export const DATABASE_REPAIR_REASONS = [
  'missing-table',
  'missing-column',
  'column-count-mismatch',
  'type-mismatch'
] as const

export type DatabaseRepairReason = (typeof DATABASE_REPAIR_REASONS)[number]

export type SemanticNotificationIntent =
  | { code: 'mcp.connectionFailed'; serverName: string }
  | { code: 'mcp.toolListFailed'; serverName: string }
  | { code: 'providerDeeplink.failed'; reason: ProviderDeeplinkFailureReason }
  | {
      code: 'databaseSecurity.repairSuggested'
      reason: DatabaseRepairReason
      dedupeKey: string
    }

export type SemanticNotificationDelivery =
  | { kind: 'occur'; episodeId: string; intent: SemanticNotificationIntent }
  | { kind: 'recover'; episodeId: string }

export type SemanticNotificationTargetKind = 'main' | 'settings'
export type SemanticNotificationTargetCompatibility = 'any' | SemanticNotificationTargetKind

export type SemanticNotificationRouting = Readonly<{
  compatibility: SemanticNotificationTargetCompatibility
  preferredTarget: SemanticNotificationTargetKind
  waitWhenUnavailable: boolean
  pendingTtlMs?: number
}>

export type SemanticNotificationPresentation =
  | Readonly<{
      kind: 'error'
      code: 'mcp.connectionFailed' | 'mcp.toolListFailed' | 'providerDeeplink.failed'
      key: string
      scope?: string
      entity?: string
    }>
  | Readonly<{
      kind: 'actionable'
      code: 'databaseSecurity.repairSuggested'
      key: string
      scope: 'databaseSecurity.repair'
      urgency: 'high'
      retention: 'until-resolved'
      action: Readonly<{
        kind: 'open-settings'
        routeName: 'settings-database'
        section: 'database-repair'
      }>
    }>

export type ResolvedSemanticNotification = Readonly<{
  intent: SemanticNotificationIntent
  episodeIdentity: string
  quietTtlMs?: number
  priority: number
  routing: SemanticNotificationRouting
  presentation: SemanticNotificationPresentation
}>

const VALID_DEEPLINK_REASONS = new Set<string>(PROVIDER_DEEPLINK_FAILURE_REASONS)
const VALID_REPAIR_REASONS = new Set<string>(DATABASE_REPAIR_REASONS)

function parseSemanticText(value: unknown, field: string): string {
  if (typeof value !== 'string') {
    throw new Error(`Invalid semantic notification ${field}`)
  }
  const trimmed = value.trim()
  if (trimmed.length < 1 || trimmed.length > 256) {
    throw new Error(`Invalid semantic notification ${field}`)
  }
  return trimmed
}

function parseSemanticIntent(input: unknown): SemanticNotificationIntent {
  if (!input || typeof input !== 'object' || Array.isArray(input)) {
    throw new Error('Invalid semantic notification intent')
  }
  const record = input as Record<string, unknown>
  const keys = Object.keys(record)
  switch (record.code) {
    case 'mcp.connectionFailed':
    case 'mcp.toolListFailed':
      if (keys.length !== 2 || !('serverName' in record)) {
        throw new Error('Invalid semantic notification intent keys')
      }
      return {
        code: record.code,
        serverName: parseSemanticText(record.serverName, 'serverName')
      }
    case 'providerDeeplink.failed':
      if (
        keys.length !== 2 ||
        typeof record.reason !== 'string' ||
        !VALID_DEEPLINK_REASONS.has(record.reason)
      ) {
        throw new Error('Invalid providerDeeplink.failed notification intent')
      }
      return {
        code: 'providerDeeplink.failed',
        reason: record.reason as ProviderDeeplinkFailureReason
      }
    case 'databaseSecurity.repairSuggested':
      if (
        keys.length !== 3 ||
        typeof record.reason !== 'string' ||
        !VALID_REPAIR_REASONS.has(record.reason)
      ) {
        throw new Error('Invalid databaseSecurity.repairSuggested notification intent')
      }
      return {
        code: 'databaseSecurity.repairSuggested',
        reason: record.reason as DatabaseRepairReason,
        dedupeKey: parseSemanticText(record.dedupeKey, 'dedupeKey')
      }
    default:
      throw new Error('Unknown semantic notification intent code')
  }
}

const createEpisodeIdentity = (code: SemanticNotificationIntent['code'], key: string): string =>
  JSON.stringify([code, key])

export const resolveSemanticNotification = (
  input: SemanticNotificationIntent
): ResolvedSemanticNotification => {
  const intent = parseSemanticIntent(input)

  switch (intent.code) {
    case 'mcp.connectionFailed':
      return Object.freeze({
        intent,
        episodeIdentity: createEpisodeIdentity(intent.code, intent.serverName),
        priority: NOTIFICATION_PRIORITIES.error,
        routing: Object.freeze({
          compatibility: 'any',
          preferredTarget: 'main',
          waitWhenUnavailable: false
        }),
        presentation: Object.freeze({
          kind: 'error',
          code: intent.code,
          key: intent.serverName,
          scope: 'mcp.connection',
          entity: intent.serverName
        })
      })
    case 'mcp.toolListFailed':
      return Object.freeze({
        intent,
        episodeIdentity: createEpisodeIdentity(intent.code, intent.serverName),
        priority: NOTIFICATION_PRIORITIES.error,
        routing: Object.freeze({
          compatibility: 'any',
          preferredTarget: 'main',
          waitWhenUnavailable: false
        }),
        presentation: Object.freeze({
          kind: 'error',
          code: intent.code,
          key: intent.serverName,
          scope: 'mcp.toolList',
          entity: intent.serverName
        })
      })
    case 'providerDeeplink.failed':
      return Object.freeze({
        intent,
        episodeIdentity: createEpisodeIdentity(intent.code, intent.reason),
        quietTtlMs: NOTIFICATION_POLICY_DEFAULTS.inferredRecoveryQuietTtlMs,
        priority: NOTIFICATION_PRIORITIES.error,
        routing: Object.freeze({
          compatibility: 'any',
          preferredTarget: 'settings',
          waitWhenUnavailable: false
        }),
        presentation: Object.freeze({
          kind: 'error',
          code: intent.code,
          key: intent.reason
        })
      })
    case 'databaseSecurity.repairSuggested':
      return Object.freeze({
        intent,
        episodeIdentity: createEpisodeIdentity(intent.code, intent.dedupeKey),
        priority: NOTIFICATION_PRIORITIES.actionable.untilResolved,
        routing: Object.freeze({
          compatibility: 'any',
          preferredTarget: 'settings',
          waitWhenUnavailable: true,
          pendingTtlMs: Infinity
        }),
        presentation: Object.freeze({
          kind: 'actionable',
          code: intent.code,
          key: intent.dedupeKey,
          scope: 'databaseSecurity.repair',
          urgency: 'high',
          retention: 'until-resolved',
          action: Object.freeze({
            kind: 'open-settings',
            routeName: 'settings-database',
            section: 'database-repair'
          })
        })
      })
  }
}
