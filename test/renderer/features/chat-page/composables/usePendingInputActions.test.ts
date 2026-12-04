import { computed, effectScope, ref } from 'vue'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { usePendingInputActions } from '@/features/chat-page/composables/usePendingInputActions'
import { getVisibleUserContentBlocks } from '@/features/chat-page/model/displayUserMessageText'

function createHarness() {
  const sessionId = ref('s1')
  const isReadOnly = ref(false)
  const isGenerating = ref(true)
  const isAcpWorkdirMissing = ref(false)
  const isBlocking = ref(false)
  const pendingInputStore = {
    items: [
      {
        id: 'blocked-1',
        state: 'blocked',
        payload: { text: '', files: [] }
      }
    ],
    queueItems: [
      {
        id: 'item-1',
        state: 'pending',
        payload: {
          text: 'draft',
          files: [{ name: 'file.txt' }],
          search: true,
          activeSkills: ['skill-a'],
          inlineItems: [],
          attachmentFallbackPolicy: 'send_without_image_content'
        }
      },
      {
        id: 'retry-1',
        state: 'retry_required',
        payload: { text: 'retry', files: [] }
      }
    ],
    updateQueueInput: vi.fn().mockResolvedValue(undefined),
    moveQueueInput: vi.fn().mockResolvedValue(undefined),
    deleteInput: vi.fn().mockResolvedValue(undefined),
    steerPendingInput: vi.fn().mockResolvedValue(undefined),
    resumeQueue: vi.fn().mockResolvedValue(true),
    retryQueueInput: vi.fn().mockResolvedValue({ accepted: true, started: false }),
    resolveBlockedInput: vi.fn().mockResolvedValue(undefined)
  }
  const notify = vi.fn()
  const scope = effectScope()
  let actions!: ReturnType<typeof usePendingInputActions>

  scope.run(() => {
    actions = usePendingInputActions({
      sessionId: () => sessionId.value,
      isReadOnlySession: computed(() => isReadOnly.value),
      isGenerating: computed(() => isGenerating.value),
      isAcpWorkdirMissing: computed(() => isAcpWorkdirMissing.value),
      hasBlockingInteraction: () => isBlocking.value,
      pendingInputStore: pendingInputStore as any,
      notify,
      t: (key) => key
    })
  })

  return {
    actions,
    sessionId,
    isReadOnly,
    isGenerating,
    isAcpWorkdirMissing,
    isBlocking,
    pendingInputStore,
    notify,
    stop: () => scope.stop()
  }
}

describe('usePendingInputActions', () => {
  beforeEach(() => {
    vi.clearAllMocks()
  })

  it.each([
    ['go', 2],
    ['', 0]
  ] as const)(
    'keeps references visible when queued text is replaced with %j',
    async (text, offset) => {
      const harness = createHarness()
      const reference = {
        type: 'session' as const,
        offset: 14,
        sessionId: 'source',
        title: 'Research',
        projectDir: null,
        tapeIncarnationId: 'incarnation'
      }
      Object.assign(harness.pendingInputStore.queueItems[0].payload, {
        text: 'Original draft',
        files: [],
        inlineItems: [reference]
      })
      await harness.actions.onPendingInputUpdate({
        itemId: 'item-1',
        text,
        inlineItems: [{ ...reference, offset }]
      })
      const updated = harness.pendingInputStore.updateQueueInput.mock.calls[0][2]
      expect(updated.inlineItems).toEqual([{ ...reference, offset }])
      expect(getVisibleUserContentBlocks(updated)).toContainEqual(
        expect.objectContaining({ type: 'session', sessionId: 'source', title: 'Research' })
      )
      expect(reference.offset).toBe(14)
      harness.stop()
    }
  )

  it('steers only after all gates pass', async () => {
    const harness = createHarness()

    harness.isGenerating.value = false
    await harness.actions.onPendingInputSteer('item-1')
    expect(harness.pendingInputStore.steerPendingInput).not.toHaveBeenCalled()

    harness.isGenerating.value = true
    harness.isAcpWorkdirMissing.value = true
    await harness.actions.onPendingInputSteer('item-1')
    expect(harness.pendingInputStore.steerPendingInput).not.toHaveBeenCalled()

    harness.isAcpWorkdirMissing.value = false
    harness.isBlocking.value = true
    await harness.actions.onPendingInputSteer('item-1')
    expect(harness.pendingInputStore.steerPendingInput).not.toHaveBeenCalled()

    harness.isBlocking.value = false
    await harness.actions.onPendingInputSteer('item-1')
    expect(harness.pendingInputStore.steerPendingInput).toHaveBeenCalledWith('s1', 'item-1')

    const error = new Error('steer failed')
    const consoleError = vi.spyOn(console, 'error').mockImplementation(() => undefined)
    harness.pendingInputStore.steerPendingInput.mockRejectedValueOnce(error)
    await harness.actions.onPendingInputSteer('item-1')

    expect(harness.notify).toHaveBeenCalledWith({
      kind: 'error',
      code: 'chat.pendingInput.steerFailed',
      title: 'chat.pendingInput.steerFailed'
    })
    consoleError.mockRestore()
    harness.stop()
  })

  it('resolves only blocked items and reports mutation failures', async () => {
    const harness = createHarness()

    await harness.actions.onPendingInputResolve({
      itemId: 'blocked-1',
      action: 'send_without_image_content'
    })
    expect(harness.pendingInputStore.resolveBlockedInput).toHaveBeenCalledWith(
      's1',
      'blocked-1',
      'send_without_image_content'
    )

    await harness.actions.onPendingInputResolve({ itemId: 'missing', action: 'retry' })
    expect(harness.pendingInputStore.resolveBlockedInput).toHaveBeenCalledTimes(1)

    const error = new Error('resolve failed')
    const consoleError = vi.spyOn(console, 'error').mockImplementation(() => undefined)
    harness.pendingInputStore.resolveBlockedInput.mockRejectedValueOnce(error)
    await harness.actions.onPendingInputResolve({ itemId: 'blocked-1', action: 'retry' })

    expect(harness.notify).toHaveBeenCalledWith({
      kind: 'error',
      code: 'chat.pendingInput.resolveFailed',
      title: 'chat.attachments.pending.resolveFailed'
    })
    consoleError.mockRestore()
    harness.stop()
  })
})
