import { signal, Text, View } from 'nsh'
import { coreStatus, createConfigClient, createKnowledgeClient } from '../../../api'
import { Badge, Button, Dialog, Input, pushToast, Switch } from '../../../ui'
import { SettingsPageShell, SettingsSectionCard } from '../components/SettingsPrimitives'

interface KnowledgeBaseSummary {
  id: string
  description: string
  embeddingModel: string
  enabled: boolean
  fileCount: number
}

export function KnowledgeBasePage() {
  const bases = signal<KnowledgeBaseSummary[]>([])
  const createOpen = signal(false)
  const draftName = signal('')
  const draftEmbedding = signal('text-embedding-3-small')
  const queryText = signal('')
  const queryMatches = signal<string[]>([])

  const refresh = async () => {
    if (coreStatus().state !== 'ready') return
    try {
      const cfgs = await createConfigClient().getKnowledgeConfigs()
      const kbClient = createKnowledgeClient()
      const next: KnowledgeBaseSummary[] = []
      for (const cfg of cfgs) {
        const files = await kbClient.listFiles(cfg.id).catch(() => [])
        next.push({
          id: cfg.id,
          description: cfg.description || cfg.id,
          embeddingModel: `${cfg.embedding.providerId}/${cfg.embedding.modelId}`,
          enabled: cfg.enabled,
          fileCount: files.length
        })
      }
      bases.set(next)
    } catch {
      // ignore
    }
  }

  if (coreStatus().state === 'ready') {
    void refresh()
  }

  const createKb = () => {
    const desc = draftName().trim()
    if (!desc) return
    bases.update((list) => [
      ...list,
      {
        id: `kb-${Date.now()}`,
        description: desc,
        embeddingModel: draftEmbedding(),
        enabled: true,
        fileCount: 0
      }
    ])
    draftName.set('')
    createOpen.set(false)
    pushToast({ title: `Created knowledge base "${desc}"`, tone: 'success', durationMs: 2000 })
  }

  return (
    <SettingsPageShell
      title="Knowledge Base"
      description="Manage built-in and external RAG knowledge bases, file indexing queues, and similarity checks."
      action={
        <Button
          variant="primary"
          size="sm"
          icon="plus"
          label="New Knowledge Base"
          onPress={() => createOpen.set(true)}
        />
      }
    >
      <SettingsSectionCard title={`Knowledge Bases (${bases().length})`}>
        <If when={bases().length === 0}>
          <Text class="text-xs text-muted-foreground">
            No knowledge bases configured yet. Click "New Knowledge Base" to index local documents.
          </Text>
        </If>
        <Each of={bases()}>
          {(kb) => (
            <View class="rounded-lg border border-border bg-background p-3 gap-2">
              <View class="flex-row items-center justify-between gap-2">
                <View class="gap-0.5 flex-1">
                  <Text class="text-sm font-medium text-foreground">{kb().description}</Text>
                  <View class="flex-row items-center gap-1.5">
                    <Badge label={kb().embeddingModel} variant="outline" />
                    <Badge label={`${kb().fileCount} files`} variant="secondary" />
                  </View>
                </View>
                <Switch
                  checked={kb().enabled}
                  onChange={(v) =>
                    bases.update((list) =>
                      list.map((item) => (item.id === kb().id ? { ...item, enabled: v } : item))
                    )
                  }
                />
              </View>
              <View class="flex-row gap-1.5">
                <Button
                  variant="outline"
                  size="sm"
                  label="Pause Queue"
                  onPress={() => {
                    if (coreStatus().state === 'ready') {
                      void createKnowledgeClient().pauseAllRunningTasks(kb().id)
                    }
                  }}
                />
                <Button
                  variant="ghost"
                  size="sm"
                  label="Resume Queue"
                  onPress={() => {
                    if (coreStatus().state === 'ready') {
                      void createKnowledgeClient().resumeAllPausedTasks(kb().id)
                    }
                  }}
                />
              </View>
            </View>
          )}
        </Each>
      </SettingsSectionCard>

      <SettingsSectionCard title="Similarity Search Preview">
        <View class="flex-row items-end gap-2">
          <View class="flex-1">
            <Input
              label="Test Query"
              value={queryText()}
              placeholder="Search indexed knowledge chunks..."
              onChange={(v) => queryText.set(v)}
            />
          </View>
          <Button
            variant="outline"
            size="md"
            icon="search"
            label="Query"
            onPress={() => {
              const target = bases()[0]
              if (target && coreStatus().state === 'ready') {
                void createKnowledgeClient()
                  .similarityQuery(target.id, queryText())
                  .then((hits) =>
                    queryMatches.set(hits.map((h) => JSON.stringify(h).slice(0, 140)))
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
        title="New Knowledge Base"
        onClose={() => createOpen.set(false)}
        footer={
          <>
            <Button variant="outline" label="Cancel" onPress={() => createOpen.set(false)} />
            <Button variant="primary" label="Create" onPress={createKb} />
          </>
        }
      >
        <View class="gap-3">
          <Input
            label="Name"
            value={draftName()}
            placeholder="Architecture Docs"
            onChange={(v) => draftName.set(v)}
          />
          <Input
            label="Embedding Model"
            value={draftEmbedding()}
            onChange={(v) => draftEmbedding.set(v)}
          />
        </View>
      </Dialog>
    </SettingsPageShell>
  )
}
