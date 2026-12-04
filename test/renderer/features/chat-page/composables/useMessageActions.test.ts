import { computed, effectScope, ref } from 'vue'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { useMessageActions } from '@/features/chat-page/composables/useMessageActions'

function createHarness(providerId = 'acp') {
  const sessionId = ref('s1')
  const isReadOnly = ref(false)
  const isGenerating = ref(false)
  const isBlocking = ref(false)
  const messageCache = new Map<string, any>()
  const messages: any[] = []
  const messageStore = {
    clearStreamingState: vi.fn(),
    messageCache,
    messages,
    messageIds: [] as string[],
    truncateMessagesFromOrderSeq: vi.fn()
  }
  const sessionStore = {
    activeSession: { providerId },
    fetchSessions: vi.fn(),
    selectSession: vi.fn()
  }
  const sessionClient = {
    retryMessage: vi.fn().mockResolvedValue(undefined),
    deleteMessage: vi.fn().mockResolvedValue(undefined),
    editUserMessage: vi.fn().mockResolvedValue(undefined),
    forkSession: vi.fn().mockResolvedValue({ id: 'forked' })
  }
  const chatClient = {
    sendMessage: vi.fn().mockResolvedValue({ accepted: true })
  }
  const loadMessagesForSession = vi.fn().mockResolvedValue({ id: 'loaded' })
  const applyRestoredSessionSummary = vi.fn()
  const restoreRequestId = ref(0)
  const canWriteSessionView = vi.fn(
    (id: string, requestId: number) =>
      id === sessionId.value && requestId === restoreRequestId.value
  )
  const openModelPicker = vi.fn()
  const notify = vi.fn()
  const t = vi.fn((key: string) => key)
  const scope = effectScope()
  let actions!: ReturnType<typeof useMessageActions>

  scope.run(() => {
    actions = useMessageActions({
      sessionId: () => sessionId.value,
      isReadOnlySession: computed(() => isReadOnly.value),
      isGenerating: computed(() => isGenerating.value),
      hasBlockingInteraction: () => isBlocking.value,
      messageStore: messageStore as any,
      sessionStore: sessionStore as any,
      selectSession: sessionStore.selectSession,
      sessionClient,
      chatClient,
      loadMessagesForSession,
      applyRestoredSessionSummary,
      currentRestoreRequestId: () => restoreRequestId.value,
      canWriteSessionView,
      openModelPicker,
      notify,
      t
    })
  })

  return {
    actions,
    sessionId,
    isReadOnly,
    isGenerating,
    isBlocking,
    messageStore,
    sessionStore,
    sessionClient,
    chatClient,
    loadMessagesForSession,
    applyRestoredSessionSummary,
    restoreRequestId,
    canWriteSessionView,
    openModelPicker,
    notify,
    t,
    stop: () => scope.stop()
  }
}

