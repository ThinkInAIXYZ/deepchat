import { effect, signal, Text, View } from 'nsh'
import { coreStatus, createConfigClient } from '../../../api'
import { systemPromptSetting } from '../../../stores/modelCatalogStore'
import { Button, Dialog, Input, pushToast, Switch, TextArea, tr } from '../../../ui'
import {
  markSettingsDirty,
  SettingsPageShell,
  SettingsSectionCard
} from '../components/SettingsPrimitives'

interface PromptTemplateItem {
  id: string
  name: string
  description: string
  content: string
  enabled: boolean
}

export function PromptsPage() {
  const defaultPrompt = signal(systemPromptSetting())
  const templates = signal<PromptTemplateItem[]>([])
  const dialogOpen = signal(false)
  const editingId = signal<string | null>(null)
  const draftName = signal('')
  const draftDesc = signal('')
  const draftContent = signal('')
  let hydrated = false

  const refresh = async () => {
    if (coreStatus().state !== 'ready') return
    const cfg = createConfigClient()
    const [sysText, customList] = await Promise.all([
      cfg.getDefaultSystemPrompt().catch(() => null),
      cfg.getCustomPrompts().catch(() => [])
    ])
    if (typeof sysText === 'string') defaultPrompt.set(sysText)
    templates.set(
      customList.map((p) => ({
        id: p.id,
        name: p.name,
        description: p.description ?? '',
        content: p.content ?? '',
        enabled: p.enabled !== false
      }))
    )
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

  const openCreate = () => {
    editingId.set(null)
    draftName.set('')
    draftDesc.set('')
    draftContent.set('')
    dialogOpen.set(true)
  }

  const openEdit = (item: PromptTemplateItem) => {
    editingId.set(item.id)
    draftName.set(item.name)
    draftDesc.set(item.description)
    draftContent.set(item.content)
    dialogOpen.set(true)
  }

  const saveDefaultPrompt = async () => {
    systemPromptSetting.set(defaultPrompt())
    if (coreStatus().state === 'ready') {
      await createConfigClient()
        .setDefaultSystemPrompt(defaultPrompt())
        .catch(() => {})
    }
    markSettingsDirty(false)
    pushToast({ title: tr('common.save'), tone: 'success', durationMs: 1800 })
  }

  const saveTemplate = async () => {
    const name = draftName().trim()
    const content = draftContent().trim()
    if (!name || !content) return
    const desc = draftDesc().trim()
    const currentEditId = editingId()

    if (currentEditId) {
      templates.update((list) =>
        list.map((p) => (p.id === currentEditId ? { ...p, name, description: desc, content } : p))
      )
      if (coreStatus().state === 'ready') {
        await createConfigClient()
          .updateCustomPrompt(currentEditId, { name, description: desc, content })
          .catch(() => {})
      }
    } else {
      const item: PromptTemplateItem = {
        id: `prompt-${Date.now()}`,
        name,
        description: desc,
        content,
        enabled: true
      }
      templates.update((list) => [...list, item])
      if (coreStatus().state === 'ready') {
        await createConfigClient()
          .addCustomPrompt({
            id: item.id,
            name: item.name,
            description: item.description,
            content: item.content,
            enabled: true
          })
          .catch(() => {})
      }
    }

    dialogOpen.set(false)
    pushToast({ title: tr('common.save'), description: name, tone: 'success', durationMs: 2000 })
  }

  return (
    <SettingsPageShell
      title={tr('promptSetting.title')}
      action={
        <Button
          variant="primary"
          size="sm"
          icon="plus"
          label={tr('promptSetting.addTitle')}
          onPress={openCreate}
        />
      }
    >
      <SettingsSectionCard
        title={tr('settings.model.systemPrompt.label')}
        description={tr('settings.model.systemPrompt.description')}
        action={
          <View class="flex-row items-center gap-1.5">
            <Button
              variant="outline"
              size="sm"
              icon="refresh-cw"
              label={tr('settings.display.fontReset')}
              onPress={() => {
                if (coreStatus().state === 'ready') {
                  void createConfigClient()
                    .resetToDefaultPrompt()
                    .then(() => refresh())
                }
              }}
            />
            <Button
              variant="primary"
              size="sm"
              icon="save"
              label={tr('common.save')}
              onPress={() => void saveDefaultPrompt()}
            />
          </View>
        }
      >
        <TextArea
          value={defaultPrompt()}
          placeholder={tr('settings.model.systemPrompt.placeholder')}
          minHeight={110}
          onChange={(v) => {
            defaultPrompt.set(v)
            markSettingsDirty(true)
          }}
        />
      </SettingsSectionCard>

      <SettingsSectionCard title={`${tr('promptSetting.title')} (${templates().length})`}>
        <If when={templates().length === 0}>
          <Text class="text-xs text-muted-foreground">{tr('promptSetting.noPrompt')}</Text>
        </If>
        <Each of={templates()}>
          {(tpl) => (
            <View class="rounded-lg border border-border bg-background p-3 gap-1.5">
              <View class="flex-row items-center justify-between gap-2">
                <Text class="text-sm font-medium text-foreground flex-1 truncate">
                  {tpl().name}
                </Text>
                <View class="flex-row items-center gap-1.5 shrink-0">
                  <Switch
                    checked={tpl().enabled}
                    onChange={(enabled) => {
                      templates.update((list) =>
                        list.map((p) => (p.id === tpl().id ? { ...p, enabled } : p))
                      )
                      if (coreStatus().state === 'ready') {
                        void createConfigClient()
                          .updateCustomPrompt(tpl().id, { enabled })
                          .catch(() => {})
                      }
                    }}
                  />
                  <Button
                    variant="ghost"
                    size="icon"
                    icon="edit-3"
                    accessibilityLabel={tr('promptSetting.editTitle')}
                    onPress={() => openEdit(tpl())}
                  />
                  <Button
                    variant="ghost"
                    size="icon"
                    icon="trash-2"
                    accessibilityLabel={`Delete ${tpl().name}`}
                    onPress={() => {
                      templates.update((list) => list.filter((p) => p.id !== tpl().id))
                      if (coreStatus().state === 'ready') {
                        void createConfigClient()
                          .deleteCustomPrompt(tpl().id)
                          .catch(() => {})
                      }
                    }}
                  />
                </View>
              </View>
              <If when={Boolean(tpl().description)}>
                <Text class="text-xs text-muted-foreground">{tpl().description}</Text>
              </If>
              <Text class="text-xs font-mono text-foreground">{tpl().content}</Text>
            </View>
          )}
        </Each>
      </SettingsSectionCard>

      <Dialog
        open={dialogOpen()}
        title={editingId() ? tr('promptSetting.editTitle') : tr('promptSetting.addTitle')}
        description={
          editingId() ? tr('promptSetting.editDescription') : tr('promptSetting.addDescription')
        }
        onClose={() => dialogOpen.set(false)}
        footer={
          <>
            <Button
              variant="outline"
              label={tr('common.cancel')}
              onPress={() => dialogOpen.set(false)}
            />
            <Button
              variant="primary"
              label={tr('common.save')}
              onPress={() => void saveTemplate()}
            />
          </>
        }
      >
        <View class="gap-3">
          <Input
            label={tr('promptSetting.name')}
            value={draftName()}
            placeholder={tr('promptSetting.namePlaceholder')}
            onChange={(v) => draftName.set(v)}
          />
          <Input
            label={tr('promptSetting.description')}
            value={draftDesc()}
            placeholder={tr('promptSetting.descriptionPlaceholder')}
            onChange={(v) => draftDesc.set(v)}
          />
          <TextArea
            label={tr('promptSetting.promptContent')}
            value={draftContent()}
            placeholder={tr('promptSetting.contentPlaceholder')}
            minHeight={110}
            onChange={(v) => draftContent.set(v)}
          />
        </View>
      </Dialog>
    </SettingsPageShell>
  )
}
