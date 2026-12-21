export type ComposerChipKind = 'file' | 'skill' | 'session' | 'command' | 'mention'

export interface ComposerSuggestionItem {
  id: string
  kind: ComposerChipKind
  label: string
  detail?: string
  insertText: string
}

export const DEFAULT_SLASH_COMMANDS: ComposerSuggestionItem[] = [
  {
    id: 'cmd-review',
    kind: 'command',
    label: '/review',
    detail: 'Review uncommitted changes in current workspace',
    insertText: '/review '
  },
  {
    id: 'cmd-explain',
    kind: 'command',
    label: '/explain',
    detail: 'Explain the referenced file or code block',
    insertText: '/explain '
  },
  {
    id: 'cmd-compact',
    kind: 'command',
    label: '/compact',
    detail: 'Summarize earlier turns to compact context',
    insertText: '/compact '
  }
]

export const DEFAULT_MENTION_ITEMS: ComposerSuggestionItem[] = [
  {
    id: 'mention-workspace',
    kind: 'file',
    label: '@workspace',
    detail: 'Reference active workspace directory',
    insertText: '@workspace '
  },
  {
    id: 'mention-git-diff',
    kind: 'file',
    label: '@git-diff',
    detail: 'Attach current git diff',
    insertText: '@git-diff '
  },
  {
    id: 'mention-skill',
    kind: 'skill',
    label: '@skill',
    detail: 'Invoke a bound agent skill',
    insertText: '@skill:'
  },
  {
    id: 'mention-session',
    kind: 'session',
    label: '@session',
    detail: 'Reference a previous conversation',
    insertText: '@session:'
  }
]

export function detectComposerTrigger(text: string): { trigger: '@' | '/'; query: string } | null {
  const match = text.match(/(?:^|\s)([@/])([^\s]*)$/)
  if (!match) return null
  return {
    trigger: match[1] as '@' | '/',
    query: match[2].toLowerCase()
  }
}

export function filterSuggestions(trigger: '@' | '/', query: string): ComposerSuggestionItem[] {
  const source = trigger === '/' ? DEFAULT_SLASH_COMMANDS : DEFAULT_MENTION_ITEMS
  if (!query) return source
  return source.filter(
    (item) =>
      item.label.toLowerCase().includes(query) ||
      (item.detail && item.detail.toLowerCase().includes(query))
  )
}
