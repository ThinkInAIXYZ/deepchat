import type { UserMessageInlineItem } from '@shared/types/agent-interface'
import type { PromptListEntry } from '@shared/types/mcp'
import type { AcpSlashCommandItem } from '../../stores/modelCatalogStore'
import { tr } from '../../ui/i18n'

export type ComposerTriggerChar = '@' | '/' | '$'

export type ComposerChipKind =
  | 'file'
  | 'session'
  | 'command'
  | 'skill'
  | 'prompt'
  | 'tool'
  | 'mention'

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
  skillName?: string
  promptEntry?: PromptListEntry
  toolName?: string
  inlineItem?: UserMessageInlineItem
}

export const MAX_COMPOSER_SUGGESTIONS = 20
export const MAX_AT_FILE_SUGGESTIONS = 12
export const MAX_AT_SESSION_SUGGESTIONS = 8
export const MAX_DOLLAR_SKILL_SUGGESTIONS = 15

const SLASH_KIND_RANK: Record<ComposerChipKind, number> = {
  command: 0,
  skill: 1,
  prompt: 2,
  tool: 3,
  file: 4,
  session: 5,
  mention: 6
}

export function detectComposerTrigger(text: string): {
  trigger: ComposerTriggerChar
  query: string
} | null {
  const match = text.match(/(?:^|\s)([@/$])([^\s]*)$/)
  if (!match) return null
  return {
    trigger: match[1] as ComposerTriggerChar,
    query: match[2].toLowerCase()
  }
}

export function matchesSuggestionQuery(
  item: ComposerSuggestionItem,
  normalizedQuery: string
): boolean {
  if (!normalizedQuery) return true
  if (item.label.toLowerCase().includes(normalizedQuery)) return true
  const detail = item.detailKey ? tr(item.detailKey) : item.detail
  if (detail && detail.toLowerCase().includes(normalizedQuery)) return true
  return false
}

export function filterComposerSuggestions(
  items: ComposerSuggestionItem[],
  query: string,
  limit = MAX_COMPOSER_SUGGESTIONS
): ComposerSuggestionItem[] {
  const normalized = query.trim().toLowerCase()
  const filtered = normalized
    ? items.filter((item) => matchesSuggestionQuery(item, normalized))
    : items
  return filtered.slice(0, limit)
}

export interface BuildSlashSuggestionsOptions {
  query: string
  sessionId?: string | null
  isAcpSession?: boolean
  isGenerating?: boolean
  acpCommands?: AcpSlashCommandItem[]
  skills?: ComposerSuggestionItem[]
  prompts?: ComposerSuggestionItem[]
  tools?: ComposerSuggestionItem[]
  limit?: number
}

export function buildSlashSuggestions(
  options: BuildSlashSuggestionsOptions
): ComposerSuggestionItem[] {
  const commands: ComposerSuggestionItem[] = []
  if (
    Boolean(options.sessionId) &&
    options.isAcpSession !== true &&
    options.isGenerating !== true
  ) {
    commands.push({
      id: 'cmd-compact',
      kind: 'command',
      label: '/compact',
      detail: tr('chat.composer.commands.compact'),
      detailKey: 'chat.composer.commands.compact',
      insertText: '/compact',
      commandName: 'compact'
    })
  }

  for (const cmd of options.acpCommands ?? []) {
    const label = cmd.name.startsWith('/') ? cmd.name : `/${cmd.name}`
    const providedDetail = cmd.description || cmd.input?.hint
    commands.push({
      id: `acp-cmd-${cmd.name}`,
      kind: 'command',
      label,
      detail: providedDetail || tr('chat.composer.commands.acpFallback'),
      ...(providedDetail ? {} : { detailKey: 'chat.composer.commands.acpFallback' }),
      insertText: `${label} `,
      commandName: `acp:${cmd.name}`
    })
  }

  const combined: ComposerSuggestionItem[] = [
    ...commands,
    ...(options.skills ?? []),
    ...(options.prompts ?? []),
    ...(options.tools ?? [])
  ]

  combined.sort((a, b) => {
    const rankDiff = SLASH_KIND_RANK[a.kind] - SLASH_KIND_RANK[b.kind]
    if (rankDiff !== 0) return rankDiff
    return a.label.localeCompare(b.label)
  })

  return filterComposerSuggestions(
    combined,
    options.query,
    options.limit ?? MAX_COMPOSER_SUGGESTIONS
  )
}

