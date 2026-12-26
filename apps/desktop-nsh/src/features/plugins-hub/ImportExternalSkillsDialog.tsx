import { effect, Scroll, signal, Text, View } from 'nsh'
import { Button as BaseButton } from 'nsh/base'
import type {
  AgentSkillImportConflictStrategy,
  AgentSkillImportPreviewItem,
  AgentSkillImportPreviewStatus,
  AgentSkillImportResult,
  AgentSkillImportSourceInfo
} from '@shared/types/agentSkillImport'
import { coreStatus, createSkillClient } from '../../api'
import {
  Badge,
  Button,
  Checkbox,
  Dialog,
  EmptyState,
  InlineError,
  RadioGroup,
  tr,
  type BadgeVariant
} from '../../ui'

export interface ImportExternalSkillsDialogProps {
  open: boolean
  onClose: () => void
  onImported: () => void
}

function statusBadgeVariant(status: AgentSkillImportPreviewStatus): BadgeVariant {
  if (status === 'ready') return 'success'
  if (status === 'conflict') return 'warning'
  if (status === 'unavailable') return 'destructive'
  return 'outline'
}

export function ImportExternalSkillsDialog(props: ImportExternalSkillsDialogProps) {
  const sources = signal<AgentSkillImportSourceInfo[]>([])
  const selectedSourceId = signal('')
  const previewItems = signal<AgentSkillImportPreviewItem[]>([])
  const selectedNames = signal<string[]>([])
  const strategies = signal<Record<string, AgentSkillImportConflictStrategy>>({})

  const loadingSources = signal(false)
  const loadingPreview = signal(false)
  const executing = signal(false)
  const errorStage = signal<'load' | 'preview' | 'execute' | null>(null)
  const errorText = signal<string | null>(null)
  const result = signal<AgentSkillImportResult | null>(null)

  // Independent sequence counters prevent loadPreviewForSource() from invalidating loadSources().
  let sourcesSeq = 0
  let previewSeq = 0

  const selectedSource = () => sources().find((s) => s.id === selectedSourceId()) ?? null

  const selectableItems = () => previewItems().filter((item) => item.status !== 'unavailable')

  const resetPreview = () => {
    previewItems.set([])
    selectedNames.set([])
    strategies.set({})
    result.set(null)
  }

  const loadPreviewForSource = async (
    source: AgentSkillImportSourceInfo | null,
    preferredNames?: Set<string>
  ) => {
    const seq = ++previewSeq
    if (!source || !source.available || coreStatus().state !== 'ready') {
      loadingPreview.set(false)
      resetPreview()
      return
    }
    loadingPreview.set(true)
    errorStage.set(null)
    errorText.set(null)
    resetPreview()
    try {
      const preview = await createSkillClient().previewAgentImport({
        source: { kind: 'external', toolId: source.source.toolId }
      })
      if (seq !== previewSeq || !props.open || selectedSourceId() !== source.id) return
      const items = Array.isArray(preview?.items) ? preview.items : []
      previewItems.set(items)
      selectedNames.set(
        items
          .filter(
            (item) =>
              item.status !== 'unavailable' && (!preferredNames || preferredNames.has(item.name))
          )
          .map((item) => item.name)
      )
      strategies.set(
        Object.fromEntries(
          items.map((item) => [item.name, item.status === 'conflict' ? 'rename' : 'skip'])
        )
      )
    } catch (err) {
      if (seq !== previewSeq) return
      errorStage.set('preview')
      errorText.set(err instanceof Error ? err.message : tr('common.error.requestFailed'))
    } finally {
      if (seq === previewSeq) loadingPreview.set(false)
    }
  }

  const loadSources = async () => {
    const seq = ++sourcesSeq
    previewSeq += 1
    loadingPreview.set(false)
    resetPreview()
    sources.set([])
    selectedSourceId.set('')
    errorStage.set(null)
    errorText.set(null)

    if (coreStatus().state !== 'ready') {
      loadingSources.set(false)
      errorStage.set('load')
      errorText.set(tr('common.error.requestFailed'))
      return
    }

    loadingSources.set(true)
    let firstAvail: AgentSkillImportSourceInfo | null = null
    try {
      const list = await createSkillClient().listAgentImportSources()
      if (seq !== sourcesSeq || !props.open) return
      const normalized = Array.isArray(list) ? list : []
      sources.set(normalized)
      firstAvail =
        normalized.find((s) => s.available && s.skillCount > 0) ??
        normalized.find((s) => s.available) ??
        null
      selectedSourceId.set(firstAvail?.id ?? '')
    } catch (err) {
      if (seq !== sourcesSeq) return
      errorStage.set('load')
      errorText.set(err instanceof Error ? err.message : tr('common.error.requestFailed'))
    } finally {
      if (seq === sourcesSeq) loadingSources.set(false)
    }

    if (seq === sourcesSeq && props.open && firstAvail) {
      void loadPreviewForSource(firstAvail)
    }
  }

  effect(() => {
    const isOpen = props.open
    queueMicrotask(() => {
      if (isOpen) {
        void loadSources()
      } else {
        sourcesSeq += 1
        previewSeq += 1
        loadingSources.set(false)
        loadingPreview.set(false)
        resetPreview()
        errorStage.set(null)
        errorText.set(null)
      }
    })
  })

  const toggleSkill = (name: string, checked: boolean) => {
    if (executing()) return
    selectedNames.update((list) => {
      const set = new Set(list)
      if (checked) set.add(name)
      else set.delete(name)
      return Array.from(set)
    })
  }

  const toggleAllSelectable = () => {
    if (executing()) return
    const allSelectable = selectableItems().map((item) => item.name)
    if (selectedNames().length >= allSelectable.length) {
      selectedNames.set([])
    } else {
      selectedNames.set(allSelectable)
    }
  }

  const updateStrategy = (name: string, val: string) => {
    if (val !== 'skip' && val !== 'rename' && val !== 'overwrite') return
    strategies.update((map) => ({ ...map, [name]: val }))
  }

  const canExecute = () =>
    Boolean(selectedSource()?.available) &&
    selectedNames().length > 0 &&
    !loadingSources() &&
    !loadingPreview() &&
    !executing()

  const executeImport = async () => {
    const src = selectedSource()
    if (!src || !canExecute() || coreStatus().state !== 'ready') return
    executing.set(true)
    errorStage.set(null)
    errorText.set(null)
    try {
      const chosen = new Set(selectedNames())
      const nextResult = await createSkillClient().executeAgentImport({
        source: { kind: 'external', toolId: src.source.toolId },
        items: previewItems()
          .filter((item) => chosen.has(item.name) && item.status !== 'unavailable')
          .map((item) => {
            const strategy = strategies()[item.name] ?? 'skip'
            return {
              skillName: item.name,
              strategy,
              acknowledgedAgentIds: strategy === 'overwrite' ? item.affectedAgentIds : undefined
            }
          })
      })
      result.set(nextResult)
      if (nextResult.imported.length > 0 || nextResult.reused.length > 0) {
        props.onImported()
      }
    } catch (err) {
      errorStage.set('execute')
      errorText.set(err instanceof Error ? err.message : tr('common.error.requestFailed'))
    } finally {
      executing.set(false)
    }
  }

  const retryFailed = () => {
    const failed = new Set(result()?.failed.map((f) => f.skillName) ?? [])
    result.set(null)
    void loadPreviewForSource(selectedSource(), failed)
  }

  const handleRetryError = () => {
    if (errorStage() === 'load') void loadSources()
    else if (errorStage() === 'preview') void loadPreviewForSource(selectedSource())
    else if (errorStage() === 'execute') void executeImport()
  }

  const handleClose = () => {
    if (executing()) return
    props.onClose()
  }

  return (
    <Dialog
      open={props.open}
      testID="plugins-agent-skill-import-dialog"
      title={tr('settings.skills.agentImport.title')}
      description={tr('settings.skills.agentImport.description')}
      width={680}
      closeOnEscape={!executing()}
      closeOnBackdropPress={!executing()}
      onClose={handleClose}
      footer={
        <>
          <Button
            variant="outline"
            label={result() ? tr('common.close') : tr('common.cancel')}
            disabled={executing()}
            onPress={handleClose}
          />
          <If when={Boolean(result()?.failed.length)}>
            <Button
              variant="outline"
              label={tr('common.retry')}
              disabled={executing()}
              onPress={retryFailed}
            />
          </If>
          <If when={!result()}>
            <Button
              testID="agent-import-execute"
              variant="primary"
              label={tr('settings.skills.agentImport.execute')}
              loading={executing()}
              disabled={!canExecute()}
              onPress={() => void executeImport()}
            />
          </If>
        </>
      }
    >
      <View class="gap-3">
        <If when={loadingSources()}>
          <Text class="text-xs text-muted-foreground py-6">{tr('common.loading')}</Text>
        </If>

        <If when={!loadingSources() && Boolean(result())}>
          <View class="gap-3">
            <View class="rounded-lg border border-border bg-muted/30 p-3.5 gap-2">
              <Text class="text-sm font-semibold text-foreground">
                {result()?.failed.length
                  ? tr('settings.skills.agentImport.resultPartial')
                  : tr('settings.skills.agentImport.resultSuccess')}
              </Text>
              <Text class="text-xs text-muted-foreground">
                {tr('settings.skills.agentImport.resultSummaryV3', {
                  imported: result()?.imported.length ?? 0,
                  reused: result()?.reused.length ?? 0,
                  skipped: result()?.skipped.length ?? 0,
                  failed: result()?.failed.length ?? 0
                })}
              </Text>
              <If when={Boolean(result()?.imported.length)}>
                <View class="flex-row flex-wrap gap-1.5 pt-1">
                  <Each of={result()?.imported ?? []}>
                    {(name) => <Badge label={name()} variant="success" />}
                  </Each>
                </View>
              </If>
              <If when={Boolean(result()?.reused.length)}>
                <View class="flex-row flex-wrap gap-1.5">
                  <Each of={result()?.reused ?? []}>
                    {(name) => (
                      <Badge
                        label={`${name()} · ${tr('settings.skills.agentImport.status.same')}`}
                        variant="outline"
                      />
                    )}
                  </Each>
                </View>
              </If>
              <If when={Boolean(result()?.skipped.length)}>
                <View class="flex-row flex-wrap gap-1.5">
                  <Each of={result()?.skipped ?? []}>
                    {(name) => (
                      <Badge
                        label={`${name()} · ${tr('settings.skills.agentImport.strategy.skip')}`}
                        variant="secondary"
                      />
                    )}
                  </Each>
                </View>
              </If>
            </View>
            <If when={Boolean(result()?.failed.length)}>
              <Scroll style={{ maxHeight: 180 }}>
                <View class="gap-1.5">
                  <Each of={result()?.failed ?? []}>
                    {(fail) => (
                      <View class="rounded-md border border-destructive/30 bg-destructive/10 p-2.5 gap-0.5">
                        <Text class="text-xs font-medium text-foreground">{fail().skillName}</Text>
                        <Text class="text-xs text-destructive">{fail().reason}</Text>
                      </View>
                    )}
                  </Each>
                </View>
              </Scroll>
            </If>
          </View>
        </If>

        <If when={!loadingSources() && !result()}>
          <If when={sources().length === 0 && !errorText()}>
            <EmptyState
              icon="download"
              title={tr('settings.skills.agentImport.emptySources')}
              description={tr('settings.skills.agentImport.description')}
            />
          </If>

          <If when={sources().length > 0}>
            <View class="gap-2">
              <Text class="text-xs font-semibold text-foreground">
                {tr('settings.skills.agentImport.sourceTitle')}
              </Text>
              <View class="flex-row flex-wrap gap-2">
                <Each of={sources()}>
                  {(src) => {
                    const isSelected = () => selectedSourceId() === src().id
                    return (
                      <BaseButton
                        testID={`agent-import-source-${src().id}`}
                        disabled={!src().available || executing()}
                        onPress={() => {
                          if (!src().available || src().id === selectedSourceId()) return
                          selectedSourceId.set(src().id)
                          void loadPreviewForSource(src())
                        }}
                        class={
                          isSelected()
                            ? 'rounded-lg border border-primary bg-primary/10 px-3 py-2 gap-0.5'
                            : 'rounded-lg border border-border bg-card px-3 py-2 gap-0.5 disabled:opacity-45 hover:bg-accent/50'
                        }
                      >
                        <View class="flex-row items-center gap-1.5">
                          <Text class="text-xs font-medium text-foreground">{src().name}</Text>
                          <Badge
                            label={
                              src().available
                                ? tr('settings.skills.agentImport.skillCount', {
                                    count: src().skillCount
                                  })
                                : tr('settings.skills.agentImport.status.unavailable')
                            }
                            variant={src().available && src().skillCount > 0 ? 'info' : 'outline'}
                          />
                        </View>
                      </BaseButton>
                    )
                  }}
                </Each>
              </View>
            </View>
          </If>

          <If when={Boolean(selectedSource())}>
            <View class="gap-2">
              <View class="flex-row items-center justify-between gap-2">
                <Text class="text-xs font-semibold text-foreground">
                  {tr('settings.skills.agentImport.previewTitle')}
                </Text>
                <If when={!loadingPreview() && selectableItems().length > 0}>
                  <Button
                    variant="ghost"
                    size="sm"
                    label={
                      selectedNames().length >= selectableItems().length
                        ? tr('settings.skills.sync.deselectAll')
                        : tr('settings.skills.sync.selectAll')
                    }
                    disabled={executing()}
                    onPress={toggleAllSelectable}
                  />
                </If>
              </View>
              <If when={loadingPreview()}>
                <Text class="text-xs text-muted-foreground py-4">{tr('common.loading')}</Text>
              </If>
              <If when={!loadingPreview() && previewItems().length === 0}>
                <EmptyState
                  icon="sparkles"
                  title={tr('settings.skills.agentImport.emptyPreview')}
                  description=""
                />
              </If>
              <If when={!loadingPreview() && previewItems().length > 0}>
                <Scroll style={{ maxHeight: 260 }}>
                  <View class="gap-2 pr-1">
                    <Each of={previewItems()}>
                      {(item) => (
                        <View
                          testID={`agent-import-skill-${item().name}`}
                          class="rounded-lg border border-border bg-card p-3 gap-2"
                        >
                          <View class="flex-row items-start justify-between gap-2">
                            <View class="flex-row items-start gap-2 flex-1 min-w-0">
                              <Checkbox
                                checked={selectedNames().includes(item().name)}
                                disabled={item().status === 'unavailable' || executing()}
                                onChange={(checked) => toggleSkill(item().name, checked)}
                              />
                              <View class="gap-0.5 flex-1 min-w-0">
                                <View class="flex-row items-center gap-1.5 flex-wrap">
                                  <Text class="text-xs font-semibold text-foreground">
                                    {item().name}
                                  </Text>
                                  <Badge
                                    label={tr(
                                      `settings.skills.agentImport.status.${item().status}`
                                    )}
                                    variant={statusBadgeVariant(item().status)}
                                  />
                                  <If
                                    when={
                                      item().status === 'conflict' &&
                                      (strategies()[item().name] ?? 'rename') === 'rename' &&
                                      Boolean(item().suggestedTargetName)
                                    }
                                  >
                                    <Badge
                                      label={`→ ${item().suggestedTargetName}`}
                                      variant="outline"
                                    />
                                  </If>
                                </View>
                                <If when={Boolean(item().description)}>
                                  <Text class="text-xs text-muted-foreground">
                                    {item().description}
                                  </Text>
                                </If>
                                <If when={Boolean(item().warning)}>
                                  <Text class="text-xs text-destructive">{item().warning}</Text>
                                </If>
                                <If
                                  when={
                                    item().status === 'conflict' &&
                                    Boolean(item().affectedAgentIds?.length)
                                  }
                                >
                                  <Text class="text-xs text-warning">
                                    {tr('settings.skills.agentImport.overwriteImpact', {
                                      agents: (item().affectedAgentIds ?? []).join(', ')
                                    })}
                                  </Text>
                                </If>
                              </View>
                            </View>
                          </View>

                          <If when={item().status === 'conflict'}>
                            <View class="pl-6">
                              <RadioGroup
                                axis="horizontal"
                                value={strategies()[item().name] ?? 'rename'}
                                options={[
                                  {
                                    value: 'rename',
                                    label: tr('settings.skills.agentImport.strategy.rename')
                                  },
                                  {
                                    value: 'skip',
                                    label: tr('settings.skills.agentImport.strategy.skip')
                                  },
                                  {
                                    value: 'overwrite',
                                    label: tr('settings.skills.agentImport.strategy.overwrite')
                                  }
                                ]}
                                onChange={(val) => updateStrategy(item().name, val)}
                              />
                            </View>
                          </If>
                        </View>
                      )}
                    </Each>
                  </View>
                </Scroll>
              </If>
            </View>
          </If>
        </If>

        <If when={errorText()}>
          {(err) => (
            <View class="flex-row items-center justify-between gap-2">
              <View class="flex-1">
                <InlineError message={err()} />
              </View>
              <Button
                variant="outline"
                size="sm"
                label={tr('common.retry')}
                onPress={handleRetryError}
              />
            </View>
          )}
        </If>
      </View>
    </Dialog>
  )
}
