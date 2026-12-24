import { effect, signal, Text, View } from 'nsh'
import type { MemoryDirectiveItem, MemoryStatusDto } from '@shared/contracts/routes'
import type { NowledgePluginState } from '@shared/types/nowledgeMemPlugin'
import {
  coreStatus,
  createConfigClient,
  createMemoryClient,
  createNowledgeMemClient,
  offlinePreviewMode
} from '../../../api'
import {
  Badge,
  Button,
  ConfirmDialog,
  InlineError,
  Input,
  pushToast,
  Select,
  StatusPill,
  Switch,
  Tabs,
  tr
} from '../../../ui'
import {
  MemoryListBrowserSection,
  MemoryPersonaReviewSection
} from '../components/MemoryBrowserDialogs'
import {
  SettingsFieldRow,
  SettingsPageShell,
  SettingsSectionCard
} from '../components/SettingsPrimitives'

/**
 * STRICT PRIVACY INVARIANT (docs/requirements/memory.md):
 * Content-free health snapshot contains ONLY bounded numbers, booleans, timestamps, and closed enums.
 * NEVER renders memory plaintext, search queries, or raw provider error strings.
 */
type VectorRuntimeStatus =
  | 'disabled'
  | 'ready'
  | 'idle_empty'
  | 'uninitialized'
  | 'failed'
  | 'unknown'

interface ContentFreeMemoryHealth {
  status: 'healthy' | 'degraded' | 'disabled' | 'unknown'
  degradeReason: 'none' | 'embedding_unavailable' | 'queue_backpressure' | 'vector_rebuilding'
  queueDepth: number | null
  embeddingPending: number | null
  avgLatencyMs: number | null
  vectorStatus: VectorRuntimeStatus
  openStores: number | null
  openStoresHighWater: number | null
  activeLeasesHighWater: number | null
  totalRows: number | null
  warmupFailed: number | null
  checkedAtIso: string | null
}

function healthStatusLabel(status: ContentFreeMemoryHealth['status']): string {
  switch (status) {
    case 'disabled':
      return tr('settings.memory.redesign.statusDisabled')
    case 'healthy':
      return tr('settings.acp.auth.status.succeeded')
    case 'degraded':
      return tr('settings.deepchatAgents.memoryManager.status.error')
    default:
      return tr('chat.acpExtensions.unknown')
  }
}

function degradeReasonLabel(reason: ContentFreeMemoryHealth['degradeReason']): string {
  switch (reason) {
    case 'none':
      return tr('settings.memory.redesign.degradeReasons.none')
    case 'embedding_unavailable':
      return tr('settings.memory.redesign.degradeReasons.embedding_unavailable')
    case 'queue_backpressure':
      return tr('settings.memory.redesign.degradeReasons.queue_backpressure')
    case 'vector_rebuilding':
      return tr('settings.memory.redesign.degradeReasons.vector_rebuilding')
  }
}

function directiveStatusLabel(status: MemoryDirectiveItem['status']): string {
  switch (status) {
    case 'active':
      return tr('settings.memory.redesign.directiveStatus.active')
    case 'draft':
      return tr('settings.memory.redesign.directiveStatus.draft')
    case 'rejected':
      return tr('settings.memory.redesign.directiveStatus.rejected')
    default:
      return status
  }
}

function directiveRejectionReasonLabel(reason: string): string {
  switch (reason) {
    case 'capacity':
      return tr('settings.memory.redesign.directiveCapacityTitle')
    case 'unavailable':
      return tr('settings.deepchatAgents.memoryManager.commandRejected.unavailable')
    case 'not-found':
      return tr('settings.deepchatAgents.memoryManager.commandRejected.notFound')
    case 'invalid-state':
      return tr('settings.deepchatAgents.memoryManager.commandRejected.invalidState')
    case 'conflict':
      return tr('settings.deepchatAgents.memoryManager.commandRejected.conflict')
    case 'stale':
      return tr('settings.deepchatAgents.memoryManager.commandRejected.stale')
    case 'anchored':
      return tr('settings.deepchatAgents.memoryManager.commandRejected.anchored')
    default:
      return reason
  }
}

function vectorStatusBadge(h: ContentFreeMemoryHealth): {
  label: string
  variant: 'outline' | 'secondary' | 'success' | 'warning' | 'destructive'
} {
  const formatVector = (status: string) =>
    tr('settings.memory.redesign.vectorStatusLine', { status })
  switch (h.vectorStatus) {
    case 'disabled':
      return {
        label: formatVector(tr('settings.acp.disabledBadge')),
        variant: 'outline'
      }
    case 'failed':
      return {
        label: formatVector(
          `${tr('settings.deepchatAgents.memoryManager.health.failed')} (${h.warmupFailed ?? 0})`
        ),
        variant: 'destructive'
      }
    case 'ready':
      return {
        label: formatVector(tr('settings.acp.auth.status.succeeded')),
        variant: 'success'
      }
    case 'idle_empty':
      return {
        label: formatVector(
          `${tr('settings.ocr.processStates.idle')} (${tr('settings.memory.redesign.emptyTitle')})`
        ),
        variant: 'secondary'
      }
    case 'uninitialized':
      return {
        label: formatVector(tr('settings.cronJobs.detail.neverRun')),
        variant: 'warning'
      }
    default:
      return {
        label: formatVector(tr('chat.acpExtensions.unknown')),
        variant: 'outline'
      }
  }
}

