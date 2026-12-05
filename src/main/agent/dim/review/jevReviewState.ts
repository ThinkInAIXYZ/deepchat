import type { ChatMessage } from '@shared/types/core/chat-message'
import { chatMessageContentToReviewText, truncateReviewText } from './reviewText'
import type { ToolPermissionReviewRequest } from './types'
import {
  JEV_REVIEW_MAX_CONTENT_CHARS,
  JEV_REVIEW_MAX_RECENT_MESSAGES
} from './jevPermissionQuestions'

const JEV_TOKEN_PIECES = /[A-Za-z]+|\d+|[^\sA-Za-z\d]/g

const JEV_TOKEN_BLOB_RUN_LENGTH = 24

export function estimateJevTokens(value: string): number {
  let tokens = 0

  for (const [piece] of value.matchAll(JEV_TOKEN_PIECES)) {
    const first = piece.charCodeAt(0)
    if (first >= 48 && first <= 57) tokens += piece.length / 2
    else if ((first >= 65 && first <= 90) || (first >= 97 && first <= 122)) {
      const wordRule = 1 + Math.floor((piece.length - 1) / 6)
      const blobRule = piece.length >= JEV_TOKEN_BLOB_RUN_LENGTH ? piece.length / 4 : 0
      tokens += Math.max(wordRule, blobRule)
    } else tokens += 0.9
  }

  return Math.ceil(tokens)
}

export const JEV_REVIEW_MAX_STATE_TOKENS = 20_000

type JevReviewStateShape = {
  label: string
  maxMessages: number
  messageChars: number
  toolArgsChars: number
  permissionChars: number | null
  permissionFieldChars: number
}

const JEV_REVIEW_STATE_SHAPES: readonly JevReviewStateShape[] = [
  {
    label: 'full',
    maxMessages: JEV_REVIEW_MAX_RECENT_MESSAGES,
    messageChars: JEV_REVIEW_MAX_CONTENT_CHARS,
    toolArgsChars: 4_000,
    permissionChars: null,
    permissionFieldChars: 2_000
  },
  {
    label: 'tight',
    maxMessages: JEV_REVIEW_MAX_RECENT_MESSAGES,
    messageChars: 800,
    toolArgsChars: 1_000,
    permissionChars: 1_000,
    permissionFieldChars: 1_000
  },
  {
    label: 'tighter',
    maxMessages: 4,
    messageChars: 400,
    toolArgsChars: 400,
    permissionChars: 300,
    permissionFieldChars: 400
  },
  {
    label: 'minimal',
    maxMessages: 2,
    messageChars: 200,
    toolArgsChars: 160,
    permissionChars: 120,
    permissionFieldChars: 200
  },
  {
    label: 'action-only',
    maxMessages: 1,
    messageChars: 120,
    toolArgsChars: 80,
    permissionChars: 60,
    permissionFieldChars: 100
  }
]

export const JEV_REVIEW_MAX_PERMISSION_PATHS = 20

function toReviewablePermission(
  permission: NonNullable<ToolPermissionReviewRequest['permission']>,
  maxFieldChars: number
): { permission: Record<string, unknown>; truncated: boolean } {
  const command = boundString(permission.command, maxFieldChars)
  const paths = permission.paths?.slice(0, JEV_REVIEW_MAX_PERMISSION_PATHS)
  const boundedPaths = paths?.map((entry) => boundString(entry, maxFieldChars).value)

  return {
    permission: {
      permissionType: permission.permissionType,
      command: command.value,
      shellProfile: permission.shellProfile,
      paths: boundedPaths,
      baseCommand: permission.commandInfo?.baseCommand
    },
    truncated:
      command.truncated ||
      (permission.paths?.length ?? 0) > JEV_REVIEW_MAX_PERMISSION_PATHS ||
      (paths?.some((entry) => boundString(entry, maxFieldChars).truncated) ?? false)
  }
}

function boundString(
  value: string | undefined,
  maxChars: number
): {
  value: string | undefined
  truncated: boolean
} {
  if (typeof value !== 'string') return { value, truncated: false }
  const bounded = truncateReviewText(value, maxChars, 'head-and-tail')
  return { value: bounded, truncated: bounded !== value }
}

function buildStateForShape(
  request: ToolPermissionReviewRequest,
  recentMessages: ChatMessage[],
  shape: JevReviewStateShape
): { state: Record<string, unknown>; actionTruncated: boolean } {
  const recentConversation = recentMessages.slice(-shape.maxMessages).map((message) => ({
    role: message.role,
    content: chatMessageContentToReviewText(message.content, shape.messageChars, 'head-and-tail'),
    calledTools: message.tool_calls?.map((toolCall) => toolCall.function.name)
  }))

  const reviewablePermission = request.permission
    ? toReviewablePermission(request.permission, shape.permissionFieldChars)
    : null

  const rawToolArgs = request.toolArgs ?? ''
  const boundedToolArgs = truncateReviewText(rawToolArgs, shape.toolArgsChars, 'head-and-tail')

  const permissionIsStringified = shape.permissionChars !== null
  const stringifiedPermission = reviewablePermission
    ? JSON.stringify(reviewablePermission.permission)
    : null
  const permission =
    shape.permissionChars === null || stringifiedPermission === null
      ? (reviewablePermission?.permission ?? null)
      : truncateReviewText(stringifiedPermission, shape.permissionChars, 'head-and-tail')

  const actionTruncated =
    boundedToolArgs !== rawToolArgs ||
    (reviewablePermission?.truncated ?? false) ||
    (permissionIsStringified &&
      stringifiedPermission !== null &&
      permission !== stringifiedPermission)

  return {
    state: {
      reviewTask: 'deepchat_judgment_tool_action',
      proposedAction: {
        toolName: request.toolName,
        toolArgs: boundedToolArgs,
        toolSource: request.toolSource,
        serverName: request.serverName,
        reason: request.reason,
        permission
      },
      recentConversation
    },
    actionTruncated
  }
}

export type FittedJevReviewState = {
  state: Record<string, unknown>
  estimatedTokens: number
  shape: string
  actionTruncated: boolean
}

export function fitJevReviewState(params: {
  request: ToolPermissionReviewRequest
  recentMessages: ChatMessage[]
  maxStateTokens?: number
}): FittedJevReviewState | null {
  const budget = params.maxStateTokens ?? JEV_REVIEW_MAX_STATE_TOKENS

  for (const shape of JEV_REVIEW_STATE_SHAPES) {
    const built = buildStateForShape(params.request, params.recentMessages, shape)
    const estimatedTokens = estimateJevTokens(JSON.stringify(built.state))

    if (estimatedTokens <= budget) {
      return {
        state: built.state,
        estimatedTokens,
        shape: shape.label,
        actionTruncated: built.actionTruncated
      }
    }
  }

  return null
}
