import type { UserMessageInlineItem } from '@shared/types/agent-interface'
import type { AcpSlashCommandItem } from '../../stores/modelCatalogStore'
import { tr } from '../../ui/i18n'

export type ComposerChipKind = 'file' | 'skill' | 'session' | 'command' | 'mention'

export interface ComposerSuggestionItem {
  id: string
  kind: ComposerChipKind
  label: string
  detail?: string
  detailKey?: string
  insertText: string
  commandName?: string
  filePath?: string
  relativePath?: string
  sessionId?: string
  inlineItem?: UserMessageInlineItem
}

interface BuiltinSuggestionDef {
  id: string
  kind: ComposerChipKind
  label: string
  detailKey: string
  insertText: string
  commandName?: string
}

const BUILTIN_SLASH_COMMAND_DEFS: readonly BuiltinSuggestionDef[] = [
  {
    id: 'cmd-compact',
    kind: 'command',
    label: '/compact',
    detailKey: 'chat.composer.commands.compact',
    insertText: '/compact',
    commandName: 'compact'
  },
  {
    id: 'cmd-new',
    kind: 'command',
    label: '/new',
    detailKey: 'chat.composer.commands.new',
    insertText: '/new',
    commandName: 'new'
  },
  {
    id: 'cmd-clear',
    kind: 'command',
    label: '/clear',
    detailKey: 'chat.composer.commands.clear',
    insertText: '/clear',
    commandName: 'clear'
  }
]

const DEFAULT_MENTION_DEFS: readonly BuiltinSuggestionDef[] = [
  {
    id: 'mention-workspace',
    kind: 'file',
    label: '@workspace',
    detailKey: 'chat.composer.mentions.workspace',
    insertText: '@workspace '
  },
  {
    id: 'mention-session',
    kind: 'session',
    label: '@session',
    detailKey: 'chat.composer.mentions.session',
    insertText: '@session:'
  },
  {
    id: 'mention-skill',
    kind: 'skill',
    label: '@skill',
    detailKey: 'chat.composer.mentions.skill',
    insertText: '@skill:'
  }
]

function materializeBuiltinSuggestion(def: BuiltinSuggestionDef): ComposerSuggestionItem {
  return {
    id: def.id,
    kind: def.kind,
    label: def.label,
    detail: tr(def.detailKey),
    detailKey: def.detailKey,
    insertText: def.insertText,
    ...(def.commandName ? { commandName: def.commandName } : {})
  }
}

function createDynamicBuiltinSuggestion(def: BuiltinSuggestionDef): ComposerSuggestionItem {
  return {
    id: def.id,
    kind: def.kind,
    label: def.label,
    get detail() {
      return tr(def.detailKey)
    },
    detailKey: def.detailKey,
    insertText: def.insertText,
    ...(def.commandName ? { commandName: def.commandName } : {})
  }
}

export const BUILTIN_SLASH_COMMANDS: ComposerSuggestionItem[] = BUILTIN_SLASH_COMMAND_DEFS.map(
  createDynamicBuiltinSuggestion
)

export const DEFAULT_SLASH_COMMANDS = BUILTIN_SLASH_COMMANDS

export const DEFAULT_MENTION_ITEMS: ComposerSuggestionItem[] = DEFAULT_MENTION_DEFS.map(
  createDynamicBuiltinSuggestion
)

export function detectComposerTrigger(text: string): {
  trigger: '@' | '/'
  query: string
  subMode?: 'session' | 'skill'
} | null {
  const match = text.match(/(?:^|\s)([@/])([^\s]*)$/)
  if (!match) return null
  const trigger = match[1] as '@' | '/'
  const rawQuery = match[2]
  if (trigger === '@' && rawQuery.toLowerCase().startsWith('session:')) {
    return {
      trigger: '@',
      subMode: 'session',
      query: rawQuery.slice('session:'.length).toLowerCase()
    }
  }
  if (trigger === '@' && rawQuery.toLowerCase().startsWith('skill:')) {
    return {
      trigger: '@',
      subMode: 'skill',
      query: rawQuery.slice('skill:'.length).toLowerCase()
    }
  }
  return {
    trigger,
    query: rawQuery.toLowerCase()
  }
}

function matchesSuggestionQuery(item: ComposerSuggestionItem, normalizedQuery: string): boolean {
  if (item.label.toLowerCase().includes(normalizedQuery)) return true
  const detail = item.detailKey ? tr(item.detailKey) : item.detail
  if (detail && detail.toLowerCase().includes(normalizedQuery)) return true
  return false
}

export function buildSlashSuggestions(
  query: string,
  acpCommands: AcpSlashCommandItem[] = []
): ComposerSuggestionItem[] {
  const builtinCommands = BUILTIN_SLASH_COMMAND_DEFS.map(materializeBuiltinSuggestion)
  const dynamicCommands: ComposerSuggestionItem[] = acpCommands.map((cmd) => {
    const providedDetail = cmd.description || cmd.input?.hint
    return {
      id: `acp-cmd-${cmd.name}`,
      kind: 'command',
      label: cmd.name.startsWith('/') ? cmd.name : `/${cmd.name}`,
      detail: providedDetail || tr('chat.composer.commands.acpFallback'),
      ...(providedDetail ? {} : { detailKey: 'chat.composer.commands.acpFallback' }),
      insertText: `${cmd.name.startsWith('/') ? cmd.name : `/${cmd.name}`} `,
      commandName: `acp:${cmd.name}`
    }
  })
  const combined = [...builtinCommands, ...dynamicCommands]
  const normalizedQuery = query.toLowerCase()
  if (!normalizedQuery) return combined
  return combined.filter((item) => matchesSuggestionQuery(item, normalizedQuery))
}

export function filterSuggestions(
  trigger: '@' | '/',
  query: string,
  extraItems: ComposerSuggestionItem[] = []
): ComposerSuggestionItem[] {
  const source =
    trigger === '/'
      ? [...BUILTIN_SLASH_COMMAND_DEFS.map(materializeBuiltinSuggestion), ...extraItems]
      : [...extraItems, ...DEFAULT_MENTION_DEFS.map(materializeBuiltinSuggestion)]
  const normalizedQuery = query.toLowerCase()
  if (!normalizedQuery) return source
  return source.filter((item) => matchesSuggestionQuery(item, normalizedQuery))
}
