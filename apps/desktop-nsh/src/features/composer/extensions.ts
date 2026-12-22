import type { UserMessageInlineItem } from '@shared/types/agent-interface'
import type { AcpSlashCommandItem } from '../../stores/modelCatalogStore'

export type ComposerChipKind = 'file' | 'skill' | 'session' | 'command' | 'mention'

export interface ComposerSuggestionItem {
  id: string
  kind: ComposerChipKind
  label: string
  detail?: string
  insertText: string
  commandName?: string
  filePath?: string
  relativePath?: string
  sessionId?: string
  inlineItem?: UserMessageInlineItem
}

export const BUILTIN_SLASH_COMMANDS: ComposerSuggestionItem[] = [
  {
    id: 'cmd-compact',
    kind: 'command',
    label: '/compact',
    detail: 'Summarize earlier turns to compact conversation context',
    insertText: '/compact',
    commandName: 'compact'
  },
  {
    id: 'cmd-new',
    kind: 'command',
    label: '/new',
    detail: 'Start a new conversation thread',
    insertText: '/new',
    commandName: 'new'
  },
  {
    id: 'cmd-clear',
    kind: 'command',
    label: '/clear',
    detail: 'Clear messages in the current conversation',
    insertText: '/clear',
    commandName: 'clear'
  }
]

export const DEFAULT_SLASH_COMMANDS = BUILTIN_SLASH_COMMANDS

export const DEFAULT_MENTION_ITEMS: ComposerSuggestionItem[] = [
  {
    id: 'mention-workspace',
    kind: 'file',
    label: '@workspace',
    detail: 'Reference active workspace directory',
    insertText: '@workspace '
  },
  {
    id: 'mention-session',
    kind: 'session',
    label: '@session',
    detail: 'Search and reference a previous conversation',
    insertText: '@session:'
  },
  {
    id: 'mention-skill',
    kind: 'skill',
    label: '@skill',
    detail: 'Invoke a bound agent skill',
    insertText: '@skill:'
  }
]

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

export function buildSlashSuggestions(
  query: string,
  acpCommands: AcpSlashCommandItem[] = []
): ComposerSuggestionItem[] {
  const dynamicCommands: ComposerSuggestionItem[] = acpCommands.map((cmd) => ({
    id: `acp-cmd-${cmd.name}`,
    kind: 'command',
    label: cmd.name.startsWith('/') ? cmd.name : `/${cmd.name}`,
    detail: cmd.description || cmd.input?.hint || 'ACP session command',
    insertText: `${cmd.name.startsWith('/') ? cmd.name : `/${cmd.name}`} `,
    commandName: `acp:${cmd.name}`
  }))
  const combined = [...BUILTIN_SLASH_COMMANDS, ...dynamicCommands]
  if (!query) return combined
  return combined.filter(
    (item) =>
      item.label.toLowerCase().includes(query) ||
      (item.detail && item.detail.toLowerCase().includes(query))
  )
}

export function filterSuggestions(
  trigger: '@' | '/',
  query: string,
  extraItems: ComposerSuggestionItem[] = []
): ComposerSuggestionItem[] {
  const source =
    trigger === '/'
      ? [...BUILTIN_SLASH_COMMANDS, ...extraItems]
      : [...extraItems, ...DEFAULT_MENTION_ITEMS]
  if (!query) return source
  return source.filter(
    (item) =>
      item.label.toLowerCase().includes(query) ||
      (item.detail && item.detail.toLowerCase().includes(query))
  )
}
