import { cleanup, computed, effect, signal, Text, View } from 'nsh'
import type { LiveDelegationStatus } from '@shared/orchestration/liveDelegation'
import { coreStatus, createOrchestrationClient } from '../../../api'
import { activeSessionId, selectSession } from '../../../stores/sessionStore'
import { Badge, Button, EmptyState, Icon, InlineError, tr } from '../../../ui'

interface DelegationSummary {
  id: string
  parentSessionId: string
  slotId: string
  title: string
  status: LiveDelegationStatus
  targetSessionId?: string
  summary?: string
  isError?: boolean
}

function isDelegationActive(status: LiveDelegationStatus): boolean {
  return (
    status === 'queued' ||
    status === 'running' ||
    status === 'waiting_permission' ||
    status === 'waiting_question'
  )
}

function delegationStatusLabel(status: LiveDelegationStatus): string {
  switch (status) {
    case 'queued':
      return tr('chat.messages.subagents.status.queued')
    case 'running':
      return tr('chat.messages.subagents.status.running')
    case 'waiting_permission':
      return tr('chat.messages.subagents.status.waiting_permission')
    case 'waiting_question':
      return tr('chat.messages.subagents.status.waiting_question')
    case 'idle':
      return tr('chat.workspace.subagents.status.idle')
    case 'failed':
      return tr('chat.messages.subagents.status.error')
    case 'interrupted':
      return tr('chat.messages.subagents.status.cancelled')
    default:
      return status
  }
}

