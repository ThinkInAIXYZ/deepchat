import { createHash } from 'node:crypto'
import type {
  AssistantMessageBlock,
  QuestionOption,
  ToolInteractionResponse
} from '@shared/types/agent-interface'
import { projectPendingInteraction } from '@shared/chat/pendingInteraction'
import { dimQuestions, type DimQuestion, type DimQuestionAnswer } from '@shared/dimQuestions'
import type {
  RemotePendingInteraction,
  RemotePendingInteractionPermission,
  RemotePermissionCommandInfo
} from '../types'
import { CommandShellProfileSchema } from '@shared/commandShell'

export function permissionReplyCode(interaction: RemotePendingInteraction): string {
  const { messageId, toolCallId, toolName, toolArgs, permission } = interaction
  return createHash('sha256')
    .update(JSON.stringify([messageId, toolCallId, toolName, toolArgs, permission]))
    .digest('hex')
    .slice(0, 10)
    .toUpperCase()
}

export function permissionReplyHint(interaction: RemotePendingInteraction): string {
  const code = permissionReplyCode(interaction)
  return `Reply with ALLOW ${code} or DENY ${code}.`
}

export function parsePermissionReply(text: string, interaction: RemotePendingInteraction) {
  const match = /^(allow|deny)\s+([a-f0-9]{10})$/i.exec(text.trim())
  if (!match || match[2].toUpperCase() !== permissionReplyCode(interaction)) return null
  return { kind: 'permission' as const, granted: match[1].toLowerCase() === 'allow' }
}

export const questionBatchReplyHint = (batch: DimQuestion[]): string => {
  const customCount = batch.filter((question) => question.allowCustom).length
  const line =
    customCount === 0
      ? 'an option number or a label'
      : customCount === batch.length
        ? 'an option number, a label or your own answer'
        : 'an option number, a label or, unless the question says options only, your own answer'
  return `Reply with one line per question, in order. A line can be ${line}.`
}

const parseQuestionBatch = (raw: unknown): DimQuestion[] | null => {
  if (typeof raw !== 'string') return null
  try {
    const questions = dimQuestions(JSON.parse(raw))
    return questions.length > 1 ? questions : null
  } catch {
    return null
  }
}

const formatQuestionBatch = (batch: DimQuestion[]): string =>
  batch
    .map((question, index) =>
      [
        `Question ${index + 1}: ${question.question.trim()}`,
        ...question.options.map((option, optionIndex) =>
          option.description?.trim()
            ? `${optionIndex + 1}. ${option.label} - ${option.description.trim()}`
            : `${optionIndex + 1}. ${option.label}`
        ),
        ...(question.multiSelect ? ['(Pick one or more, for example: 1, 2)'] : []),
        ...(question.allowCustom ? [] : ['(Options only)'])
      ].join('\n')
    )
    .join('\n\n')

/** Labels that a reply names. An exact label wins over labels that differ only in case. */
const matchLabels = (line: string, options: QuestionOption[]): string[] => {
  const labels = options.map((option) => option.label)
  const exact = labels.find((label) => label.trim() === line)
  if (exact !== undefined) return [exact]
  return labels.filter(
    (label) => label.trim().localeCompare(line, undefined, { sensitivity: 'accent' }) === 0
  )
}

const parseQuestionLine = (line: string, question: DimQuestion): DimQuestionAnswer | null => {
  const { id: questionId, options } = question
  // The chat shows the options with numbers, so a number comes before a label that is a number.
  if (/^\d+$/.test(line) || (question.multiSelect && /^\d+(\s*[,，、]\s*\d+)+$/.test(line))) {
    const picked = line
      .split(/[,，、]/)
      .map((part) => options[Number.parseInt(part, 10) - 1]?.label)
    if (picked.every((item) => item !== undefined)) {
      return { questionId, selected: [...new Set(picked)] }
    }
  }

  const labels = matchLabels(line, options)
  if (labels.length > 1) return null
  if (labels.length === 1) return { questionId, selected: labels }

  return question.allowCustom ? { questionId, selected: [], custom: line } : null
}

const splitQuestionBatchReply = (text: string): string[] =>
  text
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter(Boolean)