describe('useMessageActions', () => {
  beforeEach(() => {
    vi.clearAllMocks()
  })

  it('retries only an actionable message and refreshes after a retry failure', async () => {
    const harness = createHarness()

    await harness.actions.onMessageRetry('message-1')

    expect(harness.messageStore.clearStreamingState).toHaveBeenCalledTimes(1)
    expect(harness.sessionClient.retryMessage).toHaveBeenCalledWith('s1', 'message-1')

    harness.isBlocking.value = true
    await harness.actions.onMessageRetry('blocked')
    expect(harness.sessionClient.retryMessage).toHaveBeenCalledTimes(1)

    harness.isBlocking.value = false
    const error = new Error('retry failed')
    const consoleError = vi.spyOn(console, 'error').mockImplementation(() => undefined)
    harness.sessionClient.retryMessage.mockRejectedValueOnce(error)
    await harness.actions.onMessageRetry('message-2')

    expect(consoleError).toHaveBeenCalledWith('[ChatPage] retry message failed:', error)
    expect(harness.loadMessagesForSession).toHaveBeenLastCalledWith('s1', 0)
    expect(harness.applyRestoredSessionSummary).toHaveBeenLastCalledWith({ id: 'loaded' })
    consoleError.mockRestore()
    harness.stop()
  })

  it('keeps history intact when retry preflight blocks and supports explicit degradation', async () => {
    const harness = createHarness()
    const attachmentPreparation = {
      status: 'needs_user_action' as const,
      issues: [{ attachmentIndex: 0, reason: 'ocr_empty' as const }],
      suggestedActions: [
        'retry' as const,
        'send_without_image_content' as const,
        'switch_to_vision_model' as const
      ]
    }
    harness.sessionClient.retryMessage
      .mockResolvedValueOnce({ accepted: false, attachmentPreparation })
      .mockResolvedValueOnce({ accepted: true })

    await harness.actions.onMessageRetry('message-ocr')

    expect(harness.actions.retryAttachmentPreparationSummary.value).toEqual(attachmentPreparation)
    expect(harness.loadMessagesForSession).toHaveBeenCalledTimes(1)

    await harness.actions.retryBlockedMessageWithoutImageContent()

    expect(harness.sessionClient.retryMessage).toHaveBeenLastCalledWith('s1', 'message-ocr', {
      attachmentFallbackPolicy: 'send_without_image_content'
    })
    expect(harness.actions.retryAttachmentPreparationSummary.value).toBeNull()
    harness.stop()
  })

  it('clears a blocked retry before opening the model picker or changing sessions', async () => {
    const harness = createHarness()
    harness.sessionClient.retryMessage.mockResolvedValueOnce({
      accepted: false,
      attachmentPreparation: {
        status: 'needs_user_action',
        issues: [],
        suggestedActions: ['switch_to_vision_model']
      }
    })

    await harness.actions.onMessageRetry('message-ocr')
    harness.actions.switchRetryToVisionModel()

    expect(harness.openModelPicker).toHaveBeenCalledTimes(1)
    expect(harness.actions.retryAttachmentPreparationSummary.value).toBeNull()

    harness.sessionClient.retryMessage.mockResolvedValueOnce({ accepted: false })
    await harness.actions.onMessageRetry('message-next')
    harness.actions.clearForSessionChange()
    expect(harness.actions.retryAttachmentPreparationSummary.value).toBeNull()
    harness.stop()
  })

  it('preserves delete-confirmation, current-session refresh, and read-only behavior', async () => {
    const harness = createHarness()

    await harness.actions.onMessageDelete('message-1')
    expect(harness.actions.showDeleteMessageDialog.value).toBe(true)
    expect(harness.sessionClient.deleteMessage).not.toHaveBeenCalled()

    await harness.actions.confirmMessageDelete()
    expect(harness.sessionClient.deleteMessage).toHaveBeenCalledWith('s1', 'message-1')
    expect(harness.applyRestoredSessionSummary).toHaveBeenCalledWith({ id: 'loaded' })

    await harness.actions.onMessageDelete('message-2')
    harness.isReadOnly.value = true
    await harness.actions.confirmMessageDelete()
    expect(harness.actions.showDeleteMessageDialog.value).toBe(true)
    expect(harness.sessionClient.deleteMessage).toHaveBeenCalledTimes(1)

    harness.isReadOnly.value = false
    harness.actions.clearForSessionChange()
    expect(harness.actions.showDeleteMessageDialog.value).toBe(false)
    harness.stop()
  })

  it.each(['normal', 'read-only', 'blocked'] as const)(
    'keeps an edited message retry bound to its original session when the new view is %s',
    async (viewState) => {
      const harness = createHarness()
      let resolveEdit!: () => void
      harness.sessionClient.editUserMessage.mockImplementationOnce(
        () => new Promise<void>((resolve) => (resolveEdit = resolve))
      )

      const edit = harness.actions.onMessageEditSave({ messageId: 'message-1', text: 'updated' })
      await vi.waitFor(() => expect(harness.sessionClient.editUserMessage).toHaveBeenCalledTimes(1))
      harness.sessionId.value = 's2'
      harness.isReadOnly.value = viewState === 'read-only'
      harness.isBlocking.value = viewState === 'blocked'
      resolveEdit()
      expect(await edit).toBe(true)

      expect(harness.sessionClient.editUserMessage).toHaveBeenCalledWith(
        's1',
        'message-1',
        'updated'
      )
      expect(harness.sessionClient.retryMessage).toHaveBeenCalledWith('s1', 'message-1')
      expect(harness.messageStore.clearStreamingState).not.toHaveBeenCalled()
      expect(harness.messageStore.truncateMessagesFromOrderSeq).not.toHaveBeenCalled()
      if (viewState !== 'normal') {
        await harness.actions.onMessageRetry('message-in-s2')
        expect(harness.sessionClient.retryMessage).toHaveBeenCalledTimes(1)
      }
      harness.stop()
    }
  )

  it.each(['generating', 'blocked'] as const)(
    'keeps the edit draft without committing it while the session is %s',
    async (state) => {
      const harness = createHarness()
      harness.isGenerating.value = state === 'generating'
      harness.isBlocking.value = state === 'blocked'

      expect(
        await harness.actions.onMessageEditSave({ messageId: 'message-1', text: 'updated' })
      ).toBe(false)
      expect(harness.sessionClient.editUserMessage).not.toHaveBeenCalled()
      expect(harness.sessionClient.retryMessage).not.toHaveBeenCalled()
      harness.stop()
    }
  )

  it('edits then retries, forks in order, and continues with a new send', async () => {
    const harness = createHarness()

    await harness.actions.onMessageEditSave({ messageId: 'message-1', text: '  updated  ' })
    expect(harness.sessionClient.editUserMessage).toHaveBeenCalledWith('s1', 'message-1', 'updated')
    expect(harness.sessionClient.retryMessage).toHaveBeenCalledWith('s1', 'message-1')

    await harness.actions.onMessageFork('message-2')
    expect(harness.sessionClient.forkSession).toHaveBeenCalledWith('s1', 'message-2')
    expect(harness.sessionStore.fetchSessions).toHaveBeenCalledBefore(
      harness.sessionStore.selectSession
    )
    expect(harness.sessionStore.selectSession).toHaveBeenCalledWith('forked')

    harness.isBlocking.value = true
    await harness.actions.onMessageContinue('ignored-conversation', 'message-3')
    expect(harness.sessionClient.retryMessage).not.toHaveBeenCalledWith('s1', 'message-3')
    expect(harness.chatClient.sendMessage).not.toHaveBeenCalled()

    harness.isBlocking.value = false
    await harness.actions.onMessageContinue('ignored-conversation', 'message-3')
    expect(harness.sessionClient.retryMessage).not.toHaveBeenCalledWith('s1', 'message-3')
    expect(harness.chatClient.sendMessage).toHaveBeenCalledWith(
      's1',
      'chat.guardStop.continueMessage'
    )
    harness.stop()
  })
})
