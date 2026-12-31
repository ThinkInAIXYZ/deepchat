export const SESSION_REFERENCE_DRAG_TYPE = 'application/x-deepchat-session'

export interface SessionReference {
  sessionId: string
  title: string
  projectDir: string | null
  tapeIncarnationId: string
}

export interface SessionReferenceCandidate {
  sessionId: string
  title: string
  projectDir: string | null
  agentId: string
  updatedAt: number
}

export interface ReadSessionInput {
  sessionId: string
  action: 'messages' | 'search' | 'message' | 'context'
  query?: string
  role?: 'user' | 'assistant'
  cursor?: string
  messageId?: string
  revision?: string
  offset?: number
  limit?: number
  before?: number
  after?: number
}

function isSessionReference(value: unknown): value is SessionReference {
  if (!value || typeof value !== 'object') return false
  const record = value as Record<string, unknown>
  return (
    typeof record.sessionId === 'string' &&
    record.sessionId.length >= 1 &&
    record.sessionId.length <= 256 &&
    typeof record.title === 'string' &&
    record.title.length <= 1024 &&
    (record.projectDir === null ||
      (typeof record.projectDir === 'string' && record.projectDir.length <= 4096)) &&
    typeof record.tapeIncarnationId === 'string' &&
    record.tapeIncarnationId.length >= 1 &&
    record.tapeIncarnationId.length <= 256
  )
}

export function getSessionReferenceText(inlineItems: unknown): string {
  if (!Array.isArray(inlineItems)) return ''
  return inlineItems
    .flatMap((item) => {
      if (!item || typeof item !== 'object' || (item as { type?: unknown }).type !== 'session') {
        return []
      }
      return isSessionReference(item) ? [`[Session: ${item.title} (${item.sessionId})]`] : []
    })
    .join('\n')
}
