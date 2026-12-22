import { effect, signal, Text, View } from 'nsh'
import {
  coreStatus,
  createConfigClient,
  createMemoryClient,
  createNowledgeMemClient
} from '../../../api'
import {
  Badge,
  Button,
  ConfirmDialog,
  Input,
  pushToast,
  Select,
  StatusPill,
  Switch,
  tr
} from '../../../ui'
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
interface ContentFreeMemoryHealth {
  status: 'healthy' | 'degraded' | 'disabled' | 'unknown'
  degradeReason: 'none' | 'embedding_unavailable' | 'queue_backpressure' | 'vector_rebuilding'
  queueDepth: number | null
  embeddingPending: number | null
  avgLatencyMs: number | null
  vectorReady: boolean | null
  checkedAtIso: string | null
}

interface DirectiveRow {
  id: string
  content: string
  status: string
}

export function MemorySettingsPage() {
  const agentOptions = signal<Array<{ value: string; title: string }>>([
    { value: 'deepchat', title: 'DeepChat' }
  ])
  const agentId = signal('deepchat')
  const memoryEnabled = signal(true)
  const activeCount = signal(0)
  const archivedCount = signal(0)
  const directives = signal<DirectiveRow[]>([])
  const newDirectiveText = signal('')
  const clearConfirmOpen = signal(false)
  const health = signal<ContentFreeMemoryHealth>({
    status: 'unknown',
    degradeReason: 'none',
    queueDepth: null,
    embeddingPending: null,
    avgLatencyMs: null,
    vectorReady: null,
    checkedAtIso: null
  })
  const nowledgeEnabled = signal(false)
  const nowledgeBaseUrl = signal('http://127.0.0.1:14242')
  const loading = signal(false)

  const refreshMemory = async (targetAgentId = agentId()) => {
    if (coreStatus().state !== 'ready') return
    loading.set(true)
    try {
      const cfg = createConfigClient()
      const client = createMemoryClient()
      const [agents, resolvedCfg, status, h, dirList, nm] = await Promise.all([
        cfg.listAgents({ agentType: 'deepchat' }).catch(() => []),
        cfg.resolveDeepChatAgentConfig(targetAgentId).catch(() => null),
        client.getStatus(targetAgentId).catch(() => null),
        client.getHealth(targetAgentId).catch(() => null),
        client.listDirectives(targetAgentId).catch(() => []),
        createNowledgeMemClient()
          .getConfig()
          .catch(() => null)
      ])

      if (agents.length > 0) {
        agentOptions.set(agents.map((a) => ({ value: a.id, title: a.name || a.id })))
      }
      if (resolvedCfg) {
        memoryEnabled.set(Boolean(resolvedCfg.memoryEnabled))
      }
      if (status) {
        const st = status as unknown as Record<string, unknown>
        activeCount.set(
          typeof st.active === 'number' ? st.active : typeof st.total === 'number' ? st.total : 0
        )
        archivedCount.set(typeof st.archived === 'number' ? st.archived : 0)
      }
      if (h) {
        const circuitState = h.runtime?.agent?.queryEmbeddingCircuit?.state ?? 'closed'
        const embedErrors = h.embeddings?.error ?? 0
        const embedPending = h.embeddings?.pending ?? 0
        const embedStale = h.embeddings?.stale ?? 0
        const queueDepth = h.runtime?.process?.extractionQueue?.depth ?? 0
        const backlogPending = h.runtime?.process?.embeddingBacklog?.pending ?? 0
        const vectorStats = h.runtime?.process?.vector
        const warmupFailed = vectorStats?.warmupFailed ?? 0
        const drainDist = h.runtime?.agent?.embedding?.drainDurationMs
        const avgLatencyMs =
          drainDist && drainDist.samples > 0 && drainDist.p50 !== null
            ? Math.round(drainDist.p50)
            : null
        const vectorReady = vectorStats
          ? warmupFailed === 0 && (vectorStats.openStores > 0 || h.totalRows === 0)
          : null

        let degradeReason: ContentFreeMemoryHealth['degradeReason'] = 'none'
        if (circuitState !== 'closed' || embedErrors > 0) {
          degradeReason = 'embedding_unavailable'
        } else if (queueDepth > 16 || backlogPending > 32) {
          degradeReason = 'queue_backpressure'
        } else if (embedPending > 0 || embedStale > 0 || warmupFailed > 0) {
          degradeReason = 'vector_rebuilding'
        }

        const isEnabled = resolvedCfg ? Boolean(resolvedCfg.memoryEnabled) : memoryEnabled()
        const status: ContentFreeMemoryHealth['status'] = !isEnabled
          ? 'disabled'
          : degradeReason !== 'none' || (h.maintenance?.failed ?? 0) > 0
            ? 'degraded'
            : 'healthy'

        health.set({
          status,
          degradeReason,
          queueDepth,
          embeddingPending: embedPending,
          avgLatencyMs,
          vectorReady,
          checkedAtIso: new Date().toISOString()
        })
      } else {
        health.set({
          status: memoryEnabled() ? 'unknown' : 'disabled',
          degradeReason: 'none',
          queueDepth: null,
          embeddingPending: null,
          avgLatencyMs: null,
          vectorReady: null,
          checkedAtIso: null
        })
      }
      directives.set(
        dirList.map((d) => {
          const rec = d as unknown as Record<string, unknown>
          return {
            id: String(rec.id ?? ''),
            content: String(rec.text ?? rec.content ?? rec.rule ?? ''),
            status: String(rec.status ?? 'active')
          }
        })
      )
      if (nm) {
        nowledgeEnabled.set(Boolean(nm.baseUrl))
        if (nm.baseUrl) nowledgeBaseUrl.set(nm.baseUrl)
      }
    } finally {
      loading.set(false)
    }
  }

  effect(() => {
    const aid = agentId()
    if (coreStatus().state !== 'ready') return
    queueMicrotask(() => void refreshMemory(aid))
  })

  const toggleMemoryEnabled = async (enabled: boolean) => {
    memoryEnabled.set(enabled)
    if (coreStatus().state === 'ready') {
      await createConfigClient()
        .updateDeepChatAgent(agentId(), { config: { memoryEnabled: enabled } })
        .catch(() => {})
    }
  }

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
            onPress={() => void refreshMemory()}
          />
        </View>
      }
    >
      <SettingsSectionCard title={tr('settings.memory.tabConfig')}>
        <SettingsFieldRow
          label={
            memoryEnabled()
              ? tr('settings.memory.redesign.statusEnabled')
              : tr('settings.memory.redesign.statusDisabled')
          }
          description={tr('settings.memory.redesign.memoryCount', {
            active: activeCount(),
            archived: archivedCount()
          })}
          control={
            <Switch
              testID="memory-enable-switch"
              checked={memoryEnabled()}
              onChange={(v) => void toggleMemoryEnabled(v)}
            />
          }
        />
        <View class="flex-row items-center gap-2 flex-wrap">
          <Button
            variant="outline"
            size="sm"
            icon="refresh-cw"
            label="Rebuild Vector Index"
            onPress={() => {
              if (coreStatus().state === 'ready') {
                void createMemoryClient()
                  .reindex(agentId())
                  .then(() =>
                    pushToast({ title: 'Memory reindex started', tone: 'info', durationMs: 2000 })
                  )
              }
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
              label={`Status: ${health().status}`}
            />
            <Badge label={`Degrade: ${health().degradeReason}`} variant="outline" />
            <Badge
              label={`Queue: ${health().queueDepth === null ? '—' : health().queueDepth}`}
              variant="secondary"
            />
            <Badge
              label={`Latency: ${health().avgLatencyMs === null ? '—' : `${health().avgLatencyMs}ms`}`}
              variant="secondary"
            />
            <Badge
              label={`Vector Ready: ${health().vectorReady === null ? 'unknown' : health().vectorReady ? 'true' : 'false'}`}
              variant={
                health().vectorReady === null
                  ? 'outline'
                  : health().vectorReady
                    ? 'success'
                    : 'warning'
              }
            />
            <If when={health().embeddingPending !== null && (health().embeddingPending ?? 0) > 0}>
              <Badge label={`Pending: ${health().embeddingPending}`} variant="outline" />
            </If>
          </View>
          <Text class="text-xs text-muted-foreground">
            {health().checkedAtIso ?? 'Not yet inspected'}
          </Text>
        </View>
      </SettingsSectionCard>

      <SettingsSectionCard
        title={`${tr('settings.memory.redesign.tabDirectives')} (${directives().length})`}
      >
        <View class="flex-row items-end gap-2">
          <Input
            value={newDirectiveText()}
            placeholder={tr('settings.memory.redesign.tabDirectives')}
            class="flex-1"
            onChange={(v) => newDirectiveText.set(v)}
          />
          <Button
            variant="outline"
            size="md"
            icon="plus"
            label={tr('common.add')}
            onPress={() => {
              const text = newDirectiveText().trim()
              if (!text || coreStatus().state !== 'ready') return
              void createMemoryClient()
                .createDirective(agentId(), { content: text } as never)
                .then(() => {
                  newDirectiveText.set('')
                  return refreshMemory()
                })
                .catch(() => {})
            }}
          />
        </View>
        <Each of={directives()}>
          {(dir) => (
            <View class="flex-row items-center justify-between gap-2 rounded-lg border border-border bg-background px-3 py-2">
              <View class="flex-1 min-w-0 gap-0.5">
                <Text class="text-xs text-foreground">{dir().content}</Text>
                <Badge label={dir().status} variant="outline" />
              </View>
              <Button
                variant="ghost"
                size="icon"
                icon="trash-2"
                accessibilityLabel="Delete directive"
                onPress={() => {
                  if (coreStatus().state === 'ready') {
                    void createMemoryClient()
                      .deleteDirective(agentId(), dir().id)
                      .then(() => refreshMemory())
                      .catch(() => {})
                  }
                }}
              />
            </View>
          )}
        </Each>
      </SettingsSectionCard>

      <SettingsSectionCard title="NowledgeMem">
        <SettingsFieldRow
          label="NowledgeMem"
          control={
            <Switch
              checked={nowledgeEnabled()}
              onChange={(v) => {
                nowledgeEnabled.set(v)
                if (coreStatus().state === 'ready' && v) {
                  void createNowledgeMemClient()
                    .updateConfig({ baseUrl: nowledgeBaseUrl() })
                    .catch(() => {})
                }
              }}
            />
          }
        />
        <View class="flex-row items-end gap-2">
          <View class="flex-1">
            <Input
              label="Endpoint"
              value={nowledgeBaseUrl()}
              onChange={(v) => nowledgeBaseUrl.set(v)}
            />
          </View>
          <Button
            variant="outline"
            size="md"
            label={tr('settings.data.cloudSync.test')}
            onPress={() => {
              if (coreStatus().state === 'ready') {
                void createNowledgeMemClient()
                  .testConnection()
                  .then((res) =>
                    pushToast({
                      title: res.success
                        ? tr('settings.data.cloudSync.testSuccessTitle')
                        : tr('settings.data.cloudSync.testFailedTitle'),
                      tone: res.success ? 'success' : 'error',
                      durationMs: 2200
                    })
                  )
              }
            }}
          />
        </View>
      </SettingsSectionCard>

      <ConfirmDialog
        open={clearConfirmOpen()}
        title={tr('common.clear')}
        description={tr('settings.memory.description')}
        confirmLabel={tr('common.confirm')}
        cancelLabel={tr('common.cancel')}
        destructive
        onConfirm={() => {
          clearConfirmOpen.set(false)
          if (coreStatus().state === 'ready') {
            void createMemoryClient()
              .clear(agentId())
              .then(() => refreshMemory())
          }
        }}
        onCancel={() => clearConfirmOpen.set(false)}
      />
    </SettingsPageShell>
  )
}
