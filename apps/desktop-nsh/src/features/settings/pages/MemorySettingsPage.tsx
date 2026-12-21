import { signal, Text, View } from 'nsh'
import { coreStatus, createMemoryClient, createNowledgeMemClient } from '../../../api'
import { Badge, Button, Input, pushToast, StatusPill, Switch } from '../../../ui'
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
  queueDepth: number
  avgLatencyMs: number
  vectorReady: boolean
  checkedAtIso: string
}

export function MemorySettingsPage() {
  const memoryEnabled = signal(true)
  const agentId = signal('deepchat')
  const totalCount = signal(0)
  const health = signal<ContentFreeMemoryHealth>({
    status: 'healthy',
    degradeReason: 'none',
    queueDepth: 0,
    avgLatencyMs: 18,
    vectorReady: true,
    checkedAtIso: new Date().toISOString()
  })
  const nowledgeEnabled = signal(false)
  const nowledgeBaseUrl = signal('http://127.0.0.1:14242')
  const loading = signal(false)

  const refreshMemory = async () => {
    if (coreStatus().state !== 'ready') return
    loading.set(true)
    try {
      const client = createMemoryClient()
      const [status, h] = await Promise.all([
        client.getStatus(agentId()).catch(() => null),
        client.getHealth(agentId()).catch(() => null)
      ])
      if (status) {
        totalCount.set(typeof status.total === 'number' ? status.total : 0)
      }
      if (h) {
        const rawHealth = h as unknown as Record<string, unknown>
        health.set({
          status:
            rawHealth.status === 'healthy' ||
            rawHealth.status === 'degraded' ||
            rawHealth.status === 'disabled'
              ? rawHealth.status
              : 'unknown',
          degradeReason:
            rawHealth.degradeReason === 'embedding_unavailable' ||
            rawHealth.degradeReason === 'queue_backpressure' ||
            rawHealth.degradeReason === 'vector_rebuilding'
              ? rawHealth.degradeReason
              : 'none',
          queueDepth: typeof rawHealth.queueDepth === 'number' ? rawHealth.queueDepth : 0,
          avgLatencyMs: typeof rawHealth.avgLatencyMs === 'number' ? rawHealth.avgLatencyMs : 0,
          vectorReady: Boolean(rawHealth.vectorReady ?? true),
          checkedAtIso: new Date().toISOString()
        })
      }
      const nm = await createNowledgeMemClient()
        .getConfig()
        .catch(() => null)
      if (nm) {
        nowledgeEnabled.set(Boolean(nm.baseUrl))
        if (nm.baseUrl) nowledgeBaseUrl.set(nm.baseUrl)
      }
    } finally {
      loading.set(false)
    }
  }

  if (coreStatus().state === 'ready') {
    void refreshMemory()
  }

  return (
    <SettingsPageShell
      title="Memory & Content-Free Health Diagnostics"
      description="Manage long-term memory, directives, NowledgeMem bridge, and content-free runtime health telemetry."
      action={
        <Button
          variant="outline"
          size="sm"
          icon="refresh-cw"
          label="Refresh"
          loading={loading()}
          onPress={() => void refreshMemory()}
        />
      }
    >
      <SettingsSectionCard title="Memory Engine">
        <SettingsFieldRow
          label="Enable Long-Term Memory"
          description={`Indexed entries for agent "${agentId()}": ${totalCount()}`}
          control={
            <Switch
              testID="memory-enable-switch"
              checked={memoryEnabled()}
              onChange={(v) => memoryEnabled.set(v)}
            />
          }
        />
        <View class="flex-row items-center gap-2">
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
        </View>
      </SettingsSectionCard>

      <SettingsSectionCard
        title="Content-Free Health Diagnostics"
        description="Bounded metrics & closed enums only — zero memory plaintext, queries, or raw provider errors."
      >
        <View testID="memory-health-panel" class="gap-2">
          <View class="flex-row flex-wrap items-center gap-2">
            <StatusPill
              status={health().status === 'healthy' ? 'connected' : 'warning'}
              label={`Status: ${health().status}`}
            />
            <Badge label={`Degrade: ${health().degradeReason}`} variant="outline" />
            <Badge label={`Queue: ${health().queueDepth}`} variant="secondary" />
            <Badge label={`Latency: ${health().avgLatencyMs}ms`} variant="secondary" />
            <Badge
              label={`Vector Ready: ${health().vectorReady ? 'true' : 'false'}`}
              variant={health().vectorReady ? 'success' : 'warning'}
            />
          </View>
          <Text class="text-xs text-muted-foreground">Checked at: {health().checkedAtIso}</Text>
        </View>
      </SettingsSectionCard>

      <SettingsSectionCard title="NowledgeMem Integration">
        <SettingsFieldRow
          label="Enable NowledgeMem"
          description="Sync structured knowledge graphs with local NowledgeMem service."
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
              label="NowledgeMem Endpoint"
              value={nowledgeBaseUrl()}
              onChange={(v) => nowledgeBaseUrl.set(v)}
            />
          </View>
          <Button
            variant="outline"
            size="md"
            label="Test"
            onPress={() => {
              if (coreStatus().state === 'ready') {
                void createNowledgeMemClient()
                  .testConnection()
                  .then((res) =>
                    pushToast({
                      title: res.success ? 'NowledgeMem connected' : 'Connection failed',
                      tone: res.success ? 'success' : 'error',
                      durationMs: 2200
                    })
                  )
              }
            }}
          />
        </View>
      </SettingsSectionCard>
    </SettingsPageShell>
  )
}
