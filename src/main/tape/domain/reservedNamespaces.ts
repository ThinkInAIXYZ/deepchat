import { TAPE_COMPACTION_MODEL_CALL_EVENT_NAME } from './compactionUsage'
import { CONTRACT_TAPE_EVENT_NAMES, isContractTapeReservedName } from './contractFacts'
import type { DeepChatTapeAppendInput, DeepChatTapeEntryKind } from './entry'
import { EXECUTION_JOURNAL_EVENT_NAMES, isExecutionJournalReservedName } from './executionJournal'
import { TAPE_PROVIDER_ATTEMPT_EVENT_NAME } from './providerAttempt'
import { SKILL_MATERIALIZATION_NAME } from './skillMaterialization'
import { TOOL_SURFACE_TAPE_EVENT_NAMES } from './toolSurfaceFacts'

export type TapeReservedNamespace =
  | 'execution'
  | 'contract'
  | 'tool-surface'
  | 'skill-materialized'
  | 'provider-attempt'
  | 'compaction-usage'

interface TapeReservedNamespaceRule {
  readonly names: readonly string[]
  readonly kind?: DeepChatTapeEntryKind
  readonly reservesName?: (name: string) => boolean
  readonly auditEvents: boolean
  readonly genericRejection: string
  readonly strictRejection: string
}

const TAPE_RESERVED_NAMESPACE_RULES: Record<TapeReservedNamespace, TapeReservedNamespaceRule> = {
  execution: {
    names: EXECUTION_JOURNAL_EVENT_NAMES,
    reservesName: isExecutionJournalReservedName,
    auditEvents: true,
    genericRejection:
      'The execution/* namespace is reserved for the strict Execution Journal writer.',
    strictRejection: 'Execution Journal event name'
  },
  contract: {
    names: CONTRACT_TAPE_EVENT_NAMES,
    reservesName: isContractTapeReservedName,
    auditEvents: true,
    genericRejection: 'The contract/* namespace is reserved for the strict Contract writer.',
    strictRejection: 'Contract event name'
  },
  'tool-surface': {
    names: TOOL_SURFACE_TAPE_EVENT_NAMES,
    auditEvents: true,
    genericRejection: 'The View Tool Surface namespace is reserved for its provenance writer.',
    strictRejection: 'View Tool Surface event name'
  },
  'skill-materialized': {
    names: [SKILL_MATERIALIZATION_NAME],
    kind: 'context',
    auditEvents: false,
    genericRejection:
      'The context entry kind and skill/materialized are reserved for the strict materialization writer.',
    strictRejection: 'Skill materialization fact'
  },
  'provider-attempt': {
    names: [TAPE_PROVIDER_ATTEMPT_EVENT_NAME],
    auditEvents: false,
    genericRejection:
      'provider/attempt_completed is reserved for the strict provider-attempt writer.',
    strictRejection: 'provider-attempt event name'
  },
  'compaction-usage': {
    names: [TAPE_COMPACTION_MODEL_CALL_EVENT_NAME],
    auditEvents: true,
    genericRejection:
      'compaction/model_call_completed is reserved for the strict compaction-usage writer.',
    strictRejection: 'compaction-usage event name'
  }
}

const RULES_IN_ORDER = Object.values(TAPE_RESERVED_NAMESPACE_RULES)

export const RESERVED_AUDIT_TAPE_EVENT_NAMES: readonly string[] = RULES_IN_ORDER.filter(
  (rule) => rule.auditEvents
).flatMap((rule) => rule.names)

export function assertTapeAppendAuthorized(
  { kind, name }: Pick<DeepChatTapeAppendInput, 'kind' | 'name'>,
  authorizedNamespace: TapeReservedNamespace | null
): void {
  if (authorizedNamespace) {
    const rule = TAPE_RESERVED_NAMESPACE_RULES[authorizedNamespace]
    if (!ownsFact(rule, kind, name)) {
      throw new Error(`Unsupported ${rule.strictRejection}: ${name}.`)
    }
    return
  }
  for (const rule of RULES_IN_ORDER) {
    if (claimsGenericAppend(rule, kind, name)) throw new Error(rule.genericRejection)
  }
}

function ownsFact(
  rule: TapeReservedNamespaceRule,
  kind: DeepChatTapeEntryKind,
  name: DeepChatTapeAppendInput['name']
): boolean {
  if (typeof name !== 'string' || !rule.names.includes(name)) return false
  return rule.kind === undefined || kind === rule.kind
}

function claimsGenericAppend(
  rule: TapeReservedNamespaceRule,
  kind: DeepChatTapeEntryKind,
  name: DeepChatTapeAppendInput['name']
): boolean {
  if (rule.kind !== undefined && kind === rule.kind) return true
  if (typeof name !== 'string') return false
  return rule.names.includes(name) || rule.reservesName?.(name) === true
}