export function LiveDelegationPanel() {
  const delegations = signal<DelegationSummary[]>([])
  const loading = signal(false)
  const loadError = signal<string | null>(null)
  const interruptingIds = signal<string[]>([])
  const openingId = signal<string | null>(null)

  let mounted = true
  let refreshSeq = 0

  const visibleDelegations = computed(() => {
    const parentId = activeSessionId()
    if (!parentId) return []
    return delegations().filter((item) => item.parentSessionId === parentId)
  })

  const refresh = async (expectedParentId: string | null = activeSessionId()) => {
    const seq = ++refreshSeq
    if (!expectedParentId || coreStatus().state !== 'ready') {
      delegations.set([])
      loadError.set(null)
      loading.set(false)
      return
    }

    loading.set(true)
    loadError.set(null)
    try {
      const list = await createOrchestrationClient().listLiveDelegations(expectedParentId, 50)
      if (!mounted || seq !== refreshSeq || activeSessionId() !== expectedParentId) {
        return
      }
      delegations.set(
        list
          .filter((d) => d.parentSessionId === expectedParentId)
          .map((d) => ({
            id: d.id,
            parentSessionId: d.parentSessionId,
            slotId: d.slotId,
            title: d.title || d.slotId || d.id,
            status: d.status,
            targetSessionId: d.childSessionId ?? undefined,
            summary: d.errorPreview ?? d.summaryPreview ?? undefined,
            isError: Boolean(d.errorPreview)
          }))
      )
    } catch (err) {
      if (!mounted || seq !== refreshSeq || activeSessionId() !== expectedParentId) {
        return
      }
      loadError.set(err instanceof Error ? err.message : tr('common.error.operationFailed'))
    } finally {
      if (mounted && seq === refreshSeq && activeSessionId() === expectedParentId) {
        loading.set(false)
      }
    }
  }

  const handleInspect = async (item: DelegationSummary) => {
    const currentParentId = activeSessionId()
    if (!currentParentId || item.parentSessionId !== currentParentId || !item.targetSessionId) {
      return
    }
    if (openingId()) return
    openingId.set(item.id)
    loadError.set(null)
    try {
      let targetChildId = item.targetSessionId
      if (coreStatus().state === 'ready') {
        const detail = await createOrchestrationClient().inspectLiveDelegation(
          item.parentSessionId,
          item.id
        )
        if (!mounted || activeSessionId() !== currentParentId) return
        if (
          detail.delegation.parentSessionId !== currentParentId ||
          detail.delegation.id !== item.id
        ) {
          throw new Error(tr('common.error.operationFailed'))
        }
        if (!detail.delegation.childSessionId) {
          throw new Error(tr('common.error.operationFailed'))
        }
        targetChildId = detail.delegation.childSessionId
      }
      if (mounted && activeSessionId() === currentParentId) {
        selectSession(targetChildId)
      }
    } catch (err) {
      if (mounted && activeSessionId() === currentParentId) {
        loadError.set(err instanceof Error ? err.message : tr('common.error.operationFailed'))
      }
    } finally {
      if (mounted && openingId() === item.id) {
        openingId.set(null)
      }
    }
  }

  const handleInterrupt = async (item: DelegationSummary) => {
    const currentParentId = activeSessionId()
    if (
      !currentParentId ||
      item.parentSessionId !== currentParentId ||
      coreStatus().state !== 'ready'
    ) {
      return
    }
    if (interruptingIds().includes(item.id)) return
    interruptingIds.update((list) => [...list, item.id])
    loadError.set(null)
    try {
      await createOrchestrationClient().interruptLiveDelegation(item.parentSessionId, item.id)
      if (mounted && activeSessionId() === currentParentId) {
        void refresh(currentParentId)
      }
    } catch (err) {
      if (mounted && activeSessionId() === currentParentId) {
        loadError.set(err instanceof Error ? err.message : tr('common.error.operationFailed'))
      }
    } finally {
      if (mounted) {
        interruptingIds.update((list) => list.filter((id) => id !== item.id))
      }
    }
  }

  let unsubChanged = () => {}
  try {
    unsubChanged = createOrchestrationClient().onLiveDelegationChanged((ev) => {
      if (!mounted) return
      const currentParentId = activeSessionId()
      if (currentParentId && ev.parentSessionId === currentParentId) {
        void refresh(currentParentId)
      }
    })
  } catch {
    // standalone test mode
  }

  // Strictly reset & reload whenever the active parent session or Core readiness changes (D09)
  effect(() => {
    const parentId = activeSessionId()
    const coreState = coreStatus().state
    const seq = ++refreshSeq

    queueMicrotask(() => {
      if (!mounted || seq !== refreshSeq) return
      delegations.set([])
      loadError.set(null)
      loading.set(false)
      interruptingIds.set([])
      openingId.set(null)
      if (parentId && coreState === 'ready') {
        void refresh(parentId)
      }
    })
  })

  cleanup(() => {
    mounted = false
    refreshSeq += 1
    unsubChanged()
  })

  return (
    <View class="flex-1 bg-background p-3 gap-3">
      <View class="flex-row items-center justify-between gap-2">
        <View class="flex-row items-center gap-1.5 flex-1 min-w-0">
          <Icon name="layers" size={15} />
          <Text class="text-sm font-semibold text-foreground truncate">
            {tr('chat.workspace.subagents.liveTitle')}
          </Text>
        </View>
        <Button
          variant="ghost"
          size="icon"
          icon="refresh-cw"
          loading={loading()}
          accessibilityLabel={tr('chat.workspace.subagents.refresh')}
          onPress={() => void refresh(activeSessionId())}
        />
      </View>

      <If when={Boolean(loadError())}>
        <InlineError message={loadError()!} />
      </If>

      <If when={visibleDelegations().length === 0}>
        <EmptyState
          icon="layers"
          title={tr('chat.workspace.subagents.liveEmptyTitle')}
          description={tr('chat.workspace.subagents.liveEmptyDescription')}
        />
      </If>

      <If when={visibleDelegations().length > 0}>
        <View class="gap-2">
          <Each of={visibleDelegations()} key={(item) => `${item.parentSessionId}:${item.id}`}>
            {(item) => (
              <View class="rounded-lg border border-border bg-card p-3 gap-2">
                <View class="flex-row items-center justify-between gap-2">
                  <Text class="text-xs font-semibold text-foreground flex-1 truncate">
                    {item().title}
                  </Text>
                  <Badge
                    label={delegationStatusLabel(item().status)}
                    variant={
                      isDelegationActive(item().status)
                        ? 'info'
                        : item().status === 'failed'
                          ? 'destructive'
                          : 'secondary'
                    }
                  />
                </View>
                <If when={Boolean(item().summary)}>
                  <Text
                    class={
                      item().isError ? 'text-xs text-destructive' : 'text-xs text-muted-foreground'
                    }
                  >
                    {item().summary}
                  </Text>
                </If>
                <View class="flex-row items-center gap-1.5">
                  <If when={Boolean(item().targetSessionId)}>
                    <Button
                      variant="outline"
                      size="sm"
                      label={tr('chat.workspace.subagents.inspect')}
                      loading={openingId() === item().id}
                      onPress={() => void handleInspect(item())}
                    />
                  </If>
                  <If when={isDelegationActive(item().status)}>
                    <Button
                      variant="destructive"
                      size="sm"
                      label={tr('chat.workspace.subagents.interrupt')}
                      loading={interruptingIds().includes(item().id)}
                      onPress={() => void handleInterrupt(item())}
                    />
                  </If>
                </View>
              </View>
            )}
          </Each>
        </View>
      </If>
    </View>
  )
}
