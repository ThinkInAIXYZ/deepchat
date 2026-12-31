import { effect, Scroll, signal, Text, View } from 'nsh'
import type { MemoryAuditEvent, MemoryItem, MemoryViewManifest } from '@shared/contracts/routes'
import {
  coreStatus,
  createMemoryClient,
  createSessionClient,
  offlinePreviewMode
} from '../../../api'
import { messagesBySession, type ChatMessageItem } from '../../../stores/chatStreamStore'
import { activeSessionId, sessions } from '../../../stores/sessionStore'
import { Badge, Button, Dialog, InlineError, pushToast, tr } from '../../../ui'

interface TurnMemoryDetail {
  id: string
  memory: MemoryItem | null
}

const MEMORY_DETAILS_BATCH_LIMIT = 50

const dialogOpen = signal(false)
const targetMessageId = signal<string | null>(null)
const targetSessionId = signal<string | null>(null)
const targetAgentId = signal<string>('deepchat')
const loadStatus = signal<'idle' | 'loading' | 'ready' | 'error'>('idle')
const loadError = signal<string | null>(null)
const manifest = signal<MemoryViewManifest | null>(null)
const details = signal<TurnMemoryDetail[]>([])
const turnAuditEvents = signal<MemoryAuditEvent[]>([])
const forgettingIds = signal<string[]>([])
const forgetErrors = signal<Record<string, string>>({})

let requestSeq = 0
let lastObservedSessionId: string | null = null

function uniqueIds(ids: string[]): string[] {
  const seen = new Set<string>()
  const out: string[] = []
  for (const id of ids) {
    if (!id || seen.has(id)) continue
    seen.add(id)
    out.push(id)
  }
  return out
}

function locateMessageContext(
  messageId: string,
  explicitAgentId?: string
): {
  sessionId: string | null
  agentId: string
  userMessageId: string | null
  turnStartAt: number | null
  turnEndAt: number | null
} {
  const bySession = messagesBySession()
  const activeSid = activeSessionId()

  let foundSessionId: string | null = null
  let sessionMessages: ChatMessageItem[] = []

  if (activeSid && Array.isArray(bySession[activeSid])) {
    if (bySession[activeSid].some((m) => m.id === messageId)) {
      foundSessionId = activeSid
      sessionMessages = bySession[activeSid]
    }
  }

  if (!foundSessionId) {
    for (const [sid, list] of Object.entries(bySession)) {
      if (Array.isArray(list) && list.some((m) => m.id === messageId)) {
        foundSessionId = sid
        sessionMessages = list
        break
      }
    }
  }

  if (!foundSessionId) {
    foundSessionId = activeSid ?? null
    sessionMessages = foundSessionId ? (bySession[foundSessionId] ?? []) : []
  }

  const ordered = [...sessionMessages].sort(
    (a, b) => (a.orderSeq ?? a.createdAt) - (b.orderSeq ?? b.createdAt)
  )
  const msgIdx = ordered.findIndex((m) => m.id === messageId)
  let userMessageId: string | null = null
  let turnStartAt: number | null = null
  let turnEndAt: number | null = null

  if (msgIdx >= 0) {
    const currentMsg = ordered[msgIdx]
    if (currentMsg.role === 'user') {
      userMessageId = currentMsg.id
      turnStartAt = currentMsg.createdAt
    } else {
      for (let i = msgIdx - 1; i >= 0; i -= 1) {
        if (ordered[i].role === 'user') {
          userMessageId = ordered[i].id
          turnStartAt = ordered[i].createdAt
          break
        }
      }
      turnEndAt = currentMsg.updatedAt ?? currentMsg.createdAt
    }
    const nextUser = ordered.slice(msgIdx + 1).find((m) => m.role === 'user')
    if (nextUser) {
      turnEndAt = nextUser.createdAt
    }
  }

  const sessionInfo = foundSessionId ? sessions().find((s) => s.id === foundSessionId) : undefined
  const resolvedAgentId = explicitAgentId?.trim() || sessionInfo?.agentId || 'deepchat'

  return {
    sessionId: foundSessionId,
    agentId: resolvedAgentId,
    userMessageId,
    turnStartAt,
    turnEndAt
  }
}

function referencesTurn(
  event: MemoryAuditEvent,
  messageId: string,
  userMessageId: string | null,
  turnStartAt: number | null,
  turnEndAt: number | null
): boolean {
  const ids = new Set<string>([messageId])
  if (userMessageId) ids.add(userMessageId)
  const scanRecord = (rec: Record<string, unknown> | undefined): boolean => {
    if (!rec) return false
    for (const val of Object.values(rec)) {
      if (typeof val === 'string' && ids.has(val)) return true
      if (Array.isArray(val) && val.some((entry) => typeof entry === 'string' && ids.has(entry))) {
        return true
      }
    }
    return false
  }
  if (scanRecord(event.inputRefs) || scanRecord(event.outputRefs)) return true
  if (turnStartAt !== null) {
    const upper = turnEndAt !== null ? turnEndAt + 60_000 : turnStartAt + 120_000
    return event.createdAt >= turnStartAt - 5_000 && event.createdAt <= upper
  }
  return false
}

