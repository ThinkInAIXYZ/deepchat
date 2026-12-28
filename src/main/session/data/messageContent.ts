import type {
  AssistantMessageBlock,
  MessageFile,
  MessageMetadata,
  UserMessageContent
} from '@shared/types/agent-interface'
import {
  normalizeAttachmentRepresentationPreference,
  normalizeAttachmentResolvedRepresentation,
  normalizePdfEmbeddedTextCoverage
} from '@shared/utils/attachmentRepresentation'
import type { DeepChatAssistantBlockRow } from './tables/deepchatAssistantBlocks'
import type { DeepChatUserMessageFileRow } from './tables/deepchatUserMessageFiles'

function isPlainObject(value: unknown): value is Record<string, unknown> {
  return Boolean(value) && typeof value === 'object' && !Array.isArray(value)
}

function isNullableString(value: unknown): value is string | null | undefined {
  return value === undefined || value === null || typeof value === 'string'
}

function parseJsonObject<T extends object>(raw: string | null | undefined, fallback: T): T {
  if (!raw) {
    return fallback
  }

  try {
    const parsed = JSON.parse(raw) as unknown
    return isPlainObject(parsed) ? (parsed as T) : fallback
  } catch {
    return fallback
  }
}

function normalizeActiveSkills(activeSkills?: string[]): string[] {
  if (!Array.isArray(activeSkills)) {
    return []
  }

  return Array.from(
    new Set(
      activeSkills
        .filter((item): item is string => typeof item === 'string')
        .map((item) => item.trim())
        .filter(Boolean)
    )
  )
}

export function parseUserContent(rawContent: string): UserMessageContent | null {
  try {
    const parsed = JSON.parse(rawContent) as Partial<UserMessageContent>
    if (!parsed || typeof parsed !== 'object') {
      return null
    }

    return {
      text: typeof parsed.text === 'string' ? parsed.text : '',
      files: Array.isArray(parsed.files) ? (parsed.files.filter(Boolean) as MessageFile[]) : [],
      links: Array.isArray(parsed.links)
        ? parsed.links.filter((item): item is string => typeof item === 'string')
        : [],
      search: parsed.search === true,
      think: parsed.think === true,
      activeSkills: normalizeActiveSkills(parsed.activeSkills),
      inlineItems: Array.isArray(parsed.inlineItems) ? parsed.inlineItems : []
    }
  } catch {
    return null
  }
}

const blockTypes = new Set<string>([
  'content',
  'search',
  'reasoning_content',
  'plan',
  'error',
  'tool_call',
  'action',
  'image'
] satisfies AssistantMessageBlock['type'][])
const blockStatuses = new Set<string>([
  'pending',
  'success',
  'error',
  'loading',
  'granted',
  'denied'
] satisfies AssistantMessageBlock['status'][])

function isPersistableAssistantBlock(value: unknown): value is AssistantMessageBlock {
  if (!isPlainObject(value)) {
    return false
  }

  if (
    typeof value.type !== 'string' ||
    !blockTypes.has(value.type) ||
    typeof value.status !== 'string' ||
    !blockStatuses.has(value.status)
  ) {
    return false
  }

  if (
    !isNullableString(value.id) ||
    !isNullableString(value.content) ||
    !isNullableString(value.action_type)
  ) {
    return false
  }

  if (
    value.timestamp !== undefined &&
    (typeof value.timestamp !== 'number' || !Number.isFinite(value.timestamp))
  ) {
    return false
  }

  if (value.extra !== undefined && value.extra !== null && !isPlainObject(value.extra)) {
    return false
  }

  if (value.tool_call !== undefined && value.tool_call !== null) {
    if (
      !isPlainObject(value.tool_call) ||
      !isNullableString(value.tool_call.id) ||
      !isNullableString(value.tool_call.name) ||
      !isNullableString(value.tool_call.params) ||
      !isNullableString(value.tool_call.response)
    ) {
      return false
    }
  }

  if (value.image_data !== undefined && value.image_data !== null) {
    if (
      !isPlainObject(value.image_data) ||
      !isNullableString(value.image_data.mimeType) ||
      !isNullableString(value.image_data.data)
    ) {
      return false
    }
  }

  return true
}

function parseRawAssistantBlockArray(rawContent: string): unknown[] | null {
  try {
    const parsed = JSON.parse(rawContent) as unknown
    return Array.isArray(parsed) ? parsed : null
  } catch {
    return null
  }
}

export function tryParseAssistantBlocks(rawContent: string): AssistantMessageBlock[] | null {
  const parsed = parseRawAssistantBlockArray(rawContent)
  if (!parsed || !parsed.every(isPersistableAssistantBlock)) {
    return null
  }
  return parsed
}

export function parseAssistantBlocks(rawContent: string): AssistantMessageBlock[] {
  const parsed = parseRawAssistantBlockArray(rawContent)
  return parsed ? parsed.filter(isPersistableAssistantBlock) : []
}

