import { effect, Image, Scroll, signal, Text, View } from 'nsh'
import { Button as BaseButton } from 'nsh/base'
import logoDark from '../../../../assets/logo-dark.png'
import { coreStatus, createConfigClient } from '../../../api'
import { availableModels } from '../../../stores/modelCatalogStore'
import { loadProjectsAndAgents, pickWorkspaceFolder } from '../../../stores/projectStore'
import {
  Badge,
  Button,
  ConfirmDialog,
  Input,
  pushToast,
  Select,
  Switch,
  TextArea,
  tr
} from '../../../ui'
import {
  markSettingsDirty,
  SettingsFieldRow,
  SettingsSectionCard
} from '../components/SettingsPrimitives'

interface DeepChatAgentListItem {
  id: string
  name: string
  description: string
  enabled: boolean
  protected: boolean
}

interface ModelSelectionValue {
  providerId: string
  modelId: string
}

function encodeModelSel(sel?: ModelSelectionValue | null): string {
  if (!sel?.providerId || !sel?.modelId) return '__none__'
  return `${sel.providerId}::${sel.modelId}`
}

function decodeModelSel(val: string | null): ModelSelectionValue | null {
  if (!val || val === '__none__') return null
  const idx = val.indexOf('::')
  if (idx <= 0) return null
  const providerId = val.slice(0, idx)
  const modelId = val.slice(idx + 2)
  return providerId && modelId ? { providerId, modelId } : null
}

/**
 * Master-detail DeepChat Agent editor matching `DeepChatAgentsSettings.vue`:
 * left list of built-in & custom DeepChat agents, right full configuration form
 * persisted via `configClient.createDeepChatAgent / updateDeepChatAgent / deleteDeepChatAgent`.
 */
