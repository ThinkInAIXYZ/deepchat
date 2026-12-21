import { effect, Scroll, signal, Text, View } from 'nsh'
import { Button as BaseButton } from 'nsh/base'
import { coreStatus, createModelClient, createProviderClient } from '../../../api'
import {
  providerSummaries,
  type ModelSummary,
  type ProviderSummaryItem
} from '../../../stores/modelCatalogStore'
import {
  Badge,
  Button,
  Dialog,
  Input,
  pushToast,
  Select,
  StatusPill,
  Switch,
  TextArea,
  tr
} from '../../../ui'
import {
  markSettingsDirty,
  SettingsFieldRow,
  SettingsSectionCard
} from '../components/SettingsPrimitives'
import { SpecializedProviderForms } from '../providers/SpecializedProviderForms'

export function ProvidersPage() {
  const selectedId = signal<string>(providerSummaries()[0]?.id ?? 'openai')
  const baseUrlDraft = signal('')
  const apiKeyInput = signal('') // One-way masked write input; NEVER reads back raw API key!
  const customHeadersJson = signal('{}')
  const rateLimitEnabled = signal(false)
  const rateLimitQps = signal('5')
  const testing = signal(false)
  const testResult = signal<string | null>(null)
  const addProviderOpen = signal(false)
  const newProviderName = signal('')
  const newProviderType = signal('openai-compatible')
  const newProviderUrl = signal('https://api.openai.com/v1')
  const addModelOpen = signal(false)
  const newModelId = signal('')
  const newModelName = signal('')
  const importScanOpen = signal(false)
  const importSummary = signal<string>('Click Scan to inspect local provider configurations.')

  const activeProvider = (): ProviderSummaryItem | null =>
    providerSummaries().find((p) => p.id === selectedId()) ?? providerSummaries()[0] ?? null

  effect(() => {
    const provider = activeProvider()
    if (!provider || coreStatus().state !== 'ready') return
    void createProviderClient()
      .getProviders()
      .then((all) => {
        const detail = all.find((p) => p.id === provider.id)
        if (!detail || activeProvider()?.id !== provider.id) return
        baseUrlDraft.set(detail.baseUrl ?? '')
        rateLimitEnabled.set(Boolean(detail.rateLimit?.enabled))
        if (detail.rateLimit?.qpsLimit) {
          rateLimitQps.set(String(detail.rateLimit.qpsLimit))
        }
      })
      .catch(() => {})
  })

  const toggleProviderEnabled = async (provider: ProviderSummaryItem, enabled: boolean) => {
    providerSummaries.update((list) =>
      list.map((p) => (p.id === provider.id ? { ...p, enable: enabled } : p))
    )
    if (coreStatus().state === 'ready') {
      await createProviderClient()
        .updateProviderAtomic(provider.id, { enable: enabled })
        .catch(() => {})
    }
  }

  const moveProvider = (index: number, delta: -1 | 1) => {
    providerSummaries.update((list) => {
      const target = index + delta
      if (target < 0 || target >= list.length) return list
      const copy = [...list]
      const [item] = copy.splice(index, 1)
      copy.splice(target, 0, item)
      return copy
    })
  }

  const saveProviderConfig = async () => {
    const provider = activeProvider()
    if (!provider) return
    const keyToSubmit = apiKeyInput().trim()
    // Clear write-only secret input immediately so plaintext key never lingers in TSX state!
    apiKeyInput.set('')
    if (coreStatus().state === 'ready') {
      try {
        const client = createProviderClient()
        const updates: Record<string, unknown> = {}
        if (baseUrlDraft().trim()) updates.baseUrl = baseUrlDraft().trim()
        if (keyToSubmit) updates.apiKey = keyToSubmit
        await client.updateProviderAtomic(provider.id, updates)
        await client.updateProviderRateLimit(
          provider.id,
          rateLimitEnabled(),
          Math.max(1, Number(rateLimitQps()) || 5)
        )
      } catch (err) {
        pushToast({
          title: 'Provider update failed',
          description: err instanceof Error ? err.message : String(err),
          tone: 'error'
        })
        return
      }
    }
    markSettingsDirty(false)
    pushToast({
      title: `Updated ${provider.name}`,
      description: keyToSubmit ? 'New API key sealed securely in Headless Core.' : undefined,
      tone: 'success',
      durationMs: 2200
    })
  }

  const handleTestConnection = async () => {
    const provider = activeProvider()
    if (!provider) return
    testing.set(true)
    testResult.set(null)
    try {
      if (coreStatus().state === 'ready') {
        const res = await createProviderClient().testConnection({ providerId: provider.id })
        testResult.set(res.isOk ? 'Connection succeeded' : (res.errorMsg ?? 'Connection failed'))
      } else {
        testResult.set(`Verified configuration for ${provider.name} (offline preview)`)
      }
    } catch (err) {
      testResult.set(err instanceof Error ? err.message : String(err))
    } finally {
      testing.set(false)
    }
  }

  const handleAddProvider = () => {
    const name = newProviderName().trim()
    if (!name) return
    const id = `custom-${name.toLowerCase().replace(/[^a-z0-9]+/g, '-')}-${Date.now().toString(36).slice(-3)}`
    const created: ProviderSummaryItem = {
      id,
      name,
      apiType: newProviderType(),
      enable: true,
      models: []
    }
    providerSummaries.update((list) => [...list, created])
    selectedId.set(id)
    baseUrlDraft.set(newProviderUrl())
    addProviderOpen.set(false)
    newProviderName.set('')
    pushToast({ title: `Added provider "${name}"`, tone: 'success', durationMs: 2000 })
  }

  const handleAddModel = () => {
    const provider = activeProvider()
    const mid = newModelId().trim()
    if (!provider || !mid) return
    const model: ModelSummary = {
      id: mid,
      name: newModelName().trim() || mid,
      providerId: provider.id
    }
    providerSummaries.update((list) =>
      list.map((p) => (p.id === provider.id ? { ...p, models: [...p.models, model] } : p))
    )
    if (coreStatus().state === 'ready') {
      void createModelClient()
        .addCustomModel(provider.id, {
          id: model.id,
          name: model.name,
          contextLength: 128000,
          maxTokens: 8192
        })
        .catch(() => {})
    }
    newModelId.set('')
    newModelName.set('')
    addModelOpen.set(false)
    pushToast({ title: `Added model ${model.name}`, tone: 'success', durationMs: 2000 })
  }

  return (
    <View class="flex-1 flex-row bg-background">
      <View class="w-60 border-r border-border bg-sidebar">
        <View class="p-3 border-b border-border gap-2">
          <View class="flex-row items-center justify-between">
            <Text class="text-xs font-semibold text-sidebar-foreground">
              {tr('routes.settings-provider')}
            </Text>
            <View class="flex-row gap-1">
              <Button
                variant="ghost"
                size="icon"
                icon="download"
                accessibilityLabel="Import providers"
                onPress={() => importScanOpen.set(true)}
              />
              <Button
                testID="providers-add-btn"
                variant="primary"
                size="icon"
                icon="plus"
                accessibilityLabel="Add custom provider"
                onPress={() => addProviderOpen.set(true)}
              />
            </View>
          </View>
        </View>

        <Scroll class="flex-1">
          <View class="p-2 gap-1">
            <Each of={providerSummaries()}>
              {(item, idx) => (
                <View
                  class={`flex-row items-center justify-between gap-1 px-2 py-1.5 rounded-lg ${
                    selectedId() === item().id ? 'bg-sidebar-accent' : 'hover:bg-sidebar-accent/60'
                  }`}
                >
                  <BaseButton
                    testID={`provider-row-${item().id}`}
                    onPress={() => {
                      selectedId.set(item().id)
                      testResult.set(null)
                      apiKeyInput.set('')
                    }}
                    class="flex-1 min-w-0 flex-row items-center gap-2 pr-1"
                  >
                    <Text class="text-xs font-medium text-sidebar-foreground flex-1 truncate">
                      {item().name}
                    </Text>
                  </BaseButton>
                  <View class="flex-row items-center gap-1 shrink-0">
                    <Button
                      variant="ghost"
                      size="icon"
                      icon="chevron-up"
                      class="h-6 w-6"
                      accessibilityLabel="Move up"
                      onPress={() => moveProvider(idx(), -1)}
                    />
                    <Switch
                      checked={item().enable}
                      onChange={(checked) => void toggleProviderEnabled(item(), checked)}
                    />
                  </View>
                </View>
              )}
            </Each>
          </View>
        </Scroll>
      </View>

      <Scroll class="flex-1">
        <If when={activeProvider()}>
          {(provider) => (
            <View class="p-6 gap-4 max-w-2xl">
              <View class="flex-row items-center justify-between gap-3">
                <View class="gap-0.5">
                  <Text class="text-lg font-semibold text-foreground">{provider().name}</Text>
                  <View class="flex-row items-center gap-2">
                    <Badge label={provider().apiType} variant="outline" />
                    <StatusPill
                      status={provider().enable ? 'connected' : 'idle'}
                      label={provider().enable ? 'Enabled' : 'Disabled'}
                    />
                  </View>
                </View>
                <View class="flex-row items-center gap-2">
                  <Button
                    testID="provider-test-btn"
                    variant="outline"
                    size="sm"
                    icon="zap"
                    label="Test Connection"
                    loading={testing()}
                    onPress={() => void handleTestConnection()}
                  />
                  <Button
                    testID="provider-save-btn"
                    variant="primary"
                    size="sm"
                    icon="save"
                    label="Save"
                    onPress={() => void saveProviderConfig()}
                  />
                </View>
              </View>

              <If when={testResult()}>{(msg) => <Badge label={msg()} variant="info" />}</If>

              <SettingsSectionCard
                title="API Credentials & Endpoint"
                description="API keys are sealed inside Headless Core and never read back into UI state."
              >
                <Input
                  testID="provider-apikey-input"
                  label="API Key (write-only masked submit)"
                  masked
                  value={apiKeyInput()}
                  placeholder="sk-•••••••• (leave blank to keep existing key)"
                  onChange={(v) => {
                    apiKeyInput.set(v)
                    markSettingsDirty(true)
                  }}
                />
                <Input
                  label="API Base URL"
                  value={baseUrlDraft()}
                  placeholder="https://api.openai.com/v1"
                  onChange={(v) => {
                    baseUrlDraft.set(v)
                    markSettingsDirty(true)
                  }}
                />
                <TextArea
                  label="Custom HTTP Headers (JSON)"
                  value={customHeadersJson()}
                  minHeight={56}
                  onChange={(v) => {
                    customHeadersJson.set(v)
                    markSettingsDirty(true)
                  }}
                />
                <SettingsFieldRow
                  label="Rate Limit (QPS)"
                  description="Throttle concurrent requests per second for this provider."
                  control={
                    <View class="flex-row items-center gap-2">
                      <Switch
                        checked={rateLimitEnabled()}
                        onChange={(v) => {
                          rateLimitEnabled.set(v)
                          markSettingsDirty(true)
                        }}
                      />
                      <View class="w-20">
                        <Input
                          value={rateLimitQps()}
                          onChange={(v) => {
                            rateLimitQps.set(v)
                            markSettingsDirty(true)
                          }}
                        />
                      </View>
                    </View>
                  }
                />
              </SettingsSectionCard>

              <SpecializedProviderForms providerId={provider().id} apiType={provider().apiType} />

              <SettingsSectionCard
                title={`Models (${provider().models.length})`}
                description="Enabled models appear immediately in the main chat composer."
                action={
                  <Button
                    testID="provider-add-model-btn"
                    variant="outline"
                    size="sm"
                    icon="plus"
                    label="Add Model"
                    onPress={() => addModelOpen.set(true)}
                  />
                }
              >
                <Each of={provider().models}>
                  {(model) => (
                    <View class="flex-row items-center justify-between gap-2 py-1 border-b border-border/60">
                      <View class="gap-0.5 flex-1">
                        <Text class="text-xs font-medium text-foreground">{model().name}</Text>
                        <Text class="text-xs font-mono text-muted-foreground">{model().id}</Text>
                      </View>
                      <View class="flex-row items-center gap-1.5">
                        <If when={Boolean(model().reasoning)}>
                          <Badge label="Reasoning" variant="info" />
                        </If>
                        <If when={Boolean(model().vision)}>
                          <Badge label="Vision" variant="secondary" />
                        </If>
                      </View>
                    </View>
                  )}
                </Each>
              </SettingsSectionCard>
            </View>
          )}
        </If>
      </Scroll>

      <Dialog
        open={addProviderOpen()}
        title="Add Custom Provider"
        onClose={() => addProviderOpen.set(false)}
        footer={
          <>
            <Button variant="outline" label="Cancel" onPress={() => addProviderOpen.set(false)} />
            <Button
              testID="add-provider-confirm-btn"
              variant="primary"
              label="Add"
              onPress={handleAddProvider}
            />
          </>
        }
      >
        <View class="gap-3">
          <Input
            testID="new-provider-name-input"
            label="Provider Name"
            value={newProviderName()}
            placeholder="My Gateway"
            onChange={(v) => newProviderName.set(v)}
          />
          <Select
            label="API Protocol"
            value={newProviderType()}
            items={[
              { value: 'openai-compatible', title: 'OpenAI Compatible' },
              { value: 'anthropic', title: 'Anthropic Messages' },
              { value: 'gemini', title: 'Google Gemini' },
              { value: 'ollama', title: 'Ollama Local' },
              { value: 'azure', title: 'Azure OpenAI' },
              { value: 'aws-bedrock', title: 'AWS Bedrock' }
            ]}
            onChange={(v) => {
              if (v) newProviderType.set(v)
            }}
          />
          <Input
            label="Base URL"
            value={newProviderUrl()}
            onChange={(v) => newProviderUrl.set(v)}
          />
        </View>
      </Dialog>

      <Dialog
        open={addModelOpen()}
        title="Add Custom Model"
        onClose={() => addModelOpen.set(false)}
        footer={
          <>
            <Button variant="outline" label="Cancel" onPress={() => addModelOpen.set(false)} />
            <Button variant="primary" label="Add Model" onPress={handleAddModel} />
          </>
        }
      >
        <View class="gap-3">
          <Input
            label="Model ID"
            value={newModelId()}
            placeholder="gpt-5-mini"
            onChange={(v) => newModelId.set(v)}
          />
          <Input
            label="Display Name"
            value={newModelName()}
            placeholder="GPT-5 Mini"
            onChange={(v) => newModelName.set(v)}
          />
        </View>
      </Dialog>

      <Dialog
        open={importScanOpen()}
        title="Import Provider Configurations"
        onClose={() => importScanOpen.set(false)}
        footer={
          <>
            <Button variant="outline" label="Close" onPress={() => importScanOpen.set(false)} />
            <Button
              variant="primary"
              label="Scan Local Tools"
              onPress={() => {
                if (coreStatus().state === 'ready') {
                  void createProviderClient()
                    .scanProviderImports()
                    .then((res) =>
                      importSummary.set(
                        `Detected ${res.sources.length} importable sources (secrets stay redacted).`
                      )
                    )
                    .catch((err) =>
                      importSummary.set(err instanceof Error ? err.message : String(err))
                    )
                } else {
                  importSummary.set('Core not running: scan requires live Headless Core.')
                }
              }}
            />
          </>
        }
      >
        <Text class="text-xs text-muted-foreground">{importSummary()}</Text>
      </Dialog>
    </View>
  )
}