interface UserMessageFileRowInput {
  name?: string
  path: string
  mimeType?: string
  size?: number
  metadataJson?: string | null
}

type StoredUserMessageFile = Pick<
  DeepChatUserMessageFileRow,
  'name' | 'path' | 'mime_type' | 'size' | 'metadata_json'
>

export function toUserMessageFileRowInput(file: MessageFile): UserMessageFileRowInput {
  return {
    name: file.name,
    path: file.path,
    mimeType: file.mimeType ?? file.type,
    size: file.size,
    metadataJson: JSON.stringify({
      type: file.type,
      content: file.content,
      token: file.token,
      thumbnail: file.thumbnail,
      metadata: file.metadata,
      requestedRepresentation: normalizeAttachmentRepresentationPreference(
        file.requestedRepresentation
      ),
      pdfTextCoverage: normalizePdfEmbeddedTextCoverage(file.pdfTextCoverage),
      resolvedRepresentation: normalizeAttachmentResolvedRepresentation(file.resolvedRepresentation)
    })
  }
}

export function toMessageFile(row: StoredUserMessageFile): MessageFile {
  const extra = parseJsonObject<Record<string, unknown>>(row.metadata_json, {})
  return {
    name: row.name ?? '',
    path: row.path,
    type: typeof extra.type === 'string' ? extra.type : (row.mime_type ?? undefined),
    size: row.size ?? undefined,
    content: typeof extra.content === 'string' ? extra.content : undefined,
    mimeType: row.mime_type ?? undefined,
    token: typeof extra.token === 'number' ? extra.token : undefined,
    thumbnail: typeof extra.thumbnail === 'string' ? extra.thumbnail : undefined,
    requestedRepresentation: normalizeAttachmentRepresentationPreference(
      extra.requestedRepresentation
    ),
    pdfTextCoverage: normalizePdfEmbeddedTextCoverage(extra.pdfTextCoverage),
    resolvedRepresentation: normalizeAttachmentResolvedRepresentation(extra.resolvedRepresentation),
    metadata:
      extra.metadata && typeof extra.metadata === 'object' && !Array.isArray(extra.metadata)
        ? (extra.metadata as MessageFile['metadata'])
        : undefined
  }
}

function toStoredUserMessageFile(input: UserMessageFileRowInput): StoredUserMessageFile {
  return {
    name: input.name ?? null,
    path: input.path,
    mime_type: input.mimeType ?? null,
    size: input.size ?? null,
    metadata_json: input.metadataJson ?? null
  }
}

interface AssembledUserContentInput {
  text: string
  files: MessageFile[]
  links: string[]
  search: boolean
  think: boolean
  activeSkills: string[]
  inlineItems: NonNullable<UserMessageContent['inlineItems']>
}

export function assembleUserContent(input: AssembledUserContentInput): string {
  return JSON.stringify({
    text: input.text,
    files: input.files,
    links: input.links,
    search: input.search,
    think: input.think,
    ...(input.activeSkills.length > 0 ? { activeSkills: input.activeSkills } : {}),
    ...(input.inlineItems.length > 0 ? { inlineItems: input.inlineItems } : {})
  } satisfies UserMessageContent)
}

export type PersistedBlockExtra = {
  id?: string
  timestamp?: number
  imageData?: string
  extra?: AssistantMessageBlock['extra']
  toolCallExtra?: Omit<
    NonNullable<AssistantMessageBlock['tool_call']>,
    'id' | 'name' | 'params' | 'response'
  >
  reasoningTime?: number
}

type AssistantBlockRowInput = Omit<DeepChatAssistantBlockRow, 'message_id' | 'block_index'>

function buildPersistedExtra(block: AssistantMessageBlock): PersistedBlockExtra {
  return {
    id: block.id,
    timestamp: block.timestamp,
    imageData: block.image_data?.data,
    extra: block.extra,
    toolCallExtra: block.tool_call
      ? {
          imagePreviews: block.tool_call.imagePreviews,
          server_name: block.tool_call.server_name,
          server_icons: block.tool_call.server_icons,
          server_description: block.tool_call.server_description,
          mcpResult: block.tool_call.mcpResult,
          htmlRender: block.tool_call.htmlRender
        }
      : undefined,
    reasoningTime: typeof block.reasoning_time === 'number' ? block.reasoning_time : undefined
  }
}

export function toAssistantBlockRowInput(
  block: AssistantMessageBlock,
  updatedAt: number
): AssistantBlockRowInput {
  const reasoningRange =
    block.reasoning_time &&
    typeof block.reasoning_time === 'object' &&
    typeof block.reasoning_time.start === 'number' &&
    typeof block.reasoning_time.end === 'number'
      ? block.reasoning_time
      : null

  return {
    block_type: block.type,
    status: block.status,
    text_content: block.content ?? null,
    tool_call_id: block.tool_call?.id ?? null,
    tool_name: block.tool_call?.name ?? null,
    tool_params: block.tool_call?.params ?? null,
    tool_response: block.tool_call?.response ?? null,
    action_type: block.action_type ?? null,
    image_mime_type: block.image_data?.mimeType ?? null,
    reasoning_start_at: reasoningRange?.start ?? null,
    reasoning_end_at: reasoningRange?.end ?? null,
    extra_json: JSON.stringify(buildPersistedExtra(block)),
    updated_at: updatedAt
  }
}