export function DeepChatAgentsPage() {
  const agents = signal<DeepChatAgentListItem[]>([
    { id: 'deepchat', name: 'DeepChat', description: '', enabled: true, protected: true }
  ])
  const selectedId = signal<string | null>('deepchat')
  const isCreating = signal(false)
  const loadingConfig = signal(false)
  const saving = signal(false)
  const deleteConfirmOpen = signal(false)

  // Editable form state
  const formName = signal('DeepChat')
  const formDescription = signal('')
  const formEnabled = signal(true)
  const formProtected = signal(true)
  const formDefaultModel = signal('__none__')
  const formAssistantModel = signal('__none__')
  const formJudgmentModel = signal('__none__')
  const formVisionModel = signal('__none__')
  const formImageModel = signal('__none__')
  const formDefaultProjectPath = signal('')
  const formSystemPrompt = signal('')
  const formPermissionMode = signal<'full_access' | 'default'>('full_access')
  const formSubagentEnabled = signal(false)
  const formProactiveCollab = signal(false)
  const formAutoCompaction = signal(true)
  const formMemoryEnabled = signal(false)
  const formPersonaEvolution = signal(false)

  const modelOptions = () => {
    const list = [
      { value: '__none__', title: tr('settings.acp.none') },
      ...availableModels().map((m) => ({
        value: `${m.providerId}::${m.id}`,
        title: `${m.name} (${m.providerId})`
      }))
    ]
    const known = new Set(list.map((i) => i.value))
    for (const current of [
      formDefaultModel(),
      formAssistantModel(),
      formJudgmentModel(),
      formVisionModel(),
      formImageModel()
    ]) {
      if (current && current !== '__none__' && !known.has(current)) {
        const decoded = decodeModelSel(current)
        if (decoded) {
          known.add(current)
          list.push({ value: current, title: `${decoded.modelId} (${decoded.providerId})` })
        }
      }
    }
    return list
  }

  const loadAgentIntoForm = async (agent: DeepChatAgentListItem) => {
    isCreating.set(false)
    selectedId.set(agent.id)
    formName.set(agent.name)
    formDescription.set(agent.description)
    formEnabled.set(agent.enabled)
    formProtected.set(agent.protected)
    markSettingsDirty(false)

    if (coreStatus().state !== 'ready') return
    loadingConfig.set(true)
    try {
      const cfg = await createConfigClient().resolveDeepChatAgentConfig(agent.id)
      if (selectedId() !== agent.id || isCreating()) return
      formDefaultModel.set(encodeModelSel(cfg?.defaultModelPreset))
      formAssistantModel.set(encodeModelSel(cfg?.assistantModel))
      formJudgmentModel.set(encodeModelSel(cfg?.judgmentModel))
      formVisionModel.set(encodeModelSel(cfg?.visionModel))
      formImageModel.set(encodeModelSel(cfg?.imageGenerationModel))
      formDefaultProjectPath.set(cfg?.defaultProjectPath ?? '')
      formSystemPrompt.set(cfg?.systemPrompt ?? '')
      formPermissionMode.set(cfg?.permissionMode === 'default' ? 'default' : 'full_access')
      formSubagentEnabled.set(Boolean(cfg?.subagentEnabled))
      formProactiveCollab.set(cfg?.defaultOrchestrationPolicy === 'proactive')
      formAutoCompaction.set(cfg?.autoCompactionEnabled !== false)
      formMemoryEnabled.set(Boolean(cfg?.memoryEnabled))
      formPersonaEvolution.set(Boolean(cfg?.personaEvolutionEnabled))
    } catch (error) {
      console.warn('[DeepChatAgentsPage] resolveDeepChatAgentConfig failed:', error)
    } finally {
      loadingConfig.set(false)
    }
  }

  const refreshAgents = async (preferredId?: string | null) => {
    if (coreStatus().state !== 'ready') return
    try {
      const raw = await createConfigClient().listAgents({ agentType: 'deepchat' })
      const mapped: DeepChatAgentListItem[] = raw
        .filter((a) => (a.agentType ?? a.type) === 'deepchat')
        .map((a) => ({
          id: a.id,
          name: a.name || a.id,
          description: a.description ?? '',
          enabled: a.enabled !== false,
          protected: Boolean(a.protected || a.id === 'deepchat')
        }))
      if (mapped.length > 0) {
        agents.set(mapped)
        const target = mapped.find((a) => a.id === (preferredId ?? selectedId())) ?? mapped[0]
        if (target) {
          void loadAgentIntoForm(target)
        }
      }
    } catch (error) {
      console.warn('[DeepChatAgentsPage] listAgents failed:', error)
    }
  }

  effect(() => {
    if (coreStatus().state === 'ready') {
      void refreshAgents()
    }
  })

  const startCreateNew = () => {
    isCreating.set(true)
    selectedId.set(null)
    formName.set('')
    formDescription.set('')
    formEnabled.set(true)
    formProtected.set(false)
    formDefaultModel.set('__none__')
    formAssistantModel.set('__none__')
    formJudgmentModel.set('__none__')
    formVisionModel.set('__none__')
    formImageModel.set('__none__')
    formDefaultProjectPath.set('')
    formSystemPrompt.set('')
    formPermissionMode.set('full_access')
    formSubagentEnabled.set(false)
    formProactiveCollab.set(false)
    formAutoCompaction.set(true)
    formMemoryEnabled.set(false)
    formPersonaEvolution.set(false)
    markSettingsDirty(true)
  }

  const handleReset = () => {
    const curId = selectedId()
    const current = agents().find((a) => a.id === curId) ?? agents()[0]
    if (current) {
      void loadAgentIntoForm(current)
    }
  }

  const handleSave = async () => {
    const trimmedName = formName().trim()
    if (!trimmedName) return
    saving.set(true)
    try {
      const configPayload = {
        defaultModelPreset: decodeModelSel(formDefaultModel()),
        assistantModel: decodeModelSel(formAssistantModel()),
        judgmentModel: decodeModelSel(formJudgmentModel()),
        visionModel: decodeModelSel(formVisionModel()),
        imageGenerationModel: decodeModelSel(formImageModel()),
        defaultProjectPath: formDefaultProjectPath().trim() || null,
        systemPrompt: formSystemPrompt(),
        permissionMode: formPermissionMode(),
        subagentEnabled: formSubagentEnabled(),
        defaultOrchestrationPolicy: (formSubagentEnabled() && formProactiveCollab()
          ? 'proactive'
          : 'explicit') as 'proactive' | 'explicit',
        autoCompactionEnabled: formAutoCompaction(),
        memoryEnabled: formMemoryEnabled(),
        personaEvolutionEnabled: formPersonaEvolution()
      }

      if (coreStatus().state === 'ready') {
        const cfg = createConfigClient()
        if (isCreating() || !selectedId()) {
          const created = await cfg.createDeepChatAgent({
            name: trimmedName,
            description: formDescription().trim(),
            enabled: formEnabled(),
            config: configPayload
          })
          await refreshAgents(created.id)
        } else {
          const id = selectedId()!
          await cfg.updateDeepChatAgent(id, {
            name: trimmedName,
            description: formDescription().trim(),
            enabled: formEnabled(),
            config: configPayload
          })
          await refreshAgents(id)
        }
        void loadProjectsAndAgents()
      }
      markSettingsDirty(false)
      pushToast({
        title: tr('settings.deepchatAgents.saveFeedback.saved'),
        tone: 'success',
        durationMs: 1800
      })
    } catch (error) {
      pushToast({
        title: tr('settings.deepchatAgents.saveFeedback.saveFailed'),
        description: error instanceof Error ? error.message : String(error),
        tone: 'error'
      })
    } finally {
      saving.set(false)
    }
  }

  const handleDeleteConfirm = async () => {
    const id = selectedId()
    deleteConfirmOpen.set(false)
    if (!id || formProtected()) return
    try {
      if (coreStatus().state === 'ready') {
        await createConfigClient().deleteDeepChatAgent(id)
        void loadProjectsAndAgents()
      }
      agents.update((list) => list.filter((a) => a.id !== id))
      const next = agents()[0]
      if (next) void loadAgentIntoForm(next)
      markSettingsDirty(false)
    } catch (error) {
      pushToast({
        title: tr('common.error.operationFailed'),
        description: error instanceof Error ? error.message : String(error),
        tone: 'error'
      })
    }
  }

  return (
    <View testID="settings-deepchat-agents-page" class="flex-1 flex-row bg-background">
      <View class="w-64 border-r border-border bg-sidebar/40">
        <View class="px-4 py-3.5 border-b border-border flex-row items-center justify-between gap-2">
          <View class="flex-1 min-w-0">
            <Text class="text-sm font-semibold text-foreground truncate">
              {tr('settings.deepchatAgents.title')}
            </Text>
          </View>
          <Button
            testID="deepchat-agent-add-button"
            variant="primary"
            size="sm"
            icon="plus"
            label={tr('common.add')}
            disabled={saving()}
            onPress={startCreateNew}
          />
        </View>

        <Scroll class="flex-1">
          <View class="p-3 gap-2">
            <Each of={agents()}>
              {(item) => {
                const isSelected = () => !isCreating() && selectedId() === item().id
                return (
                  <BaseButton
                    testID={`deepchat-agent-row-${item().id}`}
                    onPress={() => void loadAgentIntoForm(item())}
                    class={
                      isSelected()
                        ? 'w-full flex-row items-center gap-3 p-3 rounded-xl border border-primary bg-accent/40'
                        : 'w-full flex-row items-center gap-3 p-3 rounded-xl border border-border bg-card hover:bg-accent/25'
                    }
                  >
                    <View class="h-9 w-9 rounded-lg border border-border bg-muted items-center justify-center shrink-0">
                      <If when={item().id === 'deepchat'}>
                        <Image
                          src={logoDark}
                          style={{ width: 22, height: 22 }}
                          class="rounded-sm"
                        />
                      </If>
                      <If when={item().id !== 'deepchat'}>
                        <Text class="text-xs font-semibold text-foreground">
                          {item().name.slice(0, 2).toUpperCase()}
                        </Text>
                      </If>
                    </View>
                    <View class="flex-1 min-w-0 gap-0.5">
                      <View class="flex-row items-center gap-1.5">
                        <Text class="text-sm font-medium text-foreground truncate">
                          {item().name}
                        </Text>
                        <If when={item().protected}>
                          <Badge
                            label={tr('settings.deepchatAgents.builtIn')}
                            variant="secondary"
                          />
                        </If>
                      </View>
                      <Text class="text-xs text-muted-foreground">
                        {item().enabled ? tr('common.enabled') : tr('common.disabled')}
                      </Text>
                    </View>
                  </BaseButton>
                )
              }}
            </Each>
          </View>
        </Scroll>
      </View>

      <View class="flex-1 bg-background">
        <View class="px-6 py-4 border-b border-border flex-row items-center justify-between gap-4 bg-background">
          <View class="flex-row items-center gap-3 flex-1 min-w-0">
            <View class="h-11 w-11 rounded-xl border border-border bg-muted items-center justify-center shrink-0">
              <If when={selectedId() === 'deepchat' && !isCreating()}>
                <Image src={logoDark} style={{ width: 26, height: 26 }} class="rounded-md" />
              </If>
              <If when={selectedId() !== 'deepchat' || isCreating()}>
                <Text class="text-sm font-semibold text-foreground">
                  {(formName().trim() || 'AG').slice(0, 2).toUpperCase()}
                </Text>
              </If>
            </View>
            <View class="flex-1 min-w-0">
              <Text class="text-base font-semibold text-foreground truncate">
                {isCreating()
                  ? tr('settings.deepchatAgents.createTitle')
                  : tr('settings.deepchatAgents.editTitle')}
              </Text>
              <Text class="text-xs text-muted-foreground truncate">
                {formName().trim() || tr('settings.deepchatAgents.unnamed')}
              </Text>
            </View>
          </View>

          <View class="flex-row items-center gap-2 shrink-0">
            <Button
              variant="outline"
              size="sm"
              label={tr('common.reset')}
              disabled={saving()}
              onPress={handleReset}
            />
            <If when={!isCreating() && Boolean(selectedId()) && !formProtected()}>
              <Button
                testID="deepchat-agent-delete-button"
                variant="destructive"
                size="sm"
                icon="trash-2"
                label={tr('common.delete')}
                disabled={saving()}
                onPress={() => deleteConfirmOpen.set(true)}
              />
            </If>
            <Button
              testID="deepchat-agent-save-button"
              variant="primary"
              size="sm"
              icon="save"
              label={tr('common.save')}
              loading={saving()}
              disabled={!formName().trim() || loadingConfig()}
              onPress={() => void handleSave()}
            />
          </View>
        </View>

        <Scroll class="flex-1">
          <View class="p-6 gap-4 max-w-3xl">
            <SettingsSectionCard title={tr('settings.deepchatAgents.name')}>
              <Input
                testID="deepchat-agent-name-input"
                label={tr('settings.deepchatAgents.name')}
                value={formName()}
                placeholder={tr('settings.deepchatAgents.namePlaceholder')}
                onChange={(v) => {
                  formName.set(v)
                  markSettingsDirty(true)
                }}
              />
              <SettingsFieldRow
                label={tr('settings.deepchatAgents.enabledLabel')}
                description={formEnabled() ? tr('common.enabled') : tr('common.disabled')}
                control={
                  <Switch
                    checked={formEnabled()}
                    disabled={formProtected()}
                    onChange={(v) => {
                      formEnabled.set(v)
                      markSettingsDirty(true)
                    }}
                  />
                }
              />
              <TextArea
                testID="deepchat-agent-description-input"
                label={tr('settings.deepchatAgents.descriptionLabel')}
                value={formDescription()}
                placeholder={tr('settings.deepchatAgents.descriptionPlaceholder')}
                minHeight={72}
                onChange={(v) => {
                  formDescription.set(v)
                  markSettingsDirty(true)
                }}
              />
            </SettingsSectionCard>

            <SettingsSectionCard title={tr('settings.deepchatAgents.modelsTitle')}>
              <SettingsFieldRow
                label={tr('settings.deepchatAgents.chatModel')}
                control={
                  <View class="w-64">
                    <Select
                      testID="deepchat-agent-default-model-select"
                      value={formDefaultModel()}
                      items={modelOptions()}
                      onChange={(v) => {
                        formDefaultModel.set(v ?? '__none__')
                        markSettingsDirty(true)
                      }}
                    />
                  </View>
                }
              />
              <SettingsFieldRow
                label={tr('settings.deepchatAgents.assistantModel')}
                control={
                  <View class="w-64">
                    <Select
                      value={formAssistantModel()}
                      items={modelOptions()}
                      onChange={(v) => {
                        formAssistantModel.set(v ?? '__none__')
                        markSettingsDirty(true)
                      }}
                    />
                  </View>
                }
              />
              <SettingsFieldRow
                label={tr('settings.deepchatAgents.judgmentModel')}
                description={tr('settings.deepchatAgents.judgmentModelDesc')}
                control={
                  <View class="w-64">
                    <Select
                      value={formJudgmentModel()}
                      items={modelOptions()}
                      onChange={(v) => {
                        formJudgmentModel.set(v ?? '__none__')
                        markSettingsDirty(true)
                      }}
                    />
                  </View>
                }
              />
              <SettingsFieldRow
                label={tr('settings.deepchatAgents.visionModel')}
                control={
                  <View class="w-64">
                    <Select
                      value={formVisionModel()}
                      items={modelOptions()}
                      onChange={(v) => {
                        formVisionModel.set(v ?? '__none__')
                        markSettingsDirty(true)
                      }}
                    />
                  </View>
                }
              />
              <SettingsFieldRow
                label={tr('settings.deepchatAgents.imageGenerationModel')}
                control={
                  <View class="w-64">
                    <Select
                      value={formImageModel()}
                      items={modelOptions()}
                      onChange={(v) => {
                        formImageModel.set(v ?? '__none__')
                        markSettingsDirty(true)
                      }}
                    />
                  </View>
                }
              />
            </SettingsSectionCard>

            <SettingsSectionCard title={tr('settings.deepchatAgents.systemPrompt')}>
              <View class="flex-row items-end gap-2">
                <View class="flex-1">
                  <Input
                    label={tr('settings.deepchatAgents.defaultProjectPath')}
                    value={formDefaultProjectPath()}
                    placeholder={tr('settings.deepchatAgents.defaultProjectPathPlaceholder')}
                    onChange={(v) => {
                      formDefaultProjectPath.set(v)
                      markSettingsDirty(true)
                    }}
                  />
                </View>
                <Button
                  variant="outline"
                  size="md"
                  icon="folder-open"
                  label={tr('common.project.openFolder')}
                  onPress={() => {
                    void pickWorkspaceFolder().then((picked) => {
                      if (picked) {
                        formDefaultProjectPath.set(picked)
                        markSettingsDirty(true)
                      }
                    })
                  }}
                />
              </View>

              <TextArea
                label={tr('settings.deepchatAgents.systemPrompt')}
                value={formSystemPrompt()}
                placeholder={tr('settings.deepchatAgents.systemPromptPlaceholder')}
                minHeight={110}
                onChange={(v) => {
                  formSystemPrompt.set(v)
                  markSettingsDirty(true)
                }}
              />

              <SettingsFieldRow
                label={tr('settings.deepchatAgents.permissionMode')}
                control={
                  <View class="w-48">
                    <Select
                      value={formPermissionMode()}
                      items={[
                        {
                          value: 'full_access',
                          title: tr('settings.deepchatAgents.permissionFullAccess')
                        },
                        {
                          value: 'default',
                          title: tr('settings.deepchatAgents.permissionDefault')
                        }
                      ]}
                      onChange={(v) => {
                        formPermissionMode.set(v === 'default' ? 'default' : 'full_access')
                        markSettingsDirty(true)
                      }}
                    />
                  </View>
                }
              />
            </SettingsSectionCard>

            <SettingsSectionCard
              title={tr('settings.deepchatAgents.subagentsTitle')}
              description={tr('settings.deepchatAgents.subagentsDescription')}
            >
              <SettingsFieldRow
                label={tr('settings.deepchatAgents.subagentsEnabled')}
                control={
                  <Switch
                    checked={formSubagentEnabled()}
                    onChange={(v) => {
                      formSubagentEnabled.set(v)
                      markSettingsDirty(true)
                    }}
                  />
                }
              />
              <If when={formSubagentEnabled()}>
                <SettingsFieldRow
                  label={tr('settings.deepchatAgents.defaultProactiveCollaboration')}
                  description={tr(
                    'settings.deepchatAgents.defaultProactiveCollaborationDescription'
                  )}
                  control={
                    <Switch
                      checked={formProactiveCollab()}
                      onChange={(v) => {
                        formProactiveCollab.set(v)
                        markSettingsDirty(true)
                      }}
                    />
                  }
                />
              </If>
            </SettingsSectionCard>

            <SettingsSectionCard
              title={`${tr('settings.deepchatAgents.compactionTitle')} / ${tr('settings.deepchatAgents.memoryTitle')}`}
            >
              <SettingsFieldRow
                label={tr('settings.deepchatAgents.compactionEnabled')}
                description={tr('settings.deepchatAgents.compactionDescription')}
                control={
                  <Switch
                    checked={formAutoCompaction()}
                    onChange={(v) => {
                      formAutoCompaction.set(v)
                      markSettingsDirty(true)
                    }}
                  />
                }
              />
              <SettingsFieldRow
                label={tr('settings.deepchatAgents.memoryEnabled')}
                description={tr('settings.deepchatAgents.memoryDescription')}
                control={
                  <Switch
                    checked={formMemoryEnabled()}
                    onChange={(v) => {
                      formMemoryEnabled.set(v)
                      markSettingsDirty(true)
                    }}
                  />
                }
              />
              <SettingsFieldRow
                label={tr('settings.deepchatAgents.personaEvolutionTitle')}
                description={tr('settings.deepchatAgents.personaEvolutionDescription')}
                control={
                  <Switch
                    checked={formPersonaEvolution()}
                    onChange={(v) => {
                      formPersonaEvolution.set(v)
                      markSettingsDirty(true)
                    }}
                  />
                }
              />
            </SettingsSectionCard>
          </View>
        </Scroll>
      </View>

      <ConfirmDialog
        open={deleteConfirmOpen()}
        title={tr('common.delete')}
        description={tr('settings.deepchatAgents.deleteConfirm', { name: formName() })}
        confirmLabel={tr('common.delete')}
        cancelLabel={tr('common.cancel')}
        destructive
        onConfirm={() => void handleDeleteConfirm()}
        onCancel={() => deleteConfirmOpen.set(false)}
      />
    </View>
  )
}
