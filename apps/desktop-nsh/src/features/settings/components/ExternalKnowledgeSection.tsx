import { cleanup, effect, signal, Text, View } from 'nsh'
import type { MCPServerConfig } from '@shared/types/mcp'
import { coreStatus, createMcpClient, offlinePreviewMode } from '../../../api'
import {
  Badge,
  Button,
  ConfirmDialog,
  Dialog,
  InlineError,
  Input,
  pushToast,
  Switch,
  tr
} from '../../../ui'
import { SettingsSectionCard } from './SettingsPrimitives'

export type ExternalKnowledgeProviderId = 'ragflow' | 'dify' | 'fastgpt'

interface ExternalKnowledgeProfile {
  id: ExternalKnowledgeProviderId
  name: string
  serverName: string
  titleKey: string
  descriptionKey: string
  addLabelKey: string
  editLabelKey: string
  defaultEndpoint: string
  multipleDatasets: boolean
}

const EXTERNAL_PROFILES: ExternalKnowledgeProfile[] = [
  {
    id: 'ragflow',
    name: 'RAGFlow',
    serverName: 'ragflowKnowledge',
    titleKey: 'settings.knowledgeBase.ragflowTitle',
    descriptionKey: 'settings.knowledgeBase.ragflowDescription',
    addLabelKey: 'settings.knowledgeBase.addRagflowConfig',
    editLabelKey: 'settings.knowledgeBase.editRagflowConfig',
    defaultEndpoint: 'http://localhost',
    multipleDatasets: true
  },
  {
    id: 'dify',
    name: 'Dify',
    serverName: 'difyKnowledge',
    titleKey: 'settings.knowledgeBase.dify',
    descriptionKey: 'settings.knowledgeBase.difyDescription',
    addLabelKey: 'settings.knowledgeBase.addDifyConfig',
    editLabelKey: 'settings.knowledgeBase.editDifyConfig',
    defaultEndpoint: 'https://api.dify.ai/v1',
    multipleDatasets: false
  },
  {
    id: 'fastgpt',
    name: 'FastGPT',
    serverName: 'fastGptKnowledge',
    titleKey: 'settings.knowledgeBase.fastgptTitle',
    descriptionKey: 'settings.knowledgeBase.fastgptDescription',
    addLabelKey: 'settings.knowledgeBase.addFastGptConfig',
    editLabelKey: 'settings.knowledgeBase.editFastGptConfig',
    defaultEndpoint: 'http://localhost:3000/api',
    multipleDatasets: false
  }
]

interface ExternalKnowledgeEntry {
  description: string
  apiKey: string
  endpoint: string
  enabled: boolean
  datasetId?: string
  datasetIds?: string[]
}

interface ProviderBucket {
  serverEnabled: boolean
  configs: ExternalKnowledgeEntry[]
  loadError: string | null
}

function createInitialBuckets(): Record<ExternalKnowledgeProviderId, ProviderBucket> {
  return {
    ragflow: { serverEnabled: false, configs: [], loadError: null },
    dify: { serverEnabled: false, configs: [], loadError: null },
    fastgpt: { serverEnabled: false, configs: [], loadError: null }
  }
}

function parseProviderConfigs(env: unknown, multipleDatasets: boolean): ExternalKnowledgeEntry[] {
  if (env === undefined || env === null) return []
  const parsed = typeof env === 'string' ? JSON.parse(env) : env
  if (typeof parsed !== 'object' || parsed === null) {
    throw new TypeError('External knowledge configuration payload is invalid')
  }
  const rawList = (parsed as Record<string, unknown>).configs
  if (rawList === undefined) return []
  if (!Array.isArray(rawList)) {
    throw new TypeError('External knowledge configuration list is invalid')
  }
  const entries: ExternalKnowledgeEntry[] = []
  for (const item of rawList) {
    if (typeof item !== 'object' || item === null) {
      throw new TypeError('External knowledge item is invalid')
    }
    const rec = item as Record<string, unknown>
    if (
      typeof rec.description !== 'string' ||
      typeof rec.apiKey !== 'string' ||
      typeof rec.endpoint !== 'string'
    ) {
      throw new TypeError('External knowledge item fields are invalid')
    }
    if (multipleDatasets) {
      if (!Array.isArray(rec.datasetIds) || !rec.datasetIds.every((id) => typeof id === 'string')) {
        throw new TypeError('RAGFlow datasetIds must be an array of strings')
      }
      entries.push({
        description: rec.description,
        apiKey: rec.apiKey,
        endpoint: rec.endpoint,
        enabled: rec.enabled === true || String(rec.enabled).toLowerCase() === 'true',
        datasetIds: [...rec.datasetIds]
      })
    } else {
      if (typeof rec.datasetId !== 'string') {
        throw new TypeError('datasetId must be a string')
      }
      entries.push({
        description: rec.description,
        apiKey: rec.apiKey,
        endpoint: rec.endpoint,
        enabled: rec.enabled === true || String(rec.enabled).toLowerCase() === 'true',
        datasetId: rec.datasetId
      })
    }
  }
  return entries
}