const DEFAULT_NOWLEDGE_URL = 'http://127.0.0.1:14242'
const DEFAULT_NOWLEDGE_TIMEOUT = 30000

export function MemorySettingsPage() {
  const agentOptions = signal<Array<{ value: string; title: string }>>([
    { value: 'deepchat', title: 'DeepChat' }
  ])
  const agentId = signal('deepchat')
  const memoryEnabled = signal(true)
  const personaEvolutionEnabled = signal(false)
  const memoryStatus = signal<MemoryStatusDto | null>(null)
  const statusError = signal<string | null>(null)
  const activeManagerTab = signal<'memories' | 'persona' | 'directives'>('memories')
  const refreshTick = signal(0)

  const directives = signal<MemoryDirectiveItem[]>([])
  const newDirectiveKind = signal<'instruction' | 'suppress_topic'>('instruction')
  const newDirectiveTopic = signal('')
  const newDirectiveText = signal('')
  const directiveError = signal<string | null>(null)
  const directiveBusy = signal(false)

  const clearConfirmOpen = signal(false)
  const clearingMemory = signal(false)
  const health = signal<ContentFreeMemoryHealth>({
    status: 'unknown',
    degradeReason: 'none',
    queueDepth: null,
    embeddingPending: null,
    avgLatencyMs: null,
    vectorStatus: 'unknown',
    openStores: null,
    openStoresHighWater: null,
    activeLeasesHighWater: null,
    totalRows: null,
    warmupFailed: null,
    checkedAtIso: null
  })

  // NowledgeMem explicit connection state (I10 & I11)
  const nowledgeState = signal<NowledgePluginState | null>(null)
  const nowledgeLoadError = signal<string | null>(null)
  const nowledgeActionError = signal<string | null>(null)
  const nowledgeActionMessage = signal<string | null>(null)
  const nowledgeDraftUrl = signal(DEFAULT_NOWLEDGE_URL)
  const nowledgeDraftApiKey = signal('')
  const nowledgeBusy = signal(false)
  const nowledgeReplaceConfirmOpen = signal(false)
  const nowledgeClearConfirmOpen = signal(false)

  const loading = signal(false)
  let memoryRefreshSeq = 0

  const syncNowledgeDraftFromState = (state: NowledgePluginState | null) => {
    nowledgeDraftUrl.set(state?.connection?.baseUrl ?? DEFAULT_NOWLEDGE_URL)
    nowledgeDraftApiKey.set('')
  }

  const refreshNowledge = async () => {
    if (coreStatus().state !== 'ready') return
    nowledgeLoadError.set(null)
    try {
      const state = await createNowledgeMemClient().getConnections()
      nowledgeState.set(state)
      syncNowledgeDraftFromState(state)
    } catch (error) {
      nowledgeState.set(null)
      nowledgeLoadError.set(
        error instanceof Error ? error.message : tr('settings.nowledgePlugin.loadFailed')
      )
    }
  }

  const refreshMemory = async (targetAgentId = agentId()) => {
    if (coreStatus().state !== 'ready') return
    const seq = ++memoryRefreshSeq
    loading.set(true)
    statusError.set(null)
    try {
      const cfg = createConfigClient()
      const client = createMemoryClient()
      const [agentsRes, resolvedRes, statusRes, healthRes, dirRes] = await Promise.allSettled([
        cfg.listAgents({ agentType: 'deepchat' }),
        cfg.resolveDeepChatAgentConfig(targetAgentId),
        client.getStatus(targetAgentId),
        client.getHealth(targetAgentId),
        client.listDirectives(targetAgentId)
      ])

      if (seq !== memoryRefreshSeq || agentId() !== targetAgentId) return

      if (agentsRes.status === 'fulfilled' && agentsRes.value.length > 0) {
        agentOptions.set(agentsRes.value.map((a) => ({ value: a.id, title: a.name || a.id })))
      }

      let resolvedEnabled = memoryEnabled()
      if (resolvedRes.status === 'fulfilled' && resolvedRes.value) {
        resolvedEnabled = Boolean(resolvedRes.value.memoryEnabled)
        memoryEnabled.set(resolvedEnabled)
        personaEvolutionEnabled.set(Boolean(resolvedRes.value.personaEvolutionEnabled))
      }

      // I05: Read exact activeMemoryCount & archivedMemoryCount from MemoryStatusDto;
      // NEVER fake zero counts when getStatus fails!
      if (statusRes.status === 'fulfilled') {
        memoryStatus.set(statusRes.value)
        statusError.set(null)
      } else {
        memoryStatus.set(null)
        const err = statusRes.reason
        statusError.set(err instanceof Error ? err.message : tr('common.error.requestFailed'))
      }

      const h = healthRes.status === 'fulfilled' ? healthRes.value : null
      if (h) {
        const circuitState = h.runtime?.agent?.queryEmbeddingCircuit?.state ?? 'closed'
        const embedErrors = h.embeddings?.error ?? 0
        const embedPending = h.embeddings?.pending ?? 0
        const embedStale = h.embeddings?.stale ?? 0
        const queueDepth = h.runtime?.process?.extractionQueue?.depth ?? 0
        const backlogPending = h.runtime?.process?.embeddingBacklog?.pending ?? 0
        const vectorStats = h.runtime?.process?.vector
        const warmupFailed = vectorStats?.warmupFailed ?? 0
        const openStores = vectorStats?.openStores ?? null
        const openStoresHighWater = vectorStats?.openStoresHighWater ?? null
        const activeLeasesHighWater = vectorStats?.activeLeasesHighWater ?? null
        const totalRows = typeof h.totalRows === 'number' ? h.totalRows : null
        const drainDist = h.runtime?.agent?.embedding?.drainDurationMs
        const avgLatencyMs =
          drainDist && drainDist.samples > 0 && drainDist.p50 !== null
            ? Math.round(drainDist.p50)
            : null
        let vectorStatus: VectorRuntimeStatus = 'unknown'
        if (!resolvedEnabled) {
          vectorStatus = 'disabled'
        } else if (vectorStats) {
          if (warmupFailed > 0) {
            vectorStatus = 'failed'
          } else if (vectorStats.openStores > 0) {
            vectorStatus = 'ready'
          } else if (h.totalRows === 0) {
            vectorStatus = 'idle_empty'
          } else {
            vectorStatus = 'uninitialized'
          }
        }

        let degradeReason: ContentFreeMemoryHealth['degradeReason'] = 'none'
        if (circuitState !== 'closed' || embedErrors > 0) {
          degradeReason = 'embedding_unavailable'
        } else if (queueDepth > 16 || backlogPending > 32) {
          degradeReason = 'queue_backpressure'
        } else if (embedPending > 0 || embedStale > 0 || warmupFailed > 0) {
          degradeReason = 'vector_rebuilding'
        }

        const statusVal: ContentFreeMemoryHealth['status'] = !resolvedEnabled
          ? 'disabled'
          : degradeReason !== 'none' || (h.maintenance?.failed ?? 0) > 0
            ? 'degraded'
            : 'healthy'

        health.set({
          status: statusVal,
          degradeReason,
          queueDepth,
          embeddingPending: embedPending,
          avgLatencyMs,
          vectorStatus,
          openStores,
          openStoresHighWater,
          activeLeasesHighWater,
          totalRows,
          warmupFailed: vectorStats ? warmupFailed : null,
          checkedAtIso: new Date().toISOString()
        })
      } else {
        health.set({
          status: resolvedEnabled ? 'unknown' : 'disabled',
          degradeReason: 'none',
          queueDepth: null,
          embeddingPending: null,
          avgLatencyMs: null,
          vectorStatus: resolvedEnabled ? 'unknown' : 'disabled',
          openStores: null,
          openStoresHighWater: null,
          activeLeasesHighWater: null,
          totalRows: null,
          warmupFailed: null,
          checkedAtIso: null
        })
      }

      if (dirRes.status === 'fulfilled') {
        directives.set(dirRes.value)
      }
      refreshTick.update((n) => n + 1)
    } finally {
      if (seq === memoryRefreshSeq) loading.set(false)
    }
  }

  effect(() => {
    const aid = agentId()
    if (coreStatus().state !== 'ready') return
    queueMicrotask(() => {
      void refreshMemory(aid)
      void refreshNowledge()
    })
  })

  const toggleMemoryEnabled = async (enabled: boolean) => {
    const previous = memoryEnabled()
    if (coreStatus().state !== 'ready') {
      if (offlinePreviewMode()) {
        memoryEnabled.set(enabled)
        health.update((prev) => ({
          ...prev,
          status: enabled ? 'unknown' : 'disabled',
          vectorStatus: enabled ? 'unknown' : 'disabled'
        }))
      } else {
        pushToast({
          title: tr('common.error.operationFailed'),
          description: tr('settings.memory.redesign.coreRuntimeUnavailable'),
          tone: 'error'
        })
      }
      return
    }
    memoryEnabled.set(enabled)
    try {
      await createConfigClient().updateDeepChatAgent(agentId(), {
        config: { memoryEnabled: enabled }
      })
      await refreshMemory(agentId())
    } catch (error) {
      memoryEnabled.set(previous)
      pushToast({
        title: tr('common.error.operationFailed'),
        description: error instanceof Error ? error.message : String(error),
        tone: 'error'
      })
    }
  }

  const addDirective = async () => {
    const content = newDirectiveText().trim()
    const kind = newDirectiveKind()
    const topic = newDirectiveTopic().trim()
    if (!content || directiveBusy()) return
    if (kind === 'suppress_topic' && !topic) {
      directiveError.set(tr('settings.memory.redesign.directiveTopicRequired'))
      return
    }
    if (coreStatus().state !== 'ready') {
      directiveError.set(tr('settings.memory.redesign.coreRuntimeUnavailable'))
      return
    }
    directiveBusy.set(true)
    directiveError.set(null)
    try {
      const payload =
        kind === 'suppress_topic'
          ? { kind: 'suppress_topic' as const, content, topic }
          : { kind: 'instruction' as const, content }
      const res = await createMemoryClient().createDirective(agentId(), payload)
      if (res.action === 'rejected') {
        directiveError.set(
          tr('settings.memory.redesign.directiveRejected', {
            reason: directiveRejectionReasonLabel(res.reason)
          })
        )
        return
      }
      newDirectiveText.set('')
      newDirectiveTopic.set('')
      await refreshMemory(agentId())
      pushToast({ title: tr('common.saved'), tone: 'success', durationMs: 1800 })
    } catch (error) {
      directiveError.set(
        error instanceof Error ? error.message : tr('common.error.operationFailed')
      )
    } finally {
      directiveBusy.set(false)
    }
  }

  const reviewDirective = async (directiveId: string, action: 'approve' | 'reject' | 'delete') => {
    if (directiveBusy() || coreStatus().state !== 'ready') return
    directiveBusy.set(true)
    directiveError.set(null)
    try {
      const client = createMemoryClient()
      const res =
        action === 'approve'
          ? await client.approveDirective(agentId(), directiveId)
          : action === 'reject'
            ? await client.rejectDirective(agentId(), directiveId)
            : await client.deleteDirective(agentId(), directiveId)
      if (res.action === 'rejected') {
        directiveError.set(
          tr('settings.memory.redesign.directiveActionRejected', {
            reason: directiveRejectionReasonLabel(res.reason)
          })
        )
      }
      await refreshMemory(agentId())
    } catch (error) {
      directiveError.set(
        error instanceof Error ? error.message : tr('common.error.operationFailed')
      )
    } finally {
      directiveBusy.set(false)
    }
  }

  // NowledgeMem helpers (I10 & I11)
  const savedNowledgeConnection = () => nowledgeState()?.connection ?? null
  const nowledgeDestinationChanged = () => {
    const saved = savedNowledgeConnection()
    if (!saved) return false
    return nowledgeDraftUrl().trim() !== saved.baseUrl.trim()
  }
  const nowledgeDraftDirty = () => {
    const saved = savedNowledgeConnection()
    const baselineUrl = saved?.baseUrl ?? DEFAULT_NOWLEDGE_URL
    return nowledgeDraftUrl().trim() !== baselineUrl.trim() || nowledgeDraftApiKey().length > 0
  }

  const saveNowledgeConnection = async (confirmedReplace = false) => {
    if (nowledgeBusy()) return
    const baseUrl = nowledgeDraftUrl().trim()
    if (!baseUrl) {
      nowledgeActionError.set(tr('settings.nowledgePlugin.serverUrlRequired'))
      return
    }
    if (coreStatus().state !== 'ready') {
      nowledgeActionError.set(tr('settings.memory.redesign.coreRuntimeUnavailable'))
      return
    }
    // I11: Changing destination must prompt explicitly and NEVER silently reuse old credentials
    if (nowledgeDestinationChanged() && !confirmedReplace) {
      nowledgeActionError.set(null)
      nowledgeReplaceConfirmOpen.set(true)
      return
    }

    nowledgeBusy.set(true)
    nowledgeActionError.set(null)
    nowledgeActionMessage.set(null)
    try {
      const saved = savedNowledgeConnection()
      const nextState = await createNowledgeMemClient().saveConnection({
        baseUrl,
        timeout: saved?.timeout ?? DEFAULT_NOWLEDGE_TIMEOUT,
        ...(nowledgeDraftApiKey() ? { apiKey: nowledgeDraftApiKey() } : {}),
        replace: confirmedReplace
      })
      nowledgeState.set(nextState)
      nowledgeReplaceConfirmOpen.set(false)
      syncNowledgeDraftFromState(nextState)
      if (!nextState.activationFailed) {
        nowledgeActionMessage.set(tr('settings.nowledgePlugin.verified'))
        pushToast({
          title: tr('settings.nowledgePlugin.verified'),
          description: nextState.connection?.baseUrl,
          tone: 'success'
        })
      }
    } catch (error) {
      const msg = error instanceof Error ? error.message : tr('settings.nowledgePlugin.saveFailed')
      nowledgeActionError.set(msg)
      pushToast({
        title: tr('settings.nowledgePlugin.saveFailed'),
        description: msg,
        tone: 'error'
      })
    } finally {
      nowledgeBusy.set(false)
    }
  }

  const clearNowledgeConnections = async () => {
    if (nowledgeBusy()) return
    if (coreStatus().state !== 'ready') {
      nowledgeActionError.set(tr('settings.memory.redesign.coreRuntimeUnavailable'))
      return
    }
    nowledgeBusy.set(true)
    nowledgeActionError.set(null)
    nowledgeActionMessage.set(null)
    try {
      const nextState = await createNowledgeMemClient().clearConnections()
      nowledgeState.set(nextState)
      syncNowledgeDraftFromState(nextState)
      nowledgeClearConfirmOpen.set(false)
      pushToast({
        title: tr('settings.nowledgePlugin.clearConnections'),
        tone: 'success',
        durationMs: 2000
      })
    } catch (error) {
      const msg = error instanceof Error ? error.message : tr('settings.nowledgePlugin.saveFailed')
      nowledgeActionError.set(msg)
      // Restore true persisted state on failure
      await refreshNowledge()
      pushToast({
        title: tr('common.error.operationFailed'),
        description: msg,
        tone: 'error'
      })
    } finally {
      nowledgeBusy.set(false)
    }
  }

  const testSavedNowledgeConnection = async () => {
    if (nowledgeBusy() || !savedNowledgeConnection() || nowledgeDraftDirty()) return
    if (coreStatus().state !== 'ready') return
    nowledgeBusy.set(true)
    nowledgeActionError.set(null)
    nowledgeActionMessage.set(null)
    try {
      const res = await createNowledgeMemClient().testConnection()
      if (res.success) {
        nowledgeActionMessage.set(res.message || tr('settings.nowledgePlugin.verified'))
        pushToast({
          title: tr('settings.data.cloudSync.testSuccessTitle'),
          description: savedNowledgeConnection()?.baseUrl,
          tone: 'success',
          durationMs: 2200
        })
      } else {
        const errText = res.error || tr('settings.data.cloudSync.testFailedTitle')
        nowledgeActionError.set(errText)
        pushToast({
          title: tr('settings.data.cloudSync.testFailedTitle'),
          description: errText,
          tone: 'error'
        })
      }
    } catch (error) {
      const msg = error instanceof Error ? error.message : String(error)
      nowledgeActionError.set(msg)
      pushToast({
        title: tr('settings.data.cloudSync.testFailedTitle'),
        description: msg,
        tone: 'error'
      })
    } finally {
      nowledgeBusy.set(false)
    }
  }

  const memoryCountSummary = () => {
    if (statusError()) {
      return tr('settings.memory.redesign.memoryCountUnavailable')
    }
    const st = memoryStatus()
    if (!st) {
      return coreStatus().state === 'ready' ? tr('common.loading') : '—'
    }
    return tr('settings.memory.redesign.memoryCount', {
      active: st.activeMemoryCount,
      archived: st.archivedMemoryCount
    })
  }

  const personaDraftCount = () => memoryStatus()?.personaDraftCount ?? 0
  const directiveDraftCount = () => memoryStatus()?.directiveDraftCount ?? 0
  const conflictCount = () => memoryStatus()?.conflictCount ?? 0

  return (
    <SettingsPageShell
      title={tr('routes.settings-memory')}
      description={tr('settings.memory.description')}
      action={
        <View class="flex-row items-center gap-2">
          <View class="w-40">
            <Select
              value={agentId()}
              items={agentOptions()}
              onChange={(val) => {
                if (val) agentId.set(val)
              }}
            />
          </View>
          <Button
            variant="outline"
            size="sm"
            icon="refresh-cw"
            label={tr('mcp.tools.refresh')}
            loading={loading()}
            onPress={() => {
              void refreshMemory()
              void refreshNowledge()
            }}
          />
        </View>
      }
    >
      <SettingsSectionCard title={tr('settings.memory.tabConfig')}>
        <If when={Boolean(statusError())}>
          <InlineError message={statusError()!} onRetry={() => void refreshMemory()} />
        </If>
        <SettingsFieldRow
          label={
            memoryEnabled()
              ? tr('settings.memory.redesign.statusEnabled')
              : tr('settings.memory.redesign.statusDisabled')
          }
          description={memoryCountSummary()}
          control={
            <Switch
              testID="memory-enable-switch"
              checked={memoryEnabled()}
              onChange={(v) => void toggleMemoryEnabled(v)}
            />
          }
        />
        <View class="flex-row items-center gap-2 flex-wrap">
          <If when={personaDraftCount() > 0}>
            <Badge
              label={tr('settings.memory.redesign.personaDraftBadge', {
                count: personaDraftCount()
              })}
              variant="warning"
            />
          </If>
          <If when={conflictCount() > 0}>
            <Badge
              label={tr('settings.memory.redesign.conflictBadge', {
                count: conflictCount()
              })}
              variant="destructive"
            />
          </If>
          <If when={directiveDraftCount() > 0}>
            <Badge
              label={tr('settings.memory.redesign.directiveDraftBadge', {
                count: directiveDraftCount()
              })}
              variant="info"
            />
          </If>
        </View>
        <View class="flex-row items-center gap-2 flex-wrap">
          <Button
            variant="outline"
            size="sm"
            icon="refresh-cw"
            label={tr('settings.memory.redesign.rebuildVectorIndex')}
            onPress={() => {
              if (coreStatus().state !== 'ready') return
              void createMemoryClient()
                .reindex(agentId())
                .then(() =>
                  pushToast({
                    title: tr('settings.memory.redesign.reindexStarted'),
                    tone: 'info',
                    durationMs: 2000
                  })
                )
                .catch((err) =>
                  pushToast({
                    title: tr('common.error.operationFailed'),
                    description: err instanceof Error ? err.message : String(err),
                    tone: 'error'
                  })
                )
            }}
          />
          <Button
            variant="destructive"
            size="sm"
            icon="trash-2"
            label={tr('common.clear')}
            onPress={() => clearConfirmOpen.set(true)}
          />
        </View>
      </SettingsSectionCard>

      {/* Diagnostics card ALWAYS mounted and visible for Wave 1 I06 + App.test.tsx */}
      <SettingsSectionCard title={tr('settings.memory.redesign.tabDiagnostics')}>
        <View testID="memory-health-panel" class="gap-2">
          <View class="flex-row flex-wrap items-center gap-2">
            <StatusPill
              status={
                health().status === 'healthy'
                  ? 'connected'
                  : health().status === 'disabled' || health().status === 'unknown'
                    ? 'idle'
                    : 'warning'
              }
              label={tr('settings.memory.redesign.statusLine', {
                status: healthStatusLabel(health().status)
              })}
            />
            <Badge
              label={tr('settings.memory.redesign.degradeLine', {
                reason: degradeReasonLabel(health().degradeReason)
              })}
              variant="outline"
            />
            <Badge
              label={vectorStatusBadge(health()).label}
              variant={vectorStatusBadge(health()).variant}
            />
            <Badge
              label={`${tr('settings.memory.redesign.vectorResources')}: ${health().openStores === null ? '—' : health().openStores}`}
              variant="secondary"
            />
            <Badge
              label={`${tr('settings.deepchatAgents.memoryManager.health.totalRows')}: ${health().totalRows === null ? '—' : health().totalRows}`}
              variant="secondary"
            />
            <Badge
              label={`${tr('settings.memory.redesign.extractionQueueDepth')}: ${health().queueDepth === null ? '—' : health().queueDepth}`}
              variant="secondary"
            />
            <Badge
              label={`${tr('settings.memory.redesign.recallP50')}: ${health().avgLatencyMs === null ? '—' : `${health().avgLatencyMs}ms`}`}
              variant="secondary"
            />
            <If when={health().embeddingPending !== null && (health().embeddingPending ?? 0) > 0}>
              <Badge
                label={`${tr('settings.deepchatAgents.memoryManager.health.pending')}: ${health().embeddingPending}`}
                variant="outline"
              />
            </If>
          </View>
          <If
            when={health().openStoresHighWater !== null && health().activeLeasesHighWater !== null}
          >
            <Text class="text-xs text-muted-foreground">
              {tr('settings.memory.redesign.resourceHighWater', {
                stores: health().openStoresHighWater!,
                leases: health().activeLeasesHighWater!
              })}
            </Text>
          </If>
          <Text class="text-xs text-muted-foreground">
            {tr('settings.memory.redesign.processWideDescription')}
          </Text>
          <If when={Boolean(health().checkedAtIso)}>
            <Text class="text-xs text-muted-foreground">{health().checkedAtIso}</Text>
          </If>
        </View>
      </SettingsSectionCard>

      {/* Single-memory browsing, lineage, lifecycle (I07) + Persona drafts (I08) + Directives */}
      <SettingsSectionCard title={tr('settings.memory.redesign.tabMemories')}>
        <Tabs
          value={activeManagerTab()}
          items={[
            {
              id: 'memories',
              label: tr('settings.memory.redesign.tabMemories'),
              icon: 'list'
            },
            {
              id: 'persona',
              label:
                personaDraftCount() > 0 || conflictCount() > 0
                  ? `${tr('settings.memory.redesign.tabPersona')} (${personaDraftCount() + conflictCount()})`
                  : tr('settings.memory.redesign.tabPersona'),
              icon: 'user'
            },
            {
              id: 'directives',
              label: `${tr('settings.memory.redesign.tabDirectives')} (${directives().length})`,
              icon: 'shield'
            }
          ]}
          onChange={(id) => {
            if (id === 'memories' || id === 'persona' || id === 'directives') {
              activeManagerTab.set(id)
            }
          }}
        />

        <If when={activeManagerTab() === 'memories'}>
          <MemoryListBrowserSection
            agentId={() => agentId()}
            memoryEnabled={() => memoryEnabled()}
            refreshTick={() => refreshTick()}
            onMutated={() => void refreshMemory(agentId())}
          />
        </If>

        <If when={activeManagerTab() === 'persona'}>
          <MemoryPersonaReviewSection
            agentId={() => agentId()}
            personaEvolutionEnabled={() => personaEvolutionEnabled()}
            expectedDraftCount={() => personaDraftCount()}
            refreshTick={() => refreshTick()}
            onMutated={() => void refreshMemory(agentId())}
          />
        </If>

        <If when={activeManagerTab() === 'directives'}>
          <View class="gap-3">
            <If when={Boolean(directiveError())}>
              <InlineError message={directiveError()!} />
            </If>
            <View class="flex-row flex-wrap items-end gap-2">
              <View class="w-40">
                <Select
                  value={newDirectiveKind()}
                  items={[
                    {
                      value: 'instruction',
                      title: tr('settings.memory.redesign.directiveKind.instruction')
                    },
                    {
                      value: 'suppress_topic',
                      title: tr('settings.memory.redesign.directiveKind.suppress_topic')
                    }
                  ]}
                  onChange={(v) => {
                    if (v === 'instruction' || v === 'suppress_topic') newDirectiveKind.set(v)
                  }}
                />
              </View>
              <If when={newDirectiveKind() === 'suppress_topic'}>
                <View class="w-40">
                  <Input
                    value={newDirectiveTopic()}
                    placeholder={tr('settings.memory.redesign.directiveTopicLabel')}
                    onChange={(v) => newDirectiveTopic.set(v)}
                  />
                </View>
              </If>
              <View class="flex-1 min-w-44">
                <Input
                  value={newDirectiveText()}
                  placeholder={tr('settings.memory.redesign.tabDirectives')}
                  onChange={(v) => newDirectiveText.set(v)}
                />
              </View>
              <Button
                variant="outline"
                size="md"
                icon="plus"
                loading={directiveBusy()}
                label={tr('common.add')}
                onPress={() => void addDirective()}
              />
            </View>
            <If when={directives().length === 0}>
              <Text class="text-xs text-muted-foreground">
                {tr('settings.memory.redesign.directiveEmptyTitle')}
              </Text>
            </If>
            <Each of={directives()}>
              {(dir) => (
                <View class="flex-row items-center justify-between gap-2 rounded-lg border border-border bg-background px-3 py-2">
                  <View class="flex-1 min-w-0 gap-1">
                    <Text class="text-xs text-foreground">{dir().content}</Text>
                    <View class="flex-row flex-wrap gap-1.5">
                      <Badge
                        label={tr(`settings.memory.redesign.directiveKind.${dir().kind}`)}
                        variant="outline"
                      />
                      <Badge
                        label={directiveStatusLabel(dir().status)}
                        variant={dir().status === 'draft' ? 'warning' : 'secondary'}
                      />
                      <If when={Boolean(dir().topic)}>
                        <Badge
                          label={tr('settings.memory.redesign.directiveTopicValue', {
                            topic: dir().topic!
                          })}
                          variant="outline"
                        />
                      </If>
                    </View>
                  </View>
                  <View class="flex-row items-center gap-1 shrink-0">
                    <If when={dir().status === 'draft'}>
                      <Button
                        variant="outline"
                        size="sm"
                        disabled={directiveBusy()}
                        label={tr('settings.deepchatAgents.memoryManager.approve')}
                        onPress={() => void reviewDirective(dir().id, 'approve')}
                      />
                      <Button
                        variant="ghost"
                        size="sm"
                        disabled={directiveBusy()}
                        label={tr('settings.deepchatAgents.memoryManager.reject')}
                        onPress={() => void reviewDirective(dir().id, 'reject')}
                      />
                    </If>
                    <Button
                      variant="ghost"
                      size="icon"
                      icon="trash-2"
                      disabled={directiveBusy()}
                      accessibilityLabel={tr('settings.memory.redesign.directiveDeleteAction')}
                      onPress={() => void reviewDirective(dir().id, 'delete')}
                    />
                  </View>
                </View>
              )}
            </Each>
          </View>
        </If>
      </SettingsSectionCard>

      {/* NowledgeMem explicit connection management (I10 & I11) */}
      <SettingsSectionCard
        title={tr('settings.nowledgePlugin.title')}
        description={tr('settings.nowledgePlugin.description')}
        action={
          <StatusPill
            status={
              nowledgeLoadError()
                ? 'error'
                : savedNowledgeConnection()
                  ? nowledgeState()?.activationFailed
                    ? 'warning'
                    : 'connected'
                  : 'idle'
            }
            label={
              nowledgeLoadError()
                ? tr('settings.nowledgePlugin.unavailable')
                : savedNowledgeConnection()
                  ? tr('common.enabled')
                  : tr('common.disabled')
            }
          />
        }
      >
        <If when={Boolean(nowledgeLoadError())}>
          <InlineError message={nowledgeLoadError()!} onRetry={() => void refreshNowledge()} />
        </If>

        <If when={Boolean(nowledgeState()?.activationFailed)}>
          <InlineError message={tr('settings.nowledgePlugin.activationFailed')} />
        </If>

        <If when={Boolean(nowledgeActionError())}>
          <InlineError message={nowledgeActionError()!} />
        </If>

        <If when={Boolean(nowledgeActionMessage())}>
          <Text class="text-xs text-foreground">{nowledgeActionMessage()}</Text>
        </If>

        <If when={Boolean(savedNowledgeConnection())}>
          <View class="rounded-md border border-border bg-background p-2.5 gap-1">
            <View class="flex-row items-center justify-between gap-2">
              <Text class="text-xs font-medium text-foreground">
                {tr('settings.nowledgePlugin.savedConnection', {
                  url: savedNowledgeConnection()!.baseUrl
                })}
              </Text>
              <Badge
                label={
                  savedNowledgeConnection()!.hasApiKey
                    ? tr('settings.nowledgePlugin.apiKeySaved')
                    : tr('settings.nowledgePlugin.noApiKey')
                }
                variant="outline"
              />
            </View>
            <If when={Boolean(savedNowledgeConnection()!.verifiedAt)}>
              <Text class="text-xs text-muted-foreground">
                {tr('settings.nowledgePlugin.verifiedAt', {
                  time: new Date(savedNowledgeConnection()!.verifiedAt).toLocaleString()
                })}
              </Text>
            </If>
          </View>
        </If>

        <View class="gap-2.5">
          <Input
            testID="nowledge-mem-base-url-input"
            label={tr('settings.nowledgePlugin.serverUrl')}
            value={nowledgeDraftUrl()}
            placeholder={DEFAULT_NOWLEDGE_URL}
            onChange={(v) => {
              nowledgeDraftUrl.set(v)
              nowledgeActionError.set(null)
              nowledgeActionMessage.set(null)
            }}
          />
          <Input
            testID="nowledge-mem-api-key-input"
            label={tr('settings.nowledgePlugin.apiKey')}
            masked
            value={nowledgeDraftApiKey()}
            placeholder={
              savedNowledgeConnection()?.hasApiKey && !nowledgeDestinationChanged()
                ? tr('settings.nowledgePlugin.savedKey')
                : tr('settings.nowledgePlugin.enterKey')
            }
            description={
              nowledgeDestinationChanged()
                ? tr('settings.nowledgePlugin.destinationChangedHint')
                : undefined
            }
            onChange={(v) => {
              nowledgeDraftApiKey.set(v)
              nowledgeActionError.set(null)
              nowledgeActionMessage.set(null)
            }}
          />
        </View>

        <View class="flex-row flex-wrap items-center gap-2 pt-1">
          <Button
            testID="nowledge-mem-save-button"
            variant="primary"
            size="sm"
            icon="save"
            loading={nowledgeBusy()}
            disabled={!nowledgeDraftUrl().trim() || Boolean(nowledgeLoadError())}
            label={
              nowledgeBusy()
                ? tr('settings.nowledgePlugin.verifying')
                : tr('settings.nowledgePlugin.verifySave')
            }
            onPress={() => void saveNowledgeConnection(false)}
          />
          <If when={nowledgeDraftDirty()}>
            <Button
              variant="ghost"
              size="sm"
              disabled={nowledgeBusy()}
              label={tr('common.cancel')}
              onPress={() => {
                syncNowledgeDraftFromState(nowledgeState())
                nowledgeActionError.set(null)
                nowledgeActionMessage.set(null)
              }}
            />
          </If>
          <If when={Boolean(savedNowledgeConnection())}>
            <Button
              testID="nowledge-mem-test-saved-button"
              variant="outline"
              size="sm"
              disabled={nowledgeBusy() || nowledgeDraftDirty()}
              label={
                nowledgeDraftDirty()
                  ? tr('settings.nowledgePlugin.testSaveDraftFirst', {
                      action: tr('settings.data.cloudSync.test')
                    })
                  : tr('settings.data.cloudSync.test')
              }
              onPress={() => void testSavedNowledgeConnection()}
            />
            <Button
              testID="nowledge-mem-clear-button"
              variant="destructive"
              size="sm"
              icon="trash-2"
              disabled={nowledgeBusy()}
              label={tr('settings.nowledgePlugin.clearConnections')}
              onPress={() => nowledgeClearConfirmOpen.set(true)}
            />
          </If>
        </View>
      </SettingsSectionCard>

      <ConfirmDialog
        open={clearConfirmOpen()}
        title={tr('common.clear')}
        description={tr('settings.memory.description')}
        confirmLabel={tr('common.confirm')}
        cancelLabel={tr('common.cancel')}
        destructive
        loading={clearingMemory()}
        onConfirm={() => {
          if (clearingMemory()) return
          if (coreStatus().state !== 'ready') {
            clearConfirmOpen.set(false)
            return
          }
          clearingMemory.set(true)
          void createMemoryClient()
            .clear(agentId())
            .then(() => {
              clearConfirmOpen.set(false)
              return refreshMemory()
            })
            .catch((err) =>
              pushToast({
                title: tr('common.error.operationFailed'),
                description: err instanceof Error ? err.message : String(err),
                tone: 'error'
              })
            )
            .finally(() => clearingMemory.set(false))
        }}
        onCancel={() => {
          if (!clearingMemory()) clearConfirmOpen.set(false)
        }}
      />

      <ConfirmDialog
        open={nowledgeReplaceConfirmOpen()}
        title={tr('settings.nowledgePlugin.replaceTitle')}
        description={`${tr('settings.nowledgePlugin.replace')} (${nowledgeDraftUrl().trim()})`}
        confirmLabel={tr('settings.nowledgePlugin.verifySave')}
        cancelLabel={tr('common.cancel')}
        loading={nowledgeBusy()}
        onConfirm={() => void saveNowledgeConnection(true)}
        onCancel={() => {
          if (!nowledgeBusy()) nowledgeReplaceConfirmOpen.set(false)
        }}
      />

      <ConfirmDialog
        open={nowledgeClearConfirmOpen()}
        title={tr('settings.nowledgePlugin.clearConnections')}
        description={tr('settings.nowledgePlugin.clearConfirm')}
        confirmLabel={tr('common.confirm')}
        cancelLabel={tr('common.cancel')}
        destructive
        loading={nowledgeBusy()}
        onConfirm={() => void clearNowledgeConnections()}
        onCancel={() => {
          if (!nowledgeBusy()) nowledgeClearConfirmOpen.set(false)
        }}
      />
    </SettingsPageShell>
  )
}
