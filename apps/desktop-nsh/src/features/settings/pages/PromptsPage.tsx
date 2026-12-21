import { signal, Text, View } from 'nsh'
import { coreStatus, createConfigClient } from '../../../api'
import { systemPromptSetting } from '../../../stores/modelCatalogStore'
import { Button, Dialog, Input, pushToast, TextArea } from '../../../ui'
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
}

export function PromptsPage() {
  const defaultPrompt = signal(systemPromptSetting())
  const templates = signal<PromptTemplateItem[]>([
    {
      id: 'concise-reviewer',
      name: 'Concise Code Reviewer',
      description: 'Focus on root causes, edge cases, and security boundaries.',
      content: 'Review changes concisely. Flag bugs, security issues, and missing edge cases first.'
    }
  ])
  const dialogOpen = signal(false)
  const draftName = signal('')
  const draftDesc = signal('')
  const draftContent = signal('')

  if (coreStatus().state === 'ready') {
    const cfg = createConfigClient()
    void cfg
      .getDefaultSystemPrompt()
      .then((text) => {
        if (typeof text === 'string') defaultPrompt.set(text)
      })
      .catch(() => {})
    void cfg
      .getCustomPrompts()
      .then((list) => {
        if (list.length > 0) {
          templates.set(
            list.map((p) => ({
              id: p.id,
              name: p.name,
              description: p.description ?? '',
              content: p.content ?? ''
            }))
          )
        }
      })
      .catch(() => {})
  }

  const saveDefaultPrompt = async () => {
    systemPromptSetting.set(defaultPrompt())
    if (coreStatus().state === 'ready') {
      await createConfigClient()
        .setDefaultSystemPrompt(defaultPrompt())
        .catch(() => {})
    }
    markSettingsDirty(false)
    pushToast({ title: 'Default system prompt saved', tone: 'success', durationMs: 2000 })
  }

  const addTemplate = async () => {
    const name = draftName().trim()
    const content = draftContent().trim()
    if (!name || !content) return
    const item: PromptTemplateItem = {
      id: `prompt-${Date.now()}`,
      name,
      description: draftDesc().trim(),
      content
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
    draftName.set('')
    draftDesc.set('')
    draftContent.set('')
    dialogOpen.set(false)
    pushToast({ title: `Added prompt "${name}"`, tone: 'success', durationMs: 2000 })
  }

  return (
    <SettingsPageShell
      title="Prompts & Templates"
      description="Manage the default system prompt and reusable slash-command prompt templates."
      action={
        <Button
          variant="primary"
          size="sm"
          icon="plus"
          label="New Template"
          onPress={() => dialogOpen.set(true)}
        />
      }
    >
      <SettingsSectionCard
        title="Default System Prompt"
        action={
          <Button
            variant="primary"
            size="sm"
            icon="save"
            label="Save Prompt"
            onPress={() => void saveDefaultPrompt()}
          />
        }
      >
        <TextArea
          value={defaultPrompt()}
          placeholder="You are DeepChat, a concise and thorough engineering assistant..."
          minHeight={110}
          onChange={(v) => {
            defaultPrompt.set(v)
            markSettingsDirty(true)
          }}
        />
      </SettingsSectionCard>

      <SettingsSectionCard title="Custom Prompt Templates">
        <Each of={templates()}>
          {(tpl) => (
            <View class="rounded-lg border border-border bg-background p-3 gap-1.5">
              <View class="flex-row items-center justify-between gap-2">
                <Text class="text-sm font-medium text-foreground">{tpl().name}</Text>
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
        title="New Prompt Template"
        onClose={() => dialogOpen.set(false)}
        footer={
          <>
            <Button variant="outline" label="Cancel" onPress={() => dialogOpen.set(false)} />
            <Button variant="primary" label="Create" onPress={() => void addTemplate()} />
          </>
        }
      >
        <View class="gap-3">
          <Input label="Name" value={draftName()} onChange={(v) => draftName.set(v)} />
          <Input label="Description" value={draftDesc()} onChange={(v) => draftDesc.set(v)} />
          <TextArea
            label="Prompt Body"
            value={draftContent()}
            minHeight={100}
            onChange={(v) => draftContent.set(v)}
          />
        </View>
      </Dialog>
    </SettingsPageShell>
  )
}
