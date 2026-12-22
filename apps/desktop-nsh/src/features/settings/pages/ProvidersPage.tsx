import { effect, Scroll, signal, Text, View } from 'nsh'
import { Button as BaseButton } from 'nsh/base'
import { coreStatus, createModelClient, createProviderClient } from '../../../api'
import {
  catalogLoaded,
  catalogLoading,
  llmProviders,
  loadModelCatalog,
  providerSummaries,
  type ModelSummary,
  type ProviderSummaryItem
} from '../../../stores/modelCatalogStore'
import {
  Badge,
  Button,
  Dialog,
  Input,
  ProviderIcon,
  pushToast,
  Select,
  Skeleton,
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

interface ProviderModelRow {
  id: string
  name: string
  enabled: boolean
  isCustom?: boolean
  reasoning?: boolean
  vision?: boolean
}

export function ProvidersPage() {
  const selectedId = signal<string>(llmProviders()[0]?.id ?? '')
  const providerSearch = signal('')
  const modelSearch = signal('')
  const baseUrlDraft = signal('')
  const apiKeyInput = signal('') // One-way masked write input; NEVER reads back raw API key!
  const customHeadersJson = signal('{}')
  const rateLimitEnabled = signal(false)
  const rateLimitQps = signal('5')
  const providerModels = signal<ProviderModelRow[]>([])
  const detailLoading = signal(false)
  const saving = signal(false)
  const refreshingModels = signal(false)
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
  const importSummary = signal<string>('')

  const activeProvider = (): ProviderSummaryItem | null =>
    llmProviders().find((p) => p.id === selectedId()) ?? llmProviders()[0] ?? null

  const filteredProviders = () => {
    const q = providerSearch().trim().toLowerCase()
    const list = llmProviders()
    if (!q) return list
    return list.filter(
      (p) =>
        p.name.toLowerCase().includes(q) ||
        p.id.toLowerCase().includes(q) ||
        p.apiType.toLowerCase().includes(q)
    )
  }

  const filteredModels = () => {
    const q = modelSearch().trim().toLowerCase()
    const list = providerModels()
    if (!q) return list
    return list.filter((m) => m.name.toLowerCase().includes(q) || m.id.toLowerCase().includes(q))
  }

  const hydrateProviderDetail = async (provider: ProviderSummaryItem) => {
    const fallbackModels: ProviderModelRow[] = provider.models.map((m) => ({
      id: m.id,
      name: m.name,
      enabled: true,
      reasoning: m.reasoning,
      vision: m.vision
    }))

    if (coreStatus().state !== 'ready') {
      providerModels.set(fallbackModels)
      return
    }

    detailLoading.set(true)
    try {
      const [allProviders, dbModels] = await Promise.all([
        createProviderClient()
          .getProviders()
          .catch(() => []),
        createModelClient()
          .getDbProviderModels(provider.id)
          .catch(() => [])
      ])
      if (activeProvider()?.id !== provider.id) return
      const detail = allProviders.find((p) => p.id === provider.id)
      if (detail) {
        baseUrlDraft.set(detail.baseUrl ?? '')
        rateLimitEnabled.set(Boolean(detail.rateLimit?.enabled))
        if (detail.rateLimit?.qpsLimit) {
          rateLimitQps.set(String(detail.rateLimit.qpsLimit))
        }
        const headers = (detail as unknown as { customHeaders?: Record<string, string> })
          .customHeaders
        customHeadersJson.set(headers ? JSON.stringify(headers, null, 2) : '{}')
      }
      if (dbModels.length > 0) {
        providerModels.set(
          dbModels.map((m) => ({
            id: m.id,
            name: m.name || m.id,
            enabled: m.enabled !== false,
            isCustom: Boolean(m.isCustom),
            reasoning: Boolean(m.reasoning),
            vision: Boolean(m.vision)
          }))
        )
      } else {
        providerModels.set(fallbackModels)
      }
    } catch {
      providerModels.set(fallbackModels)
    } finally {
      if (activeProvider()?.id === provider.id) {
        detailLoading.set(false)
      }
    }
  }

  effect(() => {
    const provider = activeProvider()
    const ready = coreStatus().state === 'ready'
    if (!provider) return
    void ready
    queueMicrotask(() => void hydrateProviderDetail(provider))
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

  const toggleModelEnabled = async (model: ProviderModelRow, enabled: boolean) => {
    const provider = activeProvider()
    if (!provider) return
    providerModels.update((list) => list.map((m) => (m.id === model.id ? { ...m, enabled } : m)))
    if (coreStatus().state === 'ready') {
      await createModelClient()
        .updateModelStatus(provider.id, model.id, enabled)
        .catch(() => {})
      void loadModelCatalog()
    }
  }

  const handleRefreshModels = async () => {
    const provider = activeProvider()
    if (!provider || coreStatus().state !== 'ready') return
    refreshingModels.set(true)
    try {
      await createProviderClient().refreshModels(provider.id)
      await hydrateProviderDetail(provider)
      void loadModelCatalog()
    } catch (err) {
      pushToast({
        title: tr('common.error.operationFailed'),
        description: err instanceof Error ? err.message : String(err),
        tone: 'error'
      })
    } finally {
      refreshingModels.set(false)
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
    apiKeyInput.set('')
    saving.set(true)
    try {
      if (coreStatus().state === 'ready') {
        const client = createProviderClient()
        const updates: Record<string, unknown> = {}
        if (baseUrlDraft().trim()) updates.baseUrl = baseUrlDraft().trim()
        if (keyToSubmit) updates.apiKey = keyToSubmit
        if (customHeadersJson().trim()) {
          try {
            updates.customHeaders = JSON.parse(customHeadersJson())
          } catch {
            pushToast({
              title: tr('settings.provider.customHeaders.parseError'),
              tone: 'error'
            })
            return
          }
        }
        await client.updateProviderAtomic(provider.id, updates)
        await client.updateProviderRateLimit(
          provider.id,
          rateLimitEnabled(),
          Math.max(1, Number(rateLimitQps()) || 5)
        )
      }
      markSettingsDirty(false)
      pushToast({
        title: `${tr('common.save')}: ${provider.name}`,
        tone: 'success',
        durationMs: 2200
      })
    } catch (err) {
      pushToast({
        title: tr('common.error.operationFailed'),
        description: err instanceof Error ? err.message : String(err),
        tone: 'error'
      })
    } finally {
      saving.set(false)
    }
  }

  const handleTestConnection = async () => {
    const provider = activeProvider()
    if (!provider) return
    testing.set(true)
    testResult.set(null)
    try {
      if (coreStatus().state === 'ready') {
        const res = await createProviderClient().testConnection({ providerId: provider.id })
        testResult.set(
          res.isOk
            ? tr('settings.data.cloudSync.testSuccessTitle')
            : (res.errorMsg ?? tr('settings.data.cloudSync.testFailedTitle'))
        )
      } else {
        testResult.set(`${provider.name} OK`)
      }
    } catch (err) {
      testResult.set(err instanceof Error ? err.message : String(err))
    } finally {
      testing.set(false)
    }
  }

  const handleAddProvider = async () => {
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
    if (coreStatus().state === 'ready') {
      await createProviderClient()
        .addProviderAtomic({
          id,
          name,
          apiType: newProviderType(),
          apiKey: '',
          baseUrl: newProviderUrl().trim(),
          enable: true,
          custom: true
        })
        .catch(() => {})
    }
    providerSummaries.update((list) => [...list, created])
    selectedId.set(id)
    baseUrlDraft.set(newProviderUrl())
    addProviderOpen.set(false)
    newProviderName.set('')
    pushToast({ title: `${tr('common.add')}: ${name}`, tone: 'success', durationMs: 2000 })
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
    providerModels.update((list) => [
      ...list.filter((m) => m.id !== model.id),
      { id: model.id, name: model.name, enabled: true, isCustom: true }
    ])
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
    pushToast({ title: `${tr('settings.model.addModel')}: ${model.name}`, tone: 'success' })
  }

  return (
    <View class="flex-1 flex-row bg-background">
      <View class="w-64 border-r border-border bg-sidebar">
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
                accessibilityLabel={tr('promptSetting.import')}
                onPress={() => importScanOpen.set(true)}
              />
              <Button
                testID="providers-add-btn"
                variant="primary"
                size="icon"
                icon="plus"
                accessibilityLabel={tr('common.add')}
                onPress={() => addProviderOpen.set(true)}
              />
            </View>
          </View>
          <Input
            value={providerSearch()}
            placeholder={tr('settings.provider.search')}
            onChange={(v) => providerSearch.set(v)}
          />
        </View>

        <Scroll class="flex-1">
          <View class="p-2 gap-1">
            <If when={!catalogLoaded() || (catalogLoading() && llmProviders().length === 0)}>
              <View class="gap-1.5 p-1">
                <Skeleton class="h-9 rounded-lg" />
                <Skeleton class="h-9 rounded-lg" />
                <Skeleton class="h-9 rounded-lg" />
                <Skeleton class="h-9 rounded-lg" />
                <Skeleton class="h-9 rounded-lg" />
              </View>
            </If>
            <Each of={filteredProviders()}>
              {(item, idx) => (
                <View
                  class={`flex-row items-center justify-between gap-1 px-2 py-1.5 rounded-lg ${
                    activeProvider()?.id === item().id
                      ? 'bg-sidebar-accent'
                      : 'hover:bg-sidebar-accent/60'
                  }`}
                >
                  <BaseButton
                    testID={`provider-row-${item().id}`}
                    onPress={() => {
                      selectedId.set(item().id)
                      testResult.set(null)
                      apiKeyInput.set('')
                      modelSearch.set('')
                    }}
                    class="flex-1 min-w-0 flex-row items-center gap-2 pr-1"
                  >
                    <ProviderIcon providerId={item().id} size={16} />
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
        <If when={!catalogLoaded() && !activeProvider()}>
          <View class="p-6 gap-4 max-w-3xl">
            <Skeleton class="h-10 w-64 rounded-lg" />
            <Skeleton class="h-44 rounded-xl" />
            <Skeleton class="h-52 rounded-xl" />
          </View>
        </If>
        <If when={activeProvider()}>
          {(provider) => (
            <View class="p-6 gap-4 max-w-3xl">
              <View class="flex-row items-center justify-between gap-3">
                <View class="flex-row items-center gap-3 flex-1 min-w-0">
                  <ProviderIcon providerId={provider().id} size={24} />
                  <View class="gap-1 flex-1 min-w-0">
                    <Text class="text-lg font-semibold text-foreground truncate">
                      {provider().name}
                    </Text>
                    <View class="flex-row items-center gap-2">
                      <Badge label={provider().apiType} variant="outline" />
                      <StatusPill
                        status={provider().enable ? 'connected' : 'idle'}
                        label={
                          provider().enable
                            ? tr('settings.provider.enabled')
                            : tr('settings.provider.disabled')
                        }
                      />
                    </View>
                  </View>
                </View>
                <View class="flex-row items-center gap-2 shrink-0">
                  <Button
                    testID="provider-test-btn"
                    variant="outline"
                    size="sm"
                    icon="zap"
                    label={tr('settings.provider.verifyKey')}
                    loading={testing()}
                    onPress={() => void handleTestConnection()}
                  />
                  <Button
                    testID="provider-save-btn"
                    variant="primary"
                    size="sm"
                    icon="save"
                    label={tr('common.save')}
                    loading={saving()}
                    onPress={() => void saveProviderConfig()}
                  />
                </View>
              </View>

              <If when={testResult()}>{(msg) => <Badge label={msg()} variant="info" />}</If>

              <SettingsSectionCard title={tr('settings.model.providerSetting')}>
                <Input
                  testID="provider-apikey-input"
                  label="API Key"
                  masked
                  value={apiKeyInput()}
                  placeholder={tr('settings.provider.keyPlaceholder')}
                  onChange={(v) => {
                    apiKeyInput.set(v)
                    markSettingsDirty(true)
                  }}
                />
                <Input
                  label="API URL"
                  value={baseUrlDraft()}
                  placeholder={tr('settings.provider.urlPlaceholder')}
                  onChange={(v) => {
                    baseUrlDraft.set(v)
                    markSettingsDirty(true)
                  }}
                />
                <TextArea
                  label={tr('settings.provider.customHeaders.title')}
                  value={customHeadersJson()}
                  placeholder={tr('settings.provider.customHeaders.description')}
                  minHeight={64}
                  onChange={(v) => {
                    customHeadersJson.set(v)
                    markSettingsDirty(true)
                  }}
                />
                <SettingsFieldRow
                  label={tr('settings.rateLimit.title')}
                  description={tr('settings.rateLimit.description')}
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
                title={`${tr('settings.model.modelList')} (${providerModels().length})`}
                action={
                  <View class="flex-row items-center gap-1.5">
                    <Button
                      variant="outline"
                      size="sm"
                      icon="refresh-cw"
                      label={tr('mcp.tools.refresh')}
                      loading={refreshingModels()}
                      onPress={() => void handleRefreshModels()}
                    />
                    <Button
                      testID="provider-add-model-btn"
                      variant="outline"
                      size="sm"
                      icon="plus"
                      label={tr('settings.model.addModel')}
                      onPress={() => addModelOpen.set(true)}
                    />
                  </View>
                }
              >
                <If when={providerModels().length > 6}>
                  <Input
                    value={modelSearch()}
                    placeholder={tr('settings.common.navigationSearch')}
                    onChange={(v) => modelSearch.set(v)}
                  />
                </If>
                <Scroll style={{ maxHeight: 340 }}>
                  <View class="gap-1">
                    <If when={detailLoading() && providerModels().length === 0}>
                      <View class="gap-1.5 py-2">
                        <Skeleton class="h-10 rounded-md" />
                        <Skeleton class="h-10 rounded-md" />
                        <Skeleton class="h-10 rounded-md" />
                      </View>
                    </If>
                    <Each of={filteredModels()}>
                      {(model) => (
                        <View class="flex-row items-center justify-between gap-2 py-1.5 border-b border-border/60">
                          <View class="gap-0.5 flex-1 min-w-0">
                            <View class="flex-row items-center gap-1.5">
                              <Text class="text-xs font-medium text-foreground truncate">
                                {model().name}
                              </Text>
                              <If when={Boolean(model().reasoning)}>
                                <Badge label="Reasoning" variant="info" />
                              </If>
                              <If when={Boolean(model().vision)}>
                                <Badge label="Vision" variant="secondary" />
                              </If>
                            </View>
                            <Text class="text-xs font-mono text-muted-foreground truncate">
                              {model().id}
                            </Text>
                          </View>
                          <View class="flex-row items-center gap-1.5 shrink-0">
                            <If when={Boolean(model().isCustom)}>
                              <Button
                                variant="ghost"
                                size="icon"
                                icon="trash-2"
                                accessibilityLabel={`Remove ${model().id}`}
                                onPress={() => {
                                  const mid = model().id
                                  providerModels.update((list) => list.filter((m) => m.id !== mid))
                                  if (coreStatus().state === 'ready') {
                                    void createModelClient()
                                      .removeCustomModel(provider().id, mid)
                                      .catch(() => {})
                                  }
                                }}
                              />
                            </If>
                            <Switch
                              checked={model().enabled}
                              onChange={(v) => void toggleModelEnabled(model(), v)}
                            />
                          </View>
                        </View>
                      )}
                    </Each>
                  </View>
                </Scroll>
              </SettingsSectionCard>
            </View>
          )}
        </If>
      </Scroll>

      <Dialog
        open={addProviderOpen()}
        title={tr('routes.settings-provider')}
        onClose={() => addProviderOpen.set(false)}
        footer={
          <>
            <Button
              variant="outline"
              label={tr('common.cancel')}
              onPress={() => addProviderOpen.set(false)}
            />
            <Button
              testID="add-provider-confirm-btn"
              variant="primary"
              label={tr('common.add')}
              onPress={() => void handleAddProvider()}
            />
          </>
        }
      >
        <View class="gap-3">
          <Input
            testID="new-provider-name-input"
            label={tr('promptSetting.name')}
            value={newProviderName()}
            placeholder="My Gateway"
            onChange={(v) => newProviderName.set(v)}
          />
          <Select
            label={tr('settings.model.provider')}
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
            label="API URL"
            value={newProviderUrl()}
            placeholder={tr('settings.provider.urlPlaceholder')}
            onChange={(v) => newProviderUrl.set(v)}
          />
        </View>
      </Dialog>

      <Dialog
        open={addModelOpen()}
        title={tr('settings.model.addModel')}
        onClose={() => addModelOpen.set(false)}
        footer={
          <>
            <Button
              variant="outline"
              label={tr('common.cancel')}
              onPress={() => addModelOpen.set(false)}
            />
            <Button
              variant="primary"
              label={tr('settings.model.addModel')}
              onPress={handleAddModel}
            />
          </>
        }
      >
        <View class="gap-3">
          <Input
            label={tr('settings.model.form.id.label')}
            value={newModelId()}
            placeholder="gpt-5-mini"
            onChange={(v) => newModelId.set(v)}
          />
          <Input
            label={tr('promptSetting.name')}
            value={newModelName()}
            placeholder="GPT-5 Mini"
            onChange={(v) => newModelName.set(v)}
          />
        </View>
      </Dialog>

      <Dialog
        open={importScanOpen()}
        title={tr('promptSetting.import')}
        onClose={() => importScanOpen.set(false)}
        footer={
          <>
            <Button
              variant="outline"
              label={tr('common.close')}
              onPress={() => importScanOpen.set(false)}
            />
            <Button
              variant="primary"
              label={tr('mcp.tools.refresh')}
              onPress={() => {
                if (coreStatus().state === 'ready') {
                  void createProviderClient()
                    .scanProviderImports()
                    .then((res) => importSummary.set(`${res.sources.length} sources detected`))
                    .catch((err) =>
                      importSummary.set(err instanceof Error ? err.message : String(err))
                    )
                }
              }}
            />
          </>
        }
      >
        <Text class="text-xs text-muted-foreground">
          {importSummary() || tr('settings.provider.search')}
        </Text>
      </Dialog>
    </View>
  )
}