function toPersistedConfigs(
  entries: ExternalKnowledgeEntry[],
  multipleDatasets: boolean
): Record<string, unknown>[] {
  return entries.map((entry) =>
    multipleDatasets
      ? {
          description: entry.description,
          apiKey: entry.apiKey,
          endpoint: entry.endpoint,
          enabled: entry.enabled,
          datasetIds: [...(entry.datasetIds ?? [])]
        }
      : {
          description: entry.description,
          apiKey: entry.apiKey,
          endpoint: entry.endpoint,
          enabled: entry.enabled,
          datasetId: entry.datasetId ?? ''
        }
  )
}

function maskApiKey(key: string): string {
  const trimmed = key.trim()
  if (!trimmed) return '—'
  if (trimmed.length <= 8) return `${trimmed.slice(0, 2)}****`
  return `${trimmed.slice(0, 8)}****`
}

function formatDatasetText(entry: ExternalKnowledgeEntry, multipleDatasets: boolean): string {
  if (multipleDatasets) {
    return (entry.datasetIds ?? []).join(', ')
  }
  return entry.datasetId ?? ''
}

export function ExternalKnowledgeSection() {
  const mcpGlobalEnabled = signal(true)
  const buckets = signal<Record<ExternalKnowledgeProviderId, ProviderBucket>>(
    createInitialBuckets()
  )
  const expandedProviders = signal<Record<ExternalKnowledgeProviderId, boolean>>({
    ragflow: false,
    dify: false,
    fastgpt: false
  })
  const busyKey = signal<string | null>(null)
  const loadError = signal<string | null>(null)

  // Scoped dialog state: always explicitly bound to a single provider and reset on open/close
  const dialogProvider = signal<ExternalKnowledgeProviderId | null>(null)
  const editingIndex = signal<number | null>(null)
  const draftDescription = signal('')
  const draftApiKey = signal('')
  const draftDataset = signal('')
  const draftEndpoint = signal('')
  const draftEnabled = signal(true)
  const dialogSaving = signal(false)
  const dialogError = signal<string | null>(null)

  const deleteTarget = signal<{
    provider: ExternalKnowledgeProviderId
    index: number
    description: string
  } | null>(null)
  const deleting = signal(false)
  const saving = () => Boolean(busyKey()) || deleting() || dialogSaving()
  let hydrated = false
  let refreshSeq = 0
  cleanup(() => {
    hydrated = false
    ++refreshSeq
  })

  const getProfile = (id: ExternalKnowledgeProviderId): ExternalKnowledgeProfile =>
    EXTERNAL_PROFILES.find((p) => p.id === id) ?? EXTERNAL_PROFILES[0]

  const refreshExternal = async () => {
    if (!hydrated || coreStatus().state !== 'ready') return
    const request = ++refreshSeq
    try {
      const mcpClient = createMcpClient()
      const [globalEnabled, servers] = await Promise.all([
        mcpClient.getMcpEnabled(),
        mcpClient.getMcpServers()
      ])
      if (request !== refreshSeq) return
      mcpGlobalEnabled.set(Boolean(globalEnabled))
      loadError.set(null)

      const next = createInitialBuckets()
      for (const profile of EXTERNAL_PROFILES) {
        const srv = servers[profile.serverName] as MCPServerConfig | undefined
        next[profile.id].serverEnabled = Boolean(srv?.enabled)
        if (srv?.env !== undefined) {
          try {
            next[profile.id].configs = parseProviderConfigs(srv.env, profile.multipleDatasets)
            next[profile.id].loadError = null
          } catch {
            next[profile.id].configs = []
            next[profile.id].loadError = tr('common.error.invalidJson')
          }
        }
      }
      buckets.set(next)
    } catch (err) {
      if (request !== refreshSeq) return
      loadError.set(err instanceof Error ? err.message : tr('common.error.requestFailed'))
    }
  }

  effect(() => {
    const ready = coreStatus().state === 'ready'
    if (ready && !hydrated) {
      hydrated = true
      queueMicrotask(() => void refreshExternal())
    } else if (!ready) {
      hydrated = false
      ++refreshSeq
    }
  })

  const resetDialogDraft = (profile?: ExternalKnowledgeProfile) => {
    draftDescription.set('')
    draftApiKey.set('')
    draftDataset.set('')
    draftEndpoint.set(profile?.defaultEndpoint ?? '')
    draftEnabled.set(true)
    dialogError.set(null)
  }

  const closeDialog = () => {
    if (dialogSaving()) return
    dialogProvider.set(null)
    editingIndex.set(null)
    resetDialogDraft()
  }

  const openConfigDialog = (provider: ExternalKnowledgeProviderId, index: number | null) => {
    const profile = getProfile(provider)
    // Completely reset draft fields first so credentials/endpoints never leak across providers
    resetDialogDraft(profile)
    editingIndex.set(index)
    if (index !== null) {
      const existing = buckets()[provider].configs[index]
      if (existing) {
        draftDescription.set(existing.description)
        draftApiKey.set(existing.apiKey)
        draftDataset.set(formatDatasetText(existing, profile.multipleDatasets))
        draftEndpoint.set(existing.endpoint)
        draftEnabled.set(existing.enabled)
      }
    }
    dialogProvider.set(provider)
  }

  const persistProviderConfigs = async (
    provider: ExternalKnowledgeProviderId,
    nextConfigs: ExternalKnowledgeEntry[]
  ) => {
    const profile = getProfile(provider)
    if (coreStatus().state === 'ready') {
      const expected = JSON.stringify(buckets()[provider].configs)
      const client = createMcpClient()
      const servers = await client.getMcpServers()
      const env = servers[profile.serverName]?.env
      const latest = parseProviderConfigs(env, profile.multipleDatasets)
      if (JSON.stringify(latest) !== expected) {
        // Positional selections can point at a different source after another window edits the list.
        deleteTarget.set(null)
        dialogProvider.set(null)
        editingIndex.set(null)
        resetDialogDraft()
        await refreshExternal()
        throw new Error(tr('common.error.operationFailed'))
      }
      await client.updateMcpServer(profile.serverName, {
        env: {
          ...env,
          configs: toPersistedConfigs(nextConfigs, profile.multipleDatasets)
        } as unknown as Record<string, string>
      })
      await refreshExternal()
    } else if (offlinePreviewMode()) {
      buckets.update((prev) => ({
        ...prev,
        [provider]: {
          ...prev[provider],
          configs: nextConfigs.map((entry) => ({
            ...entry,
            ...(entry.datasetIds ? { datasetIds: [...entry.datasetIds] } : {})
          })),
          loadError: null
        }
      }))
    } else {
      throw new Error(tr('common.error.operationFailed'))
    }
  }

  const toggleProviderServer = async (
    provider: ExternalKnowledgeProviderId,
    nextEnabled: boolean
  ) => {
    const profile = getProfile(provider)
    const lockKey = `server:${provider}`
    if (saving()) return
    busyKey.set(lockKey)
    try {
      if (coreStatus().state === 'ready') {
        const applied = await createMcpClient().setMcpServerEnabled(profile.serverName, nextEnabled)
        buckets.update((prev) => ({
          ...prev,
          [provider]: { ...prev[provider], serverEnabled: Boolean(applied) }
        }))
        await refreshExternal()
      } else if (offlinePreviewMode()) {
        buckets.update((prev) => ({
          ...prev,
          [provider]: { ...prev[provider], serverEnabled: nextEnabled }
        }))
      } else {
        throw new Error(tr('common.error.operationFailed'))
      }
    } catch (err) {
      pushToast({
        title: tr('common.error.operationFailed'),
        description: err instanceof Error ? err.message : String(err),
        tone: 'error'
      })
      await refreshExternal()
    } finally {
      busyKey.set(null)
    }
  }

  const toggleEntryEnabled = async (
    provider: ExternalKnowledgeProviderId,
    index: number,
    enabled: boolean
  ) => {
    const lockKey = `entry:${provider}:${index}`
    if (saving()) return
    busyKey.set(lockKey)
    try {
      const current = buckets()[provider].configs
      if (index < 0 || index >= current.length) return
      const next = current.map((entry, idx) => (idx === index ? { ...entry, enabled } : entry))
      await persistProviderConfigs(provider, next)
    } catch (err) {
      pushToast({
        title: tr('common.error.operationFailed'),
        description: err instanceof Error ? err.message : String(err),
        tone: 'error'
      })
    } finally {
      busyKey.set(null)
    }
  }

  const saveDialogConfig = async () => {
    const provider = dialogProvider()
    if (!provider || saving()) return
    const profile = getProfile(provider)
    const description = draftDescription().trim()
    const apiKey = draftApiKey().trim()
    const endpoint = draftEndpoint().trim()
    const rawDataset = draftDataset().trim()

    if (!description || !apiKey || !rawDataset || !endpoint) {
      dialogError.set(tr('settings.knowledgeBase.externalFieldsRequired'))
      return
    }

    const datasetIds = profile.multipleDatasets
      ? rawDataset
          .split(',')
          .map((item) => item.trim())
          .filter(Boolean)
      : []

    if (profile.multipleDatasets && datasetIds.length === 0) {
      dialogError.set(tr('settings.knowledgeBase.datasetIdRequired'))
      return
    }

    const entry: ExternalKnowledgeEntry = profile.multipleDatasets
      ? {
          description,
          apiKey,
          endpoint,
          enabled: draftEnabled(),
          datasetIds
        }
      : {
          description,
          apiKey,
          endpoint,
          enabled: draftEnabled(),
          datasetId: rawDataset
        }

    const current = buckets()[provider].configs
    const idx = editingIndex()
    const next =
      idx === null ? [...current, entry] : current.map((item, i) => (i === idx ? entry : item))

    dialogSaving.set(true)
    dialogError.set(null)
    try {
      await persistProviderConfigs(provider, next)
      dialogProvider.set(null)
      editingIndex.set(null)
      resetDialogDraft()
      pushToast({
        title: tr('common.saved'),
        description: `${profile.name}: ${description}`,
        tone: 'success'
      })
    } catch (err) {
      const msg = err instanceof Error ? err.message : tr('common.error.operationFailed')
      dialogError.set(msg)
      pushToast({
        title: tr('common.error.operationFailed'),
        description: msg,
        tone: 'error'
      })
    } finally {
      dialogSaving.set(false)
    }
  }

  const confirmDeleteEntry = async () => {
    const target = deleteTarget()
    if (!target || saving()) return
    deleting.set(true)
    try {
      const current = buckets()[target.provider].configs
      const next = current.filter((_, idx) => idx !== target.index)
      await persistProviderConfigs(target.provider, next)
      deleteTarget.set(null)
      pushToast({
        title: tr('common.delete'),
        description: target.description,
        tone: 'success'
      })
    } catch (err) {
      pushToast({
        title: tr('common.error.operationFailed'),
        description: err instanceof Error ? err.message : String(err),
        tone: 'error'
      })
    } finally {
      deleting.set(false)
    }
  }

  const activeDialogProfile = () => {
    const id = dialogProvider()
    return id ? getProfile(id) : null
  }

  return (
    <SettingsSectionCard
      title={tr('settings.knowledgeBase.externalTitle')}
      description={
        mcpGlobalEnabled()
          ? tr('settings.knowledgeBase.externalDescription')
          : tr('settings.mcp.enableToAccess')
      }
      action={
        <Button
          variant="outline"
          size="sm"
          icon="refresh-cw"
          label={tr('mcp.tools.refresh')}
          onPress={() => void refreshExternal()}
        />
      }
    >
      <If when={Boolean(loadError())}>
        <InlineError message={loadError()!} onRetry={() => void refreshExternal()} />
      </If>

      <View class="gap-2.5">
        <Each of={EXTERNAL_PROFILES}>
          {(profile) => {
            const bucket = () => buckets()[profile().id]
            const isOpen = () => expandedProviders()[profile().id]
            const titleText = () => tr(profile().titleKey)
            return (
              <View
                testID={`external-kb-provider-${profile().id}`}
                class="rounded-lg border border-border bg-background p-3 gap-2.5"
              >
                <View class="flex-row items-center justify-between gap-2">
                  <View class="flex-1 min-w-0 gap-0.5">
                    <View class="flex-row items-center gap-2 flex-wrap">
                      <Text class="text-sm font-medium text-foreground">{titleText()}</Text>
                      <Badge
                        label={tr('settings.knowledgeBase.configCount', {
                          count: bucket().configs.length
                        })}
                        variant="secondary"
                      />
                      <Badge
                        label={
                          bucket().serverEnabled ? tr('common.enabled') : tr('common.disabled')
                        }
                        variant={bucket().serverEnabled ? 'success' : 'outline'}
                      />
                    </View>
                    <Text class="text-xs text-muted-foreground">
                      {tr(profile().descriptionKey)}
                    </Text>
                  </View>
                  <View class="flex-row items-center gap-2 shrink-0">
                    <Switch
                      testID={`external-kb-switch-${profile().id}`}
                      checked={bucket().serverEnabled}
                      disabled={!mcpGlobalEnabled() || saving()}
                      onChange={(enabled) => void toggleProviderServer(profile().id, enabled)}
                    />
                    <Button
                      variant="ghost"
                      size="icon"
                      icon={isOpen() ? 'chevron-up' : 'chevron-down'}
                      accessibilityLabel={`${isOpen() ? tr('common.collapse') : tr('common.expand')}: ${titleText()}`}
                      onPress={() =>
                        expandedProviders.update((prev) => ({
                          ...prev,
                          [profile().id]: !prev[profile().id]
                        }))
                      }
                    />
                  </View>
                </View>

                <If when={isOpen()}>
                  <View class="gap-2 pt-2 border-t border-border/60">
                    <If when={Boolean(bucket().loadError)}>
                      <InlineError
                        message={bucket().loadError!}
                        onRetry={() => void refreshExternal()}
                      />
                    </If>

                    <If when={bucket().configs.length === 0 && !bucket().loadError}>
                      <Text class="text-xs text-muted-foreground">
                        {tr('settings.knowledgeBase.externalEmpty', { name: profile().name })}
                      </Text>
                    </If>

                    <Each of={bucket().configs}>
                      {(cfg, index) => (
                        <View class="rounded-md border border-border bg-card p-2.5 gap-1.5">
                          <View class="flex-row items-center justify-between gap-2">
                            <Text class="text-xs font-medium text-foreground flex-1 truncate">
                              {cfg().description}
                            </Text>
                            <View class="flex-row items-center gap-1.5 shrink-0">
                              <Switch
                                checked={cfg().enabled}
                                disabled={
                                  saving() || Boolean(bucket().loadError) || Boolean(loadError())
                                }
                                onChange={(val) =>
                                  void toggleEntryEnabled(profile().id, index(), val)
                                }
                              />
                              <Button
                                variant="ghost"
                                size="icon"
                                icon="edit-3"
                                disabled={
                                  saving() || Boolean(bucket().loadError) || Boolean(loadError())
                                }
                                accessibilityLabel={`${tr('common.edit')}: ${cfg().description}`}
                                onPress={() => openConfigDialog(profile().id, index())}
                              />
                              <Button
                                variant="ghost"
                                size="icon"
                                icon="trash-2"
                                disabled={
                                  saving() || Boolean(bucket().loadError) || Boolean(loadError())
                                }
                                accessibilityLabel={`${tr('common.delete')}: ${cfg().description}`}
                                onPress={() =>
                                  deleteTarget.set({
                                    provider: profile().id,
                                    index: index(),
                                    description: cfg().description
                                  })
                                }
                              />
                            </View>
                          </View>
                          <View class="flex-row flex-wrap gap-x-4 gap-y-1">
                            <Text class="text-xs text-muted-foreground">
                              {tr('settings.knowledgeBase.apiKey')}: {maskApiKey(cfg().apiKey)}
                            </Text>
                            <Text class="text-xs text-muted-foreground">
                              {tr('settings.knowledgeBase.datasetId')}:{' '}
                              {formatDatasetText(cfg(), profile().multipleDatasets)}
                            </Text>
                            <Text class="text-xs text-muted-foreground">
                              {tr('settings.knowledgeBase.endpoint')}: {cfg().endpoint}
                            </Text>
                          </View>
                        </View>
                      )}
                    </Each>

                    <View class="flex-row">
                      <Button
                        testID={`external-kb-add-${profile().id}`}
                        variant="outline"
                        size="sm"
                        icon="plus"
                        disabled={saving() || Boolean(bucket().loadError) || Boolean(loadError())}
                        label={tr(profile().addLabelKey)}
                        onPress={() => openConfigDialog(profile().id, null)}
                      />
                    </View>
                  </View>
                </If>
              </View>
            )
          }}
        </Each>
      </View>

      <Dialog
        open={Boolean(dialogProvider())}
        width={480}
        title={
          activeDialogProfile()
            ? editingIndex() === null
              ? tr(activeDialogProfile()!.addLabelKey)
              : tr(activeDialogProfile()!.editLabelKey)
            : ''
        }
        description={activeDialogProfile() ? tr(activeDialogProfile()!.descriptionKey) : undefined}
        onClose={closeDialog}
        footer={
          <>
            <Button
              variant="outline"
              label={tr('common.cancel')}
              disabled={dialogSaving()}
              onPress={closeDialog}
            />
            <Button
              variant="primary"
              label={
                editingIndex() === null
                  ? tr('settings.knowledgeBase.addConfig')
                  : tr('common.confirm')
              }
              loading={dialogSaving()}
              onPress={() => void saveDialogConfig()}
            />
          </>
        }
      >
        <View class="gap-3">
          <If when={Boolean(dialogError())}>
            <InlineError message={dialogError()!} />
          </If>
          <Input
            label={tr('settings.knowledgeBase.descriptionDesc')}
            value={draftDescription()}
            placeholder={tr('settings.knowledgeBase.descriptionPlaceholder')}
            onChange={(v) => {
              draftDescription.set(v)
              dialogError.set(null)
            }}
          />
          <Input
            label={tr('settings.knowledgeBase.apiKey')}
            masked
            value={draftApiKey()}
            placeholder={`${activeDialogProfile()?.name ?? ''} ${tr('settings.knowledgeBase.apiKey')}`}
            onChange={(v) => {
              draftApiKey.set(v)
              dialogError.set(null)
            }}
          />
          <Input
            label={
              activeDialogProfile()?.multipleDatasets
                ? tr('settings.knowledgeBase.datasetIds')
                : tr('settings.knowledgeBase.datasetId')
            }
            value={draftDataset()}
            placeholder={
              activeDialogProfile()
                ? activeDialogProfile()!.multipleDatasets
                  ? 'dataset-id-1, dataset-id-2'
                  : `${activeDialogProfile()!.name} ${tr('settings.knowledgeBase.datasetId')}`
                : ''
            }
            onChange={(v) => {
              draftDataset.set(v)
              dialogError.set(null)
            }}
          />
          <Input
            label={tr('settings.knowledgeBase.endpoint')}
            value={draftEndpoint()}
            placeholder={activeDialogProfile()?.defaultEndpoint ?? ''}
            onChange={(v) => {
              draftEndpoint.set(v)
              dialogError.set(null)
            }}
          />
        </View>
      </Dialog>

      <ConfirmDialog
        open={Boolean(deleteTarget())}
        title={tr('common.delete')}
        description={
          deleteTarget()
            ? tr('settings.knowledgeBase.removeExternalConfigDesc', {
                name: getProfile(deleteTarget()!.provider).name,
                description: deleteTarget()!.description
              })
            : ''
        }
        confirmLabel={tr('common.delete')}
        cancelLabel={tr('common.cancel')}
        destructive
        loading={deleting()}
        onConfirm={() => void confirmDeleteEntry()}
        onCancel={() => {
          if (!deleting()) deleteTarget.set(null)
        }}
      />
    </SettingsSectionCard>
  )
}
