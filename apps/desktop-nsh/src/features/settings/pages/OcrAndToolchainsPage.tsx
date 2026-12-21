import { signal, Text, View } from 'nsh'
import type { ToolchainKind } from '@shared/types/toolchains'
import { coreStatus, createOcrClient, createToolchainClient } from '../../../api'
import { Badge, Button, pushToast, StatusPill } from '../../../ui'
import { SettingsPageShell, SettingsSectionCard } from '../components/SettingsPrimitives'

interface ToolchainSummary {
  kind: ToolchainKind
  available: boolean
  version?: string
  source?: string
}

export function OcrAndToolchainsPage() {
  const ocrReady = signal(false)
  const ocrProvider = signal('system')
  const toolchains = signal<ToolchainSummary[]>([
    { kind: 'uv', available: false, source: 'managed' },
    { kind: 'node', available: true, source: 'bundled' }
  ])

  const refresh = async () => {
    if (coreStatus().state !== 'ready') return
    try {
      const [ocrStatus, tcStatus] = await Promise.all([
        createOcrClient()
          .getRuntimeStatus()
          .catch(() => null),
        createToolchainClient()
          .getStatus()
          .catch(() => null)
      ])
      if (ocrStatus) {
        const rec = ocrStatus as unknown as Record<string, unknown>
        ocrReady.set(Boolean(rec.ready ?? rec.available ?? false))
        if (typeof rec.provider === 'string') ocrProvider.set(rec.provider)
      }
      if (tcStatus) {
        const items = [tcStatus.node, tcStatus.uv, tcStatus.cloudflared].filter(Boolean)
        toolchains.set(
          items.map((item) => ({
            kind: item.kind,
            available: item.selection.source !== 'unconfigured',
            version: item.selection.version ?? undefined,
            source: item.selection.source
          }))
        )
      }
    } catch {
      // ignore
    }
  }

  if (coreStatus().state === 'ready') {
    void refresh()
  }

  return (
    <SettingsPageShell
      title="Offline OCR & Managed Toolchains"
      description="Inspect local OCR status and manage sandboxed uv / Node toolchains used by skills and MCP servers."
      action={
        <Button
          variant="outline"
          size="sm"
          icon="refresh-cw"
          label="Refresh"
          onPress={() => void refresh()}
        />
      }
    >
      <SettingsSectionCard title="Offline OCR Runtime">
        <View class="flex-row items-center justify-between gap-2">
          <View class="flex-row items-center gap-2">
            <StatusPill
              status={ocrReady() ? 'connected' : 'idle'}
              label={ocrReady() ? 'Ready' : 'Idle'}
            />
            <Badge label={`Provider: ${ocrProvider()}`} variant="outline" />
          </View>
          <Button
            variant="outline"
            size="sm"
            label="Clear OCR Cache"
            onPress={() => {
              if (coreStatus().state === 'ready') {
                void createOcrClient()
                  .clearCache()
                  .then(() => pushToast({ title: 'OCR cache cleared', tone: 'success' }))
              }
            }}
          />
        </View>
      </SettingsSectionCard>

      <SettingsSectionCard title="Managed Toolchains">
        <Each of={toolchains()}>
          {(tc) => (
            <View class="rounded-lg border border-border bg-background p-3 flex-row items-center justify-between gap-2">
              <View class="gap-0.5">
                <View class="flex-row items-center gap-2">
                  <Text class="text-sm font-medium text-foreground">{tc().kind}</Text>
                  <StatusPill
                    status={tc().available ? 'connected' : 'warning'}
                    label={tc().available ? (tc().version ?? 'Ready') : 'Not installed'}
                  />
                  <If when={tc().source}>{(src) => <Badge label={src()} variant="outline" />}</If>
                </View>
              </View>
              <View class="flex-row gap-1.5">
                <Button
                  variant="outline"
                  size="sm"
                  label={tc().available ? 'Repair' : 'Install'}
                  onPress={() => {
                    if (coreStatus().state !== 'ready') return
                    const client = createToolchainClient()
                    void (
                      tc().available ? client.repair(tc().kind) : client.install(tc().kind)
                    ).then(() => void refresh())
                  }}
                />
              </View>
            </View>
          )}
        </Each>
      </SettingsSectionCard>
    </SettingsPageShell>
  )
}
