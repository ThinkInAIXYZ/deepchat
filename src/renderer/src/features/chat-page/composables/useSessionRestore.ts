import type { useMessageStore } from '@/stores/ui/message'
import type { useSessionStore } from '@/stores/ui/session'
import type { usePendingInputStore } from '@/stores/ui/pendingInput'
import { scheduleStartupDeferredTask } from '@/lib/startupDeferred'

type MessageStore = ReturnType<typeof useMessageStore>
type SessionStore = ReturnType<typeof useSessionStore>
type PendingInputStore = ReturnType<typeof usePendingInputStore>

type UseSessionRestoreOptions = {
  sessionId: () => string
  messageStore: MessageStore
  sessionStore: SessionStore
  pendingInputStore: PendingInputStore
  initialRestoreCount: number
  onSecondaryStateReady: (sessionId: string) => void
}

export function useSessionRestore(options: UseSessionRestoreOptions) {
  const { messageStore, sessionStore, pendingInputStore } = options

  let restoreRequestId = 0
  let isViewActive = true
  let cancelScheduledRestore: (() => void) | null = null
  let hasScheduledInitialRestore = false

  const applyRestoredSessionSummary = (session: unknown) => {
    const applyRestoredSession = (
      sessionStore as typeof sessionStore & {
        applyRestoredSession?: (session: unknown) => void
      }
    ).applyRestoredSession

    if (typeof applyRestoredSession === 'function') {
      applyRestoredSession(session)
    }
  }

  async function loadMessagesForSession(sessionId: string, count?: number) {
    const restoredSession = await messageStore.loadMessages(sessionId, count)
    return restoredSession
  }

  async function restoreSessionMessages(id: string, requestId: number) {
    console.info(`[Startup][Renderer] ChatPage restoring session ${id}`)
    const pendingInputsPromise = pendingInputStore.loadPendingInputs(id)
    const restoredSession = await loadMessagesForSession(id, options.initialRestoreCount)

    if (requestId !== restoreRequestId) {
      return
    }

    if (restoredSession !== null) {
      applyRestoredSessionSummary(restoredSession)
    }
    void pendingInputsPromise.then(() => {
      if (requestId === restoreRequestId) {
        options.onSecondaryStateReady(id)
      }
    })
  }

  function currentRestoreRequestId(): number {
    return restoreRequestId
  }

  function canWriteSessionView(sessionId: string, requestId: number): boolean {
    return (
      isViewActive &&
      restoreRequestId === requestId &&
      options.sessionId() === sessionId &&
      messageStore.currentSessionId === sessionId &&
      messageStore.committedSessionId === sessionId
    )
  }

  function beginSessionChange(): void {
    restoreRequestId += 1
    cancelScheduledRestore?.()
    cancelScheduledRestore = null
  }

  function scheduleRestore(id: string): void {
    const requestId = restoreRequestId
    const runRestore = () => restoreSessionMessages(id, requestId)
    if (!hasScheduledInitialRestore) {
      hasScheduledInitialRestore = true
      cancelScheduledRestore = scheduleStartupDeferredTask(runRestore)
    } else {
      void runRestore()
    }
  }

  function deactivate(): void {
    isViewActive = false
    restoreRequestId += 1
    cancelScheduledRestore?.()
    cancelScheduledRestore = null
  }

  return {
    applyRestoredSessionSummary,
    loadMessagesForSession,
    currentRestoreRequestId,
    canWriteSessionView,
    beginSessionChange,
    scheduleRestore,
    deactivate
  }
}
