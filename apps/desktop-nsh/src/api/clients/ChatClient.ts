import type { DeepchatBridge } from '@shared/contracts/bridge'
import * as events from '@shared/contracts/events/chat.events'
import * as routes from '@shared/contracts/routes/chat.routes'
import type { DeepchatEventPayload } from '@shared/contracts/events'
import type { DeepchatRouteInput } from '@shared/contracts/routes'

import type { SendMessageInput, ToolInteractionResponse } from '@shared/types/agent-interface'
import { getDeepchatBridge } from './core'

export function createChatClient(bridge: DeepchatBridge = getDeepchatBridge()) {
  async function sendMessage(
    sessionId: string,
    content: string | SendMessageInput,
    options?: { submissionId?: string }
  ) {
    return await bridge.invoke(routes.chatSendMessageRoute.name, {
      sessionId,
      content,
      ...(options?.submissionId ? { submissionId: options.submissionId } : {})
    })
  }

  async function steerActiveTurn(
    sessionId: string,
    content: string | SendMessageInput,
    options?: { submissionId?: string }
  ) {
    return await bridge.invoke(routes.chatSteerActiveTurnRoute.name, {
      sessionId,
      content,
      ...(options?.submissionId ? { submissionId: options.submissionId } : {})
    })
  }

  async function cancelSubmission(submissionId: string) {
    return await bridge.invoke(routes.chatCancelSubmissionRoute.name, { submissionId })
  }

  async function stopStream(input: { sessionId?: string; requestId?: string }) {
    return await bridge.invoke(routes.chatStopStreamRoute.name, input)
  }

  async function respondToolInteraction(input: {
    sessionId: string
    messageId: string
    toolCallId: string
    response: ToolInteractionResponse
  }) {
    return await bridge.invoke(routes.chatRespondToolInteractionRoute.name, input)
  }

  async function dismissToolInteraction(input: {
    sessionId: string
    messageId: string
    toolCallId: string
  }) {
    return await bridge.invoke(
      routes.chatDismissToolInteractionRoute.name,
      input as DeepchatRouteInput<typeof routes.chatDismissToolInteractionRoute.name>
    )
  }

  function onStreamUpdated(
    listener: (payload: DeepchatEventPayload<'chat.stream.updated'>) => void
  ) {
    return bridge.on(events.chatStreamUpdatedEvent.name, listener)
  }

  function onStreamCompleted(
    listener: (payload: DeepchatEventPayload<'chat.stream.completed'>) => void
  ) {
    return bridge.on(events.chatStreamCompletedEvent.name, listener)
  }

  function onStreamFailed(listener: (payload: DeepchatEventPayload<'chat.stream.failed'>) => void) {
    return bridge.on(events.chatStreamFailedEvent.name, listener)
  }

  function onStreamActivity(
    listener: (payload: DeepchatEventPayload<'chat.stream.activity'>) => void
  ) {
    return bridge.on(events.chatStreamActivityEvent.name, listener)
  }

  return {
    sendMessage,
    steerActiveTurn,
    cancelSubmission,
    stopStream,
    respondToolInteraction,
    dismissToolInteraction,
    onStreamUpdated,
    onStreamCompleted,
    onStreamFailed,
    onStreamActivity
  }
}

export type ChatClient = ReturnType<typeof createChatClient>