async function loadTurnImpact(messageId: string, explicitAgentId?: string): Promise<void> {
  const ctx = locateMessageContext(messageId, explicitAgentId)
  const seq = ++requestSeq
  const openedForSession = ctx.sessionId

  targetMessageId.set(messageId)
  targetSessionId.set(openedForSession)
  targetAgentId.set(ctx.agentId)
  loadStatus.set('loading')
  loadError.set(null)
  manifest.set(null)
  details.set([])
  turnAuditEvents.set([])
  forgetErrors.set({})

  if (coreStatus().state !== 'ready') {
    if (offlinePreviewMode()) {
      loadStatus.set('ready')
      return
    }
    loadStatus.set('error')
    loadError.set('Core runtime is unavailable. Reconnect Core to inspect turn memory impact.')
    return
  }

  try {
    const memoryClient = createMemoryClient()
    let resolvedManifest: MemoryViewManifest | null = null

    if (ctx.sessionId && ctx.userMessageId) {
      const manifests = await memoryClient.listViewManifests(ctx.agentId, {
        sessionId: ctx.sessionId,
        messageId: ctx.userMessageId,
        limit: 1
      })
      resolvedManifest = manifests[0] ?? null
    }

    if (!resolvedManifest && ctx.sessionId) {
      const manifests = await memoryClient.listViewManifests(ctx.agentId, {
        sessionId: ctx.sessionId,
        messageId,
        limit: 1
      })
      resolvedManifest = manifests[0] ?? null
    }

    if (!resolvedManifest) {
      const traceManifests = await createSessionClient()
        .listMessageViewManifests(messageId)
        .catch(() => [])
      const memLike = traceManifests.find((m) =>
        Array.isArray((m as unknown as Record<string, unknown>).selectedIds)
      )
      resolvedManifest =
        ((memLike ?? traceManifests[0]) as unknown as MemoryViewManifest | undefined) ?? null
    }

    let hydratedDetails: TurnMemoryDetail[] = []
    if (resolvedManifest?.selectedIds?.length) {
      const selectedIds = uniqueIds(resolvedManifest.selectedIds).slice(
        0,
        MEMORY_DETAILS_BATCH_LIMIT
      )
      const memories = await memoryClient.getByIds(ctx.agentId, selectedIds)
      const byId = new Map(memories.map((m) => [m.id, m]))
      hydratedDetails = selectedIds.map((id) => ({ id, memory: byId.get(id) ?? null }))
    }

    let auditEvents: MemoryAuditEvent[] = []
    if (ctx.sessionId) {
      const rawAudit = await memoryClient
        .listAuditEvents(ctx.agentId, { sessionId: ctx.sessionId, limit: 30 })
        .catch(() => [])
      auditEvents = rawAudit.filter((ev) =>
        referencesTurn(ev, messageId, ctx.userMessageId, ctx.turnStartAt, ctx.turnEndAt)
      )
    }

    // Race guard: discard if dialog closed, switched message, or switched active session
    if (
      seq !== requestSeq ||
      !dialogOpen() ||
      targetMessageId() !== messageId ||
      (openedForSession && activeSessionId() && activeSessionId() !== openedForSession)
    ) {
      return
    }

    manifest.set(resolvedManifest)
    details.set(hydratedDetails)
    turnAuditEvents.set(auditEvents)
    loadStatus.set('ready')
  } catch (error) {
    if (seq !== requestSeq || !dialogOpen() || targetMessageId() !== messageId) return
    loadStatus.set('error')
    loadError.set(error instanceof Error ? error.message : tr('chat.memory.turn.error'))
  }
}

export function openMessageMemoryImpact(messageId: string, agentId?: string): void {
  dialogOpen.set(true)
  void loadTurnImpact(messageId, agentId)
}

export function closeMessageMemoryImpact(): void {
  requestSeq += 1
  dialogOpen.set(false)
  targetMessageId.set(null)
  targetSessionId.set(null)
  loadStatus.set('idle')
  loadError.set(null)
  manifest.set(null)
  details.set([])
  turnAuditEvents.set([])
  forgettingIds.set([])
  forgetErrors.set({})
}