/** The agent takes the answers together, so a reply that does not cover every question is dropped. */
export function parseQuestionBatchReply(
  text: string,
  batch: DimQuestion[]
): ToolInteractionResponse | null {
  const lines = splitQuestionBatchReply(text)
  if (lines.length !== batch.length) return null

  const answers: DimQuestionAnswer[] = []
  for (const [index, question] of batch.entries()) {
    const answer = parseQuestionLine(lines[index], question)
    if (!answer) return null
    answers.push(answer)
  }
  return {
    kind: 'question_option',
    optionLabel: answers.map((answer) => answer.custom ?? answer.selected.join(', ')).join(' / '),
    answers
  }
}

/** Tells the user why a reply to a batch was not taken. */
export function questionBatchRetryHint(text: string, batch: DimQuestion[]): string {
  const lines = splitQuestionBatchReply(text)
  const ambiguous =
    lines.length === batch.length
      ? lines.flatMap((line, index) =>
          !parseQuestionLine(line, batch[index]) &&
          matchLabels(line, batch[index].options).length > 1
            ? [
                `"${line}" fits more than one option of question ${index + 1}. Use its number instead.`
              ]
            : []
        )
      : []
  return [...ambiguous, questionBatchReplyHint(batch)].join('\n')
}

type RemotePendingInteractionWithOrder = RemotePendingInteraction & {
  messageOrderSeq: number
}

const isPermissionType = (
  value: unknown
): value is RemotePendingInteractionPermission['permissionType'] =>
  value === 'read' || value === 'write' || value === 'all' || value === 'command'

const parseQuestionOption = (value: unknown): QuestionOption | null => {
  if (!value || typeof value !== 'object') {
    return null
  }

  const candidate = value as { label?: unknown; description?: unknown }
  if (typeof candidate.label !== 'string') {
    return null
  }

  const label = candidate.label.trim()
  if (!label) {
    return null
  }

  if (typeof candidate.description === 'string' && candidate.description.trim()) {
    return {
      label,
      description: candidate.description.trim()
    }
  }

  return { label }
}

export const parseQuestionOptions = (raw: unknown): QuestionOption[] => {
  if (Array.isArray(raw)) {
    return raw
      .map((item) => parseQuestionOption(item))
      .filter((item): item is QuestionOption => Boolean(item))
  }

  if (typeof raw === 'string' && raw.trim()) {
    try {
      const parsed = JSON.parse(raw) as unknown
      if (Array.isArray(parsed)) {
        return parsed
          .map((item) => parseQuestionOption(item))
          .filter((item): item is QuestionOption => Boolean(item))
      }
    } catch {
      return []
    }
  }

  return []
}

const parseCommandInfo = (raw: unknown): RemotePermissionCommandInfo | undefined => {
  const candidate =
    typeof raw === 'string' && raw.trim()
      ? (() => {
          try {
            return JSON.parse(raw) as unknown
          } catch {
            return null
          }
        })()
      : raw

  if (!candidate || typeof candidate !== 'object' || Array.isArray(candidate)) {
    return undefined
  }

  const value = candidate as Record<string, unknown>
  if (typeof value.command !== 'string' || !value.command.trim()) {
    return undefined
  }

  const riskLevel =
    value.riskLevel === 'low' ||
    value.riskLevel === 'medium' ||
    value.riskLevel === 'high' ||
    value.riskLevel === 'critical'
      ? value.riskLevel
      : 'medium'

  return {
    command: value.command.trim(),
    riskLevel,
    suggestion: typeof value.suggestion === 'string' ? value.suggestion.trim() : '',
    ...(typeof value.signature === 'string' && value.signature.trim()
      ? { signature: value.signature.trim() }
      : {}),
    ...(typeof value.baseCommand === 'string' && value.baseCommand.trim()
      ? { baseCommand: value.baseCommand.trim() }
      : {})
  }
}

