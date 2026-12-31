import {
  type AttachmentPreparationSummary,
  type ChatMessageRecord,
  type EntityId,
  type SubmissionId,
  type SendMessageInput,
  type ToolInteractionResponse,
  type ToolInteractionResult,
  defineRouteContract,
  type
} from '../common'

export const chatSendMessageRoute = defineRouteContract({
  name: 'chat.sendMessage',
  input: type<{
    sessionId: EntityId
    content: string | SendMessageInput
    submissionId?: SubmissionId
  }>(),
  output: type<{
    accepted: boolean
    requestId: EntityId | null
    messageId: EntityId | null
    attachmentPreparation?: AttachmentPreparationSummary
  }>()
})

export const chatSteerActiveTurnRoute = defineRouteContract({
  name: 'chat.steerActiveTurn',
  input: type<{
    sessionId: EntityId
    content: string | SendMessageInput
    submissionId?: SubmissionId
  }>(),
  output: type<
    | {
        accepted: true
        message: ChatMessageRecord
        attachmentPreparation?: AttachmentPreparationSummary
      }
    | {
        accepted: false
        message: null
        attachmentPreparation?: AttachmentPreparationSummary
      }
  >()
})

export const chatCancelSubmissionRoute = defineRouteContract({
  name: 'chat.cancelSubmission',
  input: type<{ submissionId: SubmissionId }>(),
  output: type<{ cancelled: boolean }>()
})

export const chatStopStreamRoute = defineRouteContract({
  name: 'chat.stopStream',
  acceptsEmptyInput: true,
  input: type<{ sessionId?: EntityId; requestId?: EntityId }>(),
  output: type<{ stopped: boolean }>()
})

export const chatRespondToolInteractionRoute = defineRouteContract({
  name: 'chat.respondToolInteraction',
  input: type<{
    sessionId: EntityId
    messageId: EntityId
    toolCallId: EntityId
    response: ToolInteractionResponse
  }>(),
  output: type<{ accepted: true } & ToolInteractionResult>()
})

export const chatDismissToolInteractionRoute = defineRouteContract({
  name: 'chat.dismissToolInteraction',
  input: type<{
    sessionId: EntityId
    messageId: EntityId
    toolCallId: EntityId
  }>(),
  output: type<{ dismissed: boolean }>()
})