function normalizePersistedActionType(
  actionType: string | null
): AssistantMessageBlock['action_type'] | undefined {
  if (
    actionType === 'tool_call_permission' ||
    actionType === 'question_request' ||
    actionType === 'rate_limit'
  ) {
    return actionType
  }

  return undefined
}

export function toAssistantBlock(row: AssistantBlockRowInput): AssistantMessageBlock {
  const extra = parseJsonObject<PersistedBlockExtra>(row.extra_json, {})
  const toolCallExtra = isPlainObject(extra.toolCallExtra)
    ? (extra.toolCallExtra as PersistedBlockExtra['toolCallExtra'])
    : undefined

  const toolCall =
    row.tool_call_id || row.tool_name || row.tool_params || row.tool_response || toolCallExtra
      ? {
          ...toolCallExtra,
          id: row.tool_call_id ?? undefined,
          name: row.tool_name ?? undefined,
          params: row.tool_params ?? undefined,
          response: row.tool_response ?? undefined
        }
      : undefined

  const reasoningTime =
    typeof extra.reasoningTime === 'number'
      ? extra.reasoningTime
      : row.reasoning_start_at !== null && row.reasoning_end_at !== null
        ? {
            start: row.reasoning_start_at,
            end: row.reasoning_end_at
          }
        : undefined

  const imageData = typeof extra.imageData === 'string' ? extra.imageData.trim() : undefined
  const actionType = normalizePersistedActionType(row.action_type)

  return {
    id: typeof extra.id === 'string' ? extra.id : undefined,
    type: row.block_type as AssistantMessageBlock['type'],
    content: row.text_content ?? undefined,
    status: row.status as AssistantMessageBlock['status'],
    timestamp:
      typeof extra.timestamp === 'number' && Number.isFinite(extra.timestamp)
        ? extra.timestamp
        : row.updated_at,
    reasoning_time: reasoningTime,
    image_data:
      imageData && row.image_mime_type
        ? {
            data: imageData,
            mimeType: row.image_mime_type
          }
        : undefined,
    tool_call: toolCall as AssistantMessageBlock['tool_call'],
    extra: isPlainObject(extra.extra) ? (extra.extra as AssistantMessageBlock['extra']) : undefined,
    ...(actionType ? { action_type: actionType } : {})
  }
}

export function canonicalizeMessageContent(
  role: 'user' | 'assistant',
  rawContent: string,
  updatedAt: number
): string {
  if (role === 'user') {
    const parsed = parseUserContent(rawContent)
    if (!parsed) {
      return rawContent
    }
    return assembleUserContent({
      text: parsed.text,
      files: parsed.files.map((file) =>
        toMessageFile(toStoredUserMessageFile(toUserMessageFileRowInput(file)))
      ),
      links: parsed.links,
      search: parsed.search === true,
      think: parsed.think === true,
      activeSkills: parsed.activeSkills ?? [],
      inlineItems: parsed.inlineItems ?? []
    })
  }

  const blocks = parseAssistantBlocks(rawContent)
  if (blocks.length === 0) {
    return rawContent
  }
  return JSON.stringify(
    blocks.map((block) => toAssistantBlock(toAssistantBlockRowInput(block, updatedAt)))
  )
}

function shouldConvertPendingBlockToError(
  status: AssistantMessageBlock['status']
): status is 'pending' | 'loading' {
  return status === 'pending' || status === 'loading'
}

export function buildTerminalErrorBlocks(
  blocks: AssistantMessageBlock[],
  errorMessage: string
): AssistantMessageBlock[] {
  const normalizedBlocks: AssistantMessageBlock[] = Array.isArray(blocks)
    ? blocks.map(
        (block): AssistantMessageBlock =>
          shouldConvertPendingBlockToError(block.status)
            ? { ...block, status: 'error' as const }
            : block
      )
    : []

  const lastBlock = normalizedBlocks[normalizedBlocks.length - 1]
  if (lastBlock?.type === 'error' && lastBlock.content === errorMessage) {
    return normalizedBlocks
  }

  normalizedBlocks.push({
    type: 'error',
    content: errorMessage,
    status: 'error',
    timestamp: Date.now()
  })

  return normalizedBlocks
}

export function parseMessageMetadata(raw: string | MessageMetadata): MessageMetadata {
  if (typeof raw !== 'string') {
    return raw ?? {}
  }

  try {
    const parsed = JSON.parse(raw) as unknown
    return isPlainObject(parsed) ? (parsed as MessageMetadata) : {}
  } catch {
    return {}
  }
}