export const parsePermissionPayload = (
  block: AssistantMessageBlock
): RemotePendingInteractionPermission | undefined => {
  const rawPayload = block.extra?.permissionRequest
  if (typeof rawPayload === 'string' && rawPayload.trim()) {
    try {
      const parsed = JSON.parse(rawPayload) as Record<string, unknown>
      if (parsed && typeof parsed === 'object' && !Array.isArray(parsed)) {
        const commandInfo = parseCommandInfo(parsed.commandInfo)
        return {
          permissionType: isPermissionType(parsed.permissionType) ? parsed.permissionType : 'write',
          description:
            typeof parsed.description === 'string' && parsed.description.trim()
              ? parsed.description
              : typeof block.content === 'string'
                ? block.content
                : '',
          ...(typeof parsed.toolName === 'string' && parsed.toolName.trim()
            ? { toolName: parsed.toolName.trim() }
            : {}),
          ...(typeof parsed.serverName === 'string' && parsed.serverName.trim()
            ? { serverName: parsed.serverName.trim() }
            : {}),
          ...(typeof parsed.providerId === 'string' && parsed.providerId.trim()
            ? { providerId: parsed.providerId.trim() }
            : {}),
          ...(typeof parsed.requestId === 'string' && parsed.requestId.trim()
            ? { requestId: parsed.requestId.trim() }
            : {}),
          ...(parsed.rememberable === false ? { rememberable: false } : { rememberable: true }),
          ...(typeof parsed.command === 'string' && parsed.command.trim()
            ? { command: parsed.command }
            : {}),
          ...(typeof parsed.commandSignature === 'string' && parsed.commandSignature.trim()
            ? { commandSignature: parsed.commandSignature.trim() }
            : {}),
          ...(CommandShellProfileSchema.safeParse(parsed.shellProfile).success
            ? {
                shellProfile: CommandShellProfileSchema.parse(parsed.shellProfile)
              }
            : {}),
          ...(Array.isArray(parsed.paths)
            ? {
                paths: parsed.paths.filter(
                  (item): item is string => typeof item === 'string' && item.trim().length > 0
                )
              }
            : {}),
          ...(commandInfo ? { commandInfo } : {})
        }
      }
    } catch {}
  }

  const permissionType = block.extra?.permissionType
  const commandInfo = parseCommandInfo(block.extra?.commandInfo)
  return {
    permissionType: isPermissionType(permissionType) ? permissionType : 'write',
    description: typeof block.content === 'string' ? block.content : '',
    ...(typeof block.extra?.toolName === 'string' && block.extra.toolName.trim()
      ? { toolName: block.extra.toolName.trim() }
      : block.tool_call?.name
        ? { toolName: block.tool_call.name }
        : {}),
    ...(typeof block.extra?.serverName === 'string' && block.extra.serverName.trim()
      ? { serverName: block.extra.serverName.trim() }
      : block.tool_call?.server_name
        ? { serverName: block.tool_call.server_name }
        : {}),
    ...(typeof block.extra?.providerId === 'string' && block.extra.providerId.trim()
      ? { providerId: block.extra.providerId.trim() }
      : {}),
    ...(typeof block.extra?.permissionRequestId === 'string' &&
    block.extra.permissionRequestId.trim()
      ? { requestId: block.extra.permissionRequestId.trim() }
      : {}),
    ...(block.extra?.rememberable === false ? { rememberable: false } : { rememberable: true }),
    ...(commandInfo ? { commandInfo } : {})
  }
}

export const collectPendingInteraction = (
  messageId: string,
  messageOrderSeq: number,
  blocks: AssistantMessageBlock[]
): RemotePendingInteractionWithOrder | null => {
  for (const block of blocks) {
    const pending = projectPendingInteraction(block)
    if (!pending) continue
    const { actionType, ...identity } = pending

    const base = {
      messageId,
      messageOrderSeq,
      ...identity,
      ...(block.tool_call?.server_name ? { serverName: block.tool_call.server_name } : {}),
      ...(block.tool_call?.server_icons ? { serverIcons: block.tool_call.server_icons } : {}),
      ...(block.tool_call?.server_description
        ? { serverDescription: block.tool_call.server_description }
        : {})
    }

    if (actionType === 'question_request') {
      const batch = parseQuestionBatch(block.extra?.dimQuestions)
      if (batch) {
        return {
          ...base,
          type: 'question',
          question: {
            question: formatQuestionBatch(batch),
            options: [],
            custom: true,
            multiple: true,
            batch
          }
        }
      }

      return {
        ...base,
        type: 'question',
        question: {
          header: typeof block.extra?.questionHeader === 'string' ? block.extra.questionHeader : '',
          question:
            typeof block.extra?.questionText === 'string'
              ? block.extra.questionText
              : block.content || '',
          options: parseQuestionOptions(block.extra?.questionOptions),
          custom: block.extra?.questionCustom !== false,
          multiple: Boolean(block.extra?.questionMultiple)
        }
      }
    }

    return {
      ...base,
      type: 'permission',
      permission: parsePermissionPayload(block)
    }
  }

  return null
}
