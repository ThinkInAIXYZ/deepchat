import { effect, signal, Text, View } from 'nsh'
import type { BuiltinKnowledgeConfig } from '@shared/types/knowledge'
import {
  coreStatus,
  createConfigClient,
  createDeviceClient,
  createKnowledgeClient,
  offlinePreviewMode
} from '../../../api'
import { availableModels } from '../../../stores/modelCatalogStore'
import { Badge, Button, Dialog, Input, pushToast, Select, Switch, tr } from '../../../ui'
import { SettingsPageShell, SettingsSectionCard } from '../components/SettingsPrimitives'

interface KnowledgeFileRow {
  id: string
  name: string
  status?: string
}

interface KnowledgeBaseSummary {
  config: BuiltinKnowledgeConfig
  files: KnowledgeFileRow[]
}

export function KnowledgeBasePage() {
  const bases = signal<KnowledgeBaseSummary[]>([])
  const createOpen = signal(false)
  const draftName = signal('')
  const draftEmbedding = signal('')
  const draftChunkSize = signal('1024')
  const draftChunkOverlap = signal('128')
  const queryText = signal('')
  const queryMatches = signal<string[]>([])
  let hydrated = false

  const refresh = async () => {
    if (coreStatus().state !== 'ready') return
    try {
      const cfgs = await createConfigClient().getKnowledgeConfigs()
      const kbClient = createKnowledgeClient()
      const next: KnowledgeBaseSummary[] = []
      for (const cfg of cfgs) {
        const files = await kbClient.listFiles(cfg.id).catch(() => [])
        next.push({
          config: cfg,
          files: files.map((f) => {
            const rec = f as unknown as Record<string, unknown>
            return {
              id: String(rec.id ?? ''),
              name: String(rec.name ?? rec.path ?? rec.id ?? ''),
              status: typeof rec.status === 'string' ? rec.status : undefined
            }
          })
        })
      }
      bases.set(next)
    } catch {
      // ignore
    }
  }

  effect(() => {
    const ready = coreStatus().state === 'ready'
    if (ready && !hydrated) {
      hydrated = true
      queueMicrotask(() => void refresh())
    } else if (!ready) {
      hydrated = false
    }
  })

  const embeddingOptions = () =>
    availableModels().map((m) => ({
      value: `${m.providerId}::${m.id}`,
      title: `${m.name} (${m.providerId})`
    }))

  const persistConfigs = async (configs: BuiltinKnowledgeConfig[]) => {
    if (coreStatus().state === 'ready') {
      await createConfigClient().setKnowledgeConfigs(configs)
      await refresh()
    }
  }

  const createKb = async () => {
    const desc = draftName().trim()
    if (!desc) return
    const sel = draftEmbedding() || embeddingOptions()[0]?.value || 'openai::text-embedding-3-small'
    const [providerId, modelId] = sel.split('::')
    const created: BuiltinKnowledgeConfig = {
      id: `kb-${Date.now()}`,
      description: desc,
      enabled: true,
      embedding: {
        providerId: providerId || 'openai',
        modelId: modelId || 'text-embedding-3-small'
      },
      chunkSize: Math.max(128, Number(draftChunkSize()) || 1024),
      chunkOverlap: Math.max(0, Number(draftChunkOverlap()) || 128)
    } as BuiltinKnowledgeConfig

    try {
      if (coreStatus().state === 'ready') {
        const current = bases().map((b) => b.config)
        await persistConfigs([...current, created])
      } else if (offlinePreviewMode()) {
        bases.update((list) => [...list, { config: created, files: [] }])
      } else {
        pushToast({
          title: tr('common.error.operationFailed'),
          description:
            'Core runtime is unavailable. Start or reconnect Core before adding a knowledge base.',
          tone: 'error'
        })
        return
      }
      draftName.set('')
      createOpen.set(false)
      pushToast({
        title: tr('settings.knowledgeBase.configAdded'),
        description: desc,
        tone: 'success'
      })
    } catch (error) {
      pushToast({
        title: tr('common.error.operationFailed'),
        description: error instanceof Error ? error.message : String(error),
        tone: 'error'
      })
    }
  }

  const addFileToKb = async (kbId: string) => {
    if (coreStatus().state !== 'ready') return
    try {
      const picked = await createDeviceClient().selectFiles()
      if (!picked.canceled && picked.filePaths.length > 0) {
        for (const path of picked.filePaths) {
          await createKnowledgeClient().addFile(kbId, path)
        }
        await refresh()
      }
    } catch (error) {
      pushToast({
        title: tr('common.error.operationFailed'),
        description: error instanceof Error ? error.message : String(error),
        tone: 'error'
      })
    }
  }

  return (
    <SettingsPageShell
      title={tr('settings.knowledgeBase.title')}
      description={tr('settings.knowledgeBase.builtInKnowledgeDescription')}
      action={
        <Button
          variant="primary"
          size="sm"
          icon="plus"
          label={tr('settings.knowledgeBase.addKnowledgeBase')}
          onPress={() => createOpen.set(true)}
        />
      }
    >
      <SettingsSectionCard
        title={`${tr('settings.knowledgeBase.builtInKnowledgeTitle')} (${bases().length})`}
      >
        <If when={bases().length === 0}>
          <Text class="text-xs text-muted-foreground">
            {tr('settings.knowledgeBase.builtInKnowledgeDescription')}
          </Text>
        </If>
        <Each of={bases()}>
          {(kb) => (
            <View class="rounded-lg border border-border bg-background p-3 gap-2">
              <View class="flex-row items-center justify-between gap-2">
                <View class="gap-0.5 flex-1 min-w-0">
                  <Text class="text-sm font-medium text-foreground truncate">
                    {kb().config.description || kb().config.id}
                  </Text>
                  <View class="flex-row items-center gap-1.5 flex-wrap">
                    <Badge
                      label={`${kb().config.embedding.providerId}/${kb().config.embedding.modelId}`}
                      variant="outline"
                    />
                    <Badge label={`${kb().files.length} files`} variant="secondary" />
                  </View>
                </View>
                <Switch
                  checked={kb().config.enabled}
                  onChange={(enabled) => {
                    const updated = bases().map((item) =>
                      item.config.id === kb().config.id ? { ...item.config, enabled } : item.config
                    )
                    bases.update((list) =>
                      list.map((item) =>
                        item.config.id === kb().config.id
                          ? { ...item, config: { ...item.config, enabled } }
                          : item
                      )
                    )
                    void persistConfigs(updated)
                  }}
                />
              </View>

              <If when={kb().files.length > 0}>
                <View class="gap-1 pt-1 border-t border-border/60">
                  <Each of={kb().files.slice(0, 8)}>
                    {(file) => (
                      <View class="flex-row items-center justify-between gap-2">
                        <Text class="text-xs text-muted-foreground flex-1 truncate">
                          {file().name}
                        </Text>
                        <View class="flex-row items-center gap-1 shrink-0">
                          <If when={Boolean(file().status)}>
                            <Badge label={file().status!} variant="outline" />
                          </If>
                          <Button
                            variant="ghost"
                            size="icon"
                            icon="trash-2"
                            accessibilityLabel={`Delete ${file().name}`}
                            onPress={() => {
                              if (coreStatus().state === 'ready') {
                                void createKnowledgeClient()
                                  .deleteFile(kb().config.id, file().id)
                                  .then(() => refresh())
                              }
                            }}
                          />
                        </View>
                      </View>
                    )}
                  </Each>
                </View>
              </If>

              <View class="flex-row gap-1.5 flex-wrap">
                <Button
                  variant="outline"
                  size="sm"
                  icon="plus"
                  label={tr('common.add')}
                  onPress={() => void addFileToKb(kb().config.id)}
                />
                <Button
                  variant="outline"
                  size="sm"
                  icon="pause"
                  label="Pause"
                  onPress={() => {
                    if (coreStatus().state === 'ready') {
                      void createKnowledgeClient().pauseAllRunningTasks(kb().config.id)
                    }
                  }}
                />
                <Button
                  variant="ghost"
                  size="sm"
                  icon="play"
                  label="Resume"
                  onPress={() => {
                    if (coreStatus().state === 'ready') {
                      void createKnowledgeClient().resumeAllPausedTasks(kb().config.id)
                    }
                  }}
                />
                <Button
                  variant="ghost"
                  size="sm"
                  icon="trash-2"
                  label={tr('settings.mcp.removeServer')}
                  onPress={() => {
                    const remaining = bases()
                      .filter((item) => item.config.id !== kb().config.id)
                      .map((item) => item.config)
                    void persistConfigs(remaining)
                  }}
                />
              </View>
            </View>
          )}
        </Each>
      </SettingsSectionCard>

      <SettingsSectionCard title={tr('settings.common.navigationSearch')}>
        <View class="flex-row items-end gap-2">
          <View class="flex-1">
            <Input
              value={queryText()}
              placeholder={tr('settings.knowledgeBase.descriptionPlaceholder')}
              onChange={(v) => queryText.set(v)}
            />
          </View>
          <Button
            variant="outline"
            size="md"
            icon="search"
            label={tr('chat.sidebar.search')}
            onPress={() => {
              const target = bases()[0]
              if (target && coreStatus().state === 'ready') {
                void createKnowledgeClient()
                  .similarityQuery(target.config.id, queryText())
                  .then((hits) =>
                    queryMatches.set(hits.map((h) => JSON.stringify(h).slice(0, 160)))
                  )
              }
            }}
          />
        </View>
        <Each of={queryMatches()}>
          {(hit) => <Text class="text-xs text-muted-foreground">{hit()}</Text>}
        </Each>
      </SettingsSectionCard>

      <Dialog
        open={createOpen()}
        title={tr('settings.knowledgeBase.addBuiltinKnowledgeConfig')}
        onClose={() => createOpen.set(false)}
        footer={
          <>
            <Button
              variant="outline"
              label={tr('common.cancel')}
              onPress={() => createOpen.set(false)}
            />
            <Button
              variant="primary"
              label={tr('settings.knowledgeBase.addConfig')}
              onPress={() => void createKb()}
            />
          </>
        }
      >
        <View class="gap-3">
          <Input
            label={tr('promptSetting.description')}
            value={draftName()}
            placeholder={tr('settings.knowledgeBase.descriptionPlaceholder')}
            onChange={(v) => draftName.set(v)}
          />
          <Select
            label={tr('settings.knowledgeBase.embeddingModel')}
            value={draftEmbedding()}
            items={embeddingOptions()}
            placeholder={tr('settings.knowledgeBase.selectEmbeddingModel')}
            onChange={(v) => {
              if (v) draftEmbedding.set(v)
            }}
          />
          <View class="flex-row gap-2">
            <Input
              label={tr('settings.knowledgeBase.chunkSize')}
              value={draftChunkSize()}
              class="flex-1"
              onChange={(v) => draftChunkSize.set(v)}
            />
            <Input
              label={tr('settings.knowledgeBase.chunkOverlap')}
              value={draftChunkOverlap()}
              class="flex-1"
              onChange={(v) => draftChunkOverlap.set(v)}
            />
          </View>
        </View>
      </Dialog>
    </SettingsPageShell>
  )
}