function collectPromptSegments(value: unknown, segments: string[], visited: Set<object>): void {
  if (typeof value === 'string') {
    const trimmed = value.trim()
    if (trimmed) segments.push(trimmed)
    return
  }
  if (!value || typeof value !== 'object') return
  if (visited.has(value as object)) return
  visited.add(value as object)

  if (Array.isArray(value)) {
    for (const item of value) {
      collectPromptSegments(item, segments, visited)
    }
    return
  }

  const record = value as Record<string, unknown>
  if (Array.isArray(record.messages)) {
    for (const msg of record.messages) {
      if (msg && typeof msg === 'object') {
        collectPromptSegments((msg as Record<string, unknown>).content, segments, visited)
      }
    }
  }
  if ('content' in record) {
    collectPromptSegments(record.content, segments, visited)
  }
  if (typeof record.text === 'string') {
    const trimmed = record.text.trim()
    if (trimmed) segments.push(trimmed)
  }
}

export function flattenPromptResultToText(value: unknown): string {
  const segments: string[] = []
  collectPromptSegments(value, segments, new Set())
  const seen = new Set<string>()
  const unique: string[] = []
  for (const seg of segments) {
    if (seen.has(seg)) continue
    seen.add(seg)
    unique.push(seg)
  }
  return unique.join('\n\n').trim()
}

export function buildOfflinePreviewAtSuggestions(
  query: string,
  localSessions: Array<{ id: string; title: string; projectDir?: string | null }>
): ComposerSuggestionItem[] {
  const previewFiles: ComposerSuggestionItem[] = [
    {
      id: 'mention-workspace',
      kind: 'file',
      label: 'App.tsx',
      detail: 'workspace/App.tsx',
      insertText: '@workspace/App.tsx ',
      filePath: '/workspace/App.tsx',
      relativePath: 'workspace/App.tsx',
      inlineItem: {
        type: 'file-reference',
        offset: 0,
        filePath: '/workspace/App.tsx',
        relativePath: 'workspace/App.tsx'
      }
    },
    {
      id: 'preview-file-settings',
      kind: 'file',
      label: 'settings.ts',
      detail: 'src/settings.ts',
      insertText: '@src/settings.ts ',
      filePath: '/workspace/src/settings.ts',
      relativePath: 'src/settings.ts',
      inlineItem: {
        type: 'file-reference',
        offset: 0,
        filePath: '/workspace/src/settings.ts',
        relativePath: 'src/settings.ts'
      }
    }
  ]

  const sessionItems: ComposerSuggestionItem[] =
    localSessions.length > 0
      ? localSessions.slice(0, MAX_AT_SESSION_SUGGESTIONS).map((s) => ({
          id: `session-ref-${s.id}`,
          kind: 'session' as const,
          label: s.title,
          detail: s.projectDir ? s.projectDir.split(/[/\\]/).pop() : 'DeepChat',
          insertText: `@${s.title} `,
          sessionId: s.id
        }))
      : [
          {
            id: 'preview-session-sample',
            kind: 'session',
            label: 'Sample session',
            detail: 'DeepChat',
            insertText: '@Sample session ',
            sessionId: 'preview-session-sample'
          }
        ]

  const matchedFiles = filterComposerSuggestions(previewFiles, query, MAX_AT_FILE_SUGGESTIONS)
  const matchedSessions = filterComposerSuggestions(sessionItems, query, MAX_AT_SESSION_SUGGESTIONS)
  return [...matchedFiles, ...matchedSessions].slice(0, MAX_COMPOSER_SUGGESTIONS)
}

export function buildOfflinePreviewSkillSuggestions(query: string): ComposerSuggestionItem[] {
  const previewSkills: ComposerSuggestionItem[] = [
    {
      id: 'skill-ref-code-review',
      kind: 'skill',
      label: 'code-review',
      detail: 'Review code changes for defects and style',
      insertText: '',
      skillName: 'code-review',
      inlineItem: {
        type: 'skill',
        offset: 0,
        skillName: 'code-review'
      }
    },
    {
      id: 'skill-ref-summarize',
      kind: 'skill',
      label: 'summarize',
      detail: 'Summarize files and conversation context',
      insertText: '',
      skillName: 'summarize',
      inlineItem: {
        type: 'skill',
        offset: 0,
        skillName: 'summarize'
      }
    }
  ]
  return filterComposerSuggestions(previewSkills, query, MAX_DOLLAR_SKILL_SUGGESTIONS)
}