export function MessageMemoryImpactDialog() {
  effect(() => {
    const currentSid = activeSessionId()
    if (lastObservedSessionId !== null && currentSid !== lastObservedSessionId) {
      queueMicrotask(() => {
        if (dialogOpen()) {
          closeMessageMemoryImpact()
        }
      })
    }
    lastObservedSessionId = currentSid
  })

  const handleForget = async (memoryId: string) => {
    if (forgettingIds().includes(memoryId) || coreStatus().state !== 'ready') return
    const aid = targetAgentId()
    const mid = targetMessageId()
    forgettingIds.update((list) => [...list, memoryId])
    forgetErrors.update((prev) => {
      const next = { ...prev }
      delete next[memoryId]
      return next
    })
    try {
      const res = await createMemoryClient().archive(aid, memoryId)
      if (targetMessageId() !== mid) return
      if (res.action === 'applied') {
        details.update((list) =>
          list.map((entry) =>
            entry.id === memoryId && entry.memory
              ? { ...entry, memory: { ...entry.memory, status: 'archived' } }
              : entry
          )
        )
        pushToast({ title: tr('chat.memory.status.archived'), tone: 'success', durationMs: 1800 })
      } else {
        forgetErrors.update((prev) => ({
          ...prev,
          [memoryId]: `${tr('chat.memory.toast.forgetFailed')} (${res.reason})`
        }))
      }
    } catch (error) {
      if (targetMessageId() !== mid) return
      forgetErrors.update((prev) => ({
        ...prev,
        [memoryId]: error instanceof Error ? error.message : tr('chat.memory.toast.forgetFailed')
      }))
    } finally {
      forgettingIds.update((list) => list.filter((id) => id !== memoryId))
    }
  }

  const allocation = () => manifest()?.allocation ?? null

  return (
    <Dialog
      open={dialogOpen()}
      width={580}
      testID="message-memory-impact-dialog"
      title={tr('chat.memory.turn.title')}
      onClose={closeMessageMemoryImpact}
      footer={
        <>
          <If when={Boolean(targetMessageId())}>
            <Button
              variant="outline"
              size="sm"
              icon="refresh-cw"
              label={tr('mcp.tools.refresh')}
              loading={loadStatus() === 'loading'}
              onPress={() => {
                const mid = targetMessageId()
                if (mid) void loadTurnImpact(mid, targetAgentId())
              }}
            />
          </If>
          <Button
            variant="primary"
            size="sm"
            label={tr('common.close')}
            onPress={closeMessageMemoryImpact}
          />
        </>
      }
    >
      <Scroll class="max-h-96">
        <View class="gap-3">
          <If when={loadStatus() === 'loading'}>
            <Text class="text-xs text-muted-foreground py-6 text-center">
              {tr('common.loading')}
            </Text>
          </If>

          <If when={loadStatus() === 'error'}>
            <InlineError
              message={loadError() || tr('chat.memory.turn.error')}
              onRetry={() => {
                const mid = targetMessageId()
                if (mid) void loadTurnImpact(mid, targetAgentId())
              }}
            />
          </If>

          <If when={loadStatus() === 'ready' && !manifest() && turnAuditEvents().length === 0}>
            <Text class="text-xs text-muted-foreground py-6 text-center">
              {tr('chat.memory.turn.empty')}
            </Text>
          </If>

          <If when={loadStatus() === 'ready' && Boolean(manifest())}>
            <View class="flex-row flex-wrap gap-2">
              <View class="flex-1 min-w-28 rounded-md border border-border bg-background p-2 gap-0.5">
                <Text class="text-xs text-muted-foreground">{tr('chat.memory.turn.selected')}</Text>
                <Text class="text-sm font-semibold text-foreground">
                  {manifest()!.selectedCount}
                </Text>
              </View>
              <View class="flex-1 min-w-28 rounded-md border border-border bg-background p-2 gap-0.5">
                <Text class="text-xs text-muted-foreground">{tr('chat.memory.turn.dropped')}</Text>
                <Text class="text-sm font-semibold text-foreground">
                  {manifest()!.droppedCount}
                </Text>
              </View>
              <View class="flex-1 min-w-28 rounded-md border border-border bg-background p-2 gap-0.5">
                <Text class="text-xs text-muted-foreground">{tr('chat.memory.turn.tokens')}</Text>
                <Text class="text-sm font-semibold text-foreground">
                  {manifest()!.estimatedTokens}
                </Text>
              </View>
              <View class="flex-1 min-w-28 rounded-md border border-border bg-background p-2 gap-0.5">
                <Text class="text-xs text-muted-foreground">{tr('chat.memory.turn.budget')}</Text>
                <Text class="text-sm font-semibold text-foreground">{manifest()!.tokenBudget}</Text>
              </View>
            </View>

            <If when={Boolean(allocation())}>
              <View class="rounded-md border border-border bg-background p-3 gap-2">
                <View class="flex-row items-center justify-between gap-2">
                  <Text class="text-xs font-medium text-foreground">
                    {tr('chat.memory.turn.allocation')}
                  </Text>
                  <Text class="text-xs text-muted-foreground">
                    {allocation()!.estimatedTotalTokens} / {allocation()!.totalTokenBudget}
                  </Text>
                </View>
                <View class="flex-row flex-wrap gap-2">
                  <Badge
                    label={`${tr('chat.memory.turn.directive')}: ${allocation()!.used.directive}/${allocation()!.allocated.directive}`}
                    variant="outline"
                  />
                  <Badge
                    label={`${tr('chat.memory.turn.persona')}: ${allocation()!.used.persona}/${allocation()!.allocated.persona}`}
                    variant="outline"
                  />
                  <Badge
                    label={`${tr('chat.memory.turn.working')}: ${allocation()!.used.working}/${allocation()!.allocated.working}`}
                    variant="outline"
                  />
                  <Badge
                    label={`${tr('chat.memory.turn.queryRecall')}: ${allocation()!.used.queryRecall}/${allocation()!.allocated.queryRecall}`}
                    variant="outline"
                  />
                </View>
              </View>
            </If>

            <If when={manifest()!.selectedIds === null}>
              <Text class="text-xs text-muted-foreground rounded-md border border-border p-3">
                {tr('chat.memory.turn.countOnly')}
              </Text>
            </If>

            <If when={manifest()!.selectedIds !== null && details().length === 0}>
              <Text class="text-xs text-muted-foreground rounded-md border border-border p-3">
                {tr('chat.memory.turn.noSelectedDetails')}
              </Text>
            </If>

            <If when={details().length > 0}>
              <View class="gap-2">
                <Each of={details()}>
                  {(detail) => (
                    <View class="rounded-md border border-border bg-background p-2.5 gap-1.5">
                      <If when={Boolean(detail().memory)}>
                        <View class="flex-row items-start justify-between gap-2">
                          <View class="flex-1 min-w-0 gap-1">
                            <Text class="text-xs text-foreground">{detail().memory!.content}</Text>
                            <View class="flex-row flex-wrap gap-1">
                              <Badge label={detail().memory!.kind} variant="outline" />
                              <If when={Boolean(detail().memory!.category)}>
                                <Badge label={detail().memory!.category!} variant="secondary" />
                              </If>
                              <If when={detail().memory!.status === 'archived'}>
                                <Badge
                                  label={tr('chat.memory.status.archived')}
                                  variant="warning"
                                />
                              </If>
                            </View>
                          </View>
                          <Button
                            variant="ghost"
                            size="sm"
                            label={tr('chat.memory.actions.forget')}
                            loading={forgettingIds().includes(detail().id)}
                            disabled={detail().memory!.status === 'archived'}
                            onPress={() => void handleForget(detail().id)}
                          />
                        </View>
                        <If when={Boolean(forgetErrors()[detail().id])}>
                          <InlineError message={forgetErrors()[detail().id]} />
                        </If>
                      </If>
                      <If when={!detail().memory}>
                        <Text class="text-xs text-muted-foreground">
                          {tr('chat.memory.turn.unavailable')}
                        </Text>
                      </If>
                    </View>
                  )}
                </Each>
              </View>
            </If>
          </If>

          <If when={loadStatus() === 'ready' && turnAuditEvents().length > 0}>
            <View class="gap-1.5 pt-2 border-t border-border">
              <Text class="text-xs font-medium text-foreground">
                Turn Memory Updates & Events ({turnAuditEvents().length})
              </Text>
              <Each of={turnAuditEvents()}>
                {(ev) => (
                  <View class="rounded-md border border-border bg-background p-2 gap-1">
                    <View class="flex-row items-center justify-between gap-2">
                      <View class="flex-row items-center gap-1.5 flex-wrap">
                        <Badge label={ev().eventType} variant="outline" />
                        <Badge
                          label={ev().status}
                          variant={
                            ev().status === 'completed'
                              ? 'success'
                              : ev().status === 'failed'
                                ? 'destructive'
                                : 'secondary'
                          }
                        />
                      </View>
                      <Text class="text-xs text-muted-foreground">
                        {new Date(ev().createdAt).toLocaleTimeString()}
                      </Text>
                    </View>
                    <If when={Boolean(ev().reason)}>
                      <Text class="text-xs text-muted-foreground">{ev().reason}</Text>
                    </If>
                  </View>
                )}
              </Each>
            </View>
          </If>
        </View>
      </Scroll>
    </Dialog>
  )
}
