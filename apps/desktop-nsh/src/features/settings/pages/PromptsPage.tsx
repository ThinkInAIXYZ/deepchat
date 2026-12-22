import { readFile, writeFile } from 'fs/promises'
import { effect, signal, Text, View } from 'nsh'
import type { Prompt } from '@shared/types/prompt'
import {
  coreStatus,
  createConfigClient,
  offlinePreviewMode,
  showNativeOpenDialog,
  showNativeSaveDialog
} from '../../../api'
import { systemPromptSetting } from '../../../stores/modelCatalogStore'
import {
  Badge,
  Button,
  Checkbox,
  ConfirmDialog,
  Dialog,
  InlineError,
  Input,
  pushToast,
  Switch,
  TextArea,
  tr
} from '../../../ui'
import {
  markSettingsDirty,
  SettingsPageShell,
  SettingsSectionCard
} from '../components/SettingsPrimitives'

const MAX_PROMPT_IMPORT_BYTES = 5 * 1024 * 1024
const MAX_PROMPT_IMPORT_COUNT = 1000

interface PromptTemplateItem extends Prompt {
  content: string
  enabled: boolean
}

function toTemplateItem(p: Prompt): PromptTemplateItem {
  return {
    ...p,
    description: p.description ?? '',
    content: p.content ?? '',
    enabled: p.enabled !== false
  }
}

function normalizeImportedPrompt(raw: unknown, now: number, index: number): PromptTemplateItem {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) {
    throw new TypeError(`Prompt entry #${index + 1} must be an object.`)
  }
  const rec = raw as Record<string, unknown>
  const name = typeof rec.name === 'string' ? rec.name.trim() : ''
  if (!name) {
    throw new TypeError(`Prompt entry #${index + 1} is missing a valid name.`)
  }
  const content = typeof rec.content === 'string' ? rec.content : ''
  const id = typeof rec.id === 'string' && rec.id.trim() ? rec.id.trim() : `prompt-${now}-${index}`

  const normalized: PromptTemplateItem = {
    id,
    name,
    description: typeof rec.description === 'string' ? rec.description : '',
    content,
    enabled: typeof rec.enabled === 'boolean' ? rec.enabled : true,
    source: 'imported',
    createdAt:
      typeof rec.createdAt === 'number' && Number.isInteger(rec.createdAt) ? rec.createdAt : now,
    updatedAt: now
  }

  if (Array.isArray(rec.parameters)) {
    normalized.parameters = rec.parameters
      .filter((param): param is Record<string, unknown> =>
        Boolean(param && typeof param === 'object')
      )
      .map((param) => ({
        name: String(param.name ?? ''),
        description: String(param.description ?? ''),
        required: Boolean(param.required)
      }))
      .filter((param) => param.name.trim().length > 0)
  }

  if (Array.isArray(rec.files)) {
    normalized.files = rec.files as Prompt['files']
  }

  if (Array.isArray(rec.messages)) {
    normalized.messages = rec.messages as Prompt['messages']
  }

  return normalized
}

export function PromptsPage() {
  const defaultPrompt = signal(systemPromptSetting())
  const persistedDefaultPrompt = signal(systemPromptSetting())
  const savingDefault = signal(false)
  const defaultPromptError = signal<string | null>(null)

  const templates = signal<PromptTemplateItem[]>([])
  const selectedIds = signal<string[]>([])
  const loadError = signal<string | null>(null)
  const busyPromptId = signal<string | null>(null)
  const batchBusy = signal(false)

  const dialogOpen = signal(false)
  const editingId = signal<string | null>(null)
  const draftName = signal('')
  const draftDesc = signal('')
  const draftContent = signal('')
  const savingTemplate = signal(false)
  const dialogError = signal<string | null>(null)

  const pendingDeletePrompt = signal<PromptTemplateItem | null>(null)
  const deletingPrompt = signal(false)
  let hydrated = false

  const refresh = async () => {
    if (coreStatus().state !== 'ready') return
    try {
      const cfg = createConfigClient()
      const [sysText, customList] = await Promise.all([
        cfg.getDefaultSystemPrompt(),
        cfg.getCustomPrompts()
      ])
      if (typeof sysText === 'string') {
        defaultPrompt.set(sysText)
        persistedDefaultPrompt.set(sysText)
        systemPromptSetting.set(sysText)
        markSettingsDirty(false)
      }
      const mapped = customList.map(toTemplateItem)
      templates.set(mapped)
      const validIds = new Set(mapped.map((p) => p.id))
      selectedIds.update((list) => list.filter((id) => validIds.has(id)))
      loadError.set(null)
    } catch (error) {
      loadError.set(error instanceof Error ? error.message : tr('common.error.requestFailed'))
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

  const openCreate = () => {
    editingId.set(null)
    draftName.set('')
    draftDesc.set('')
    draftContent.set('')
    dialogError.set(null)
    dialogOpen.set(true)
  }

  const openEdit = (item: PromptTemplateItem) => {
    editingId.set(item.id)
    draftName.set(item.name)
    draftDesc.set(item.description)
    draftContent.set(item.content)
    dialogError.set(null)
    dialogOpen.set(true)
  }

  const saveDefaultPrompt = async () => {
    if (savingDefault()) return
    const nextValue = defaultPrompt()
    savingDefault.set(true)
    defaultPromptError.set(null)
    try {
      if (coreStatus().state === 'ready') {
        await createConfigClient().setDefaultSystemPrompt(nextValue)
      } else if (!offlinePreviewMode()) {
        throw new Error('Core runtime is unavailable. Reconnect Core before saving.')
      }
      systemPromptSetting.set(nextValue)
      persistedDefaultPrompt.set(nextValue)
      markSettingsDirty(false)
      pushToast({ title: tr('common.saved'), tone: 'success', durationMs: 1800 })
    } catch (error) {
      const msg = error instanceof Error ? error.message : tr('common.error.operationFailed')
      defaultPromptError.set(msg)
      // Preserve dirty flag and editable value so user can retry
      markSettingsDirty(nextValue !== persistedDefaultPrompt())
      pushToast({
        title: tr('common.error.operationFailed'),
        description: msg,
        tone: 'error'
      })
    } finally {
      savingDefault.set(false)
    }
  }

  const resetDefaultPrompt = async () => {
    if (savingDefault()) return
    if (coreStatus().state !== 'ready') {
      pushToast({
        title: tr('common.error.operationFailed'),
        description: 'Core runtime is unavailable.',
        tone: 'error'
      })
      return
    }
    savingDefault.set(true)
    defaultPromptError.set(null)
    try {
      await createConfigClient().resetToDefaultPrompt()
      await refresh()
      pushToast({ title: tr('common.saved'), tone: 'success', durationMs: 1800 })
    } catch (error) {
      const msg = error instanceof Error ? error.message : tr('common.error.operationFailed')
      defaultPromptError.set(msg)
      pushToast({
        title: tr('common.error.operationFailed'),
        description: msg,
        tone: 'error'
      })
    } finally {
      savingDefault.set(false)
    }
  }

  const saveTemplate = async () => {
    if (savingTemplate()) return
    const name = draftName().trim()
    const content = draftContent().trim()
    if (!name || !content) {
      dialogError.set('Name and prompt content are required.')
      return
    }
    const desc = draftDesc().trim()
    const currentEditId = editingId()
    const now = Date.now()

    savingTemplate.set(true)
    dialogError.set(null)
    try {
      if (coreStatus().state === 'ready') {
        const cfg = createConfigClient()
        if (currentEditId) {
          await cfg.updateCustomPrompt(currentEditId, {
            name,
            description: desc,
            content,
            updatedAt: now
          })
        } else {
          await cfg.addCustomPrompt({
            id: `prompt-${now}`,
            name,
            description: desc,
            content,
            enabled: true,
            source: 'local',
            createdAt: now,
            updatedAt: now
          })
        }
        await refresh()
      } else if (offlinePreviewMode()) {
        if (currentEditId) {
          templates.update((list) =>
            list.map((p) =>
              p.id === currentEditId
                ? { ...p, name, description: desc, content, updatedAt: now }
                : p
            )
          )
        } else {
          const created: PromptTemplateItem = {
            id: `prompt-${now}`,
            name,
            description: desc,
            content,
            enabled: true,
            source: 'local',
            createdAt: now,
            updatedAt: now
          }
          templates.update((list) => [...list, created])
        }
      } else {
        throw new Error('Core runtime is unavailable. Reconnect Core before saving.')
      }

      // I12: Close dialog and report success ONLY after confirmed persistence
      dialogOpen.set(false)
      editingId.set(null)
      pushToast({ title: tr('common.saved'), description: name, tone: 'success', durationMs: 2000 })
    } catch (error) {
      const msg = error instanceof Error ? error.message : tr('common.error.operationFailed')
      dialogError.set(msg)
      pushToast({
        title: tr('common.error.operationFailed'),
        description: msg,
        tone: 'error'
      })
    } finally {
      savingTemplate.set(false)
    }
  }

  const toggleTemplateEnabled = async (item: PromptTemplateItem, enabled: boolean) => {
    if (busyPromptId()) return
    busyPromptId.set(item.id)
    try {
      if (coreStatus().state === 'ready') {
        await createConfigClient().updateCustomPrompt(item.id, {
          enabled,
          updatedAt: Date.now()
        })
        await refresh()
      } else if (offlinePreviewMode()) {
        templates.update((list) => list.map((p) => (p.id === item.id ? { ...p, enabled } : p)))
      } else {
        throw new Error('Core runtime is unavailable.')
      }
    } catch (error) {
      pushToast({
        title: tr('common.error.operationFailed'),
        description: error instanceof Error ? error.message : String(error),
        tone: 'error'
      })
      await refresh()
    } finally {
      busyPromptId.set(null)
    }
  }

  const confirmDeleteTemplate = async () => {
    const target = pendingDeletePrompt()
    if (!target || deletingPrompt()) return
    deletingPrompt.set(true)
    try {
      if (coreStatus().state === 'ready') {
        await createConfigClient().deleteCustomPrompt(target.id)
        await refresh()
      } else if (offlinePreviewMode()) {
        templates.update((list) => list.filter((p) => p.id !== target.id))
        selectedIds.update((list) => list.filter((id) => id !== target.id))
      } else {
        throw new Error('Core runtime is unavailable.')
      }
      pendingDeletePrompt.set(null)
      pushToast({ title: tr('common.delete'), description: target.name, tone: 'success' })
    } catch (error) {
      pushToast({
        title: tr('common.error.operationFailed'),
        description: error instanceof Error ? error.message : String(error),
        tone: 'error'
      })
    } finally {
      deletingPrompt.set(false)
    }
  }

  const exportTemplates = async () => {
    if (batchBusy() || templates().length === 0) return
    const selected = selectedIds()
    const toExport =
      selected.length > 0 ? templates().filter((t) => selected.includes(t.id)) : templates()
    if (toExport.length === 0) return

    batchBusy.set(true)
    try {
      const saveRes = await showNativeSaveDialog({
        title: tr('promptSetting.export'),
        defaultPath: 'prompts.json',
        filters: [{ name: 'JSON', extensions: ['json'] }]
      })
      if (saveRes.canceled || !saveRes.filePath) return
      const payload = JSON.stringify(toExport, null, 2)
      await writeFile(saveRes.filePath, payload, 'utf-8')
      pushToast({
        title: tr('promptSetting.exportSuccess'),
        description: `${toExport.length} ${toExport.length === 1 ? 'template' : 'templates'}`,
        tone: 'success'
      })
    } catch (error) {
      pushToast({
        title: tr('promptSetting.exportFailed'),
        description: error instanceof Error ? error.message : String(error),
        tone: 'error'
      })
    } finally {
      batchBusy.set(false)
    }
  }

  const importTemplates = async () => {
    if (batchBusy()) return
    batchBusy.set(true)
    try {
      const openRes = await showNativeOpenDialog({
        title: tr('promptSetting.import'),
        properties: ['openFile'],
        filters: [{ name: 'JSON', extensions: ['json'] }]
      })
      if (openRes.canceled || openRes.filePaths.length === 0) return
      const rawContent = await readFile(openRes.filePaths[0], 'utf-8')
      if (new TextEncoder().encode(rawContent).length > MAX_PROMPT_IMPORT_BYTES) {
        throw new Error('Selected JSON file exceeds the 5 MB import limit.')
      }
      const parsed: unknown = JSON.parse(rawContent)
      if (!Array.isArray(parsed) || parsed.length > MAX_PROMPT_IMPORT_COUNT) {
        throw new Error('Imported JSON must be an array of up to 1000 prompt templates.')
      }

      const now = Date.now()
      const merged = templates().map((p) => ({ ...p }))
      const indexById = new Map(merged.map((p, idx) => [p.id, idx]))
      let addedCount = 0
      let updatedCount = 0

      for (let i = 0; i < parsed.length; i += 1) {
        const imported = normalizeImportedPrompt(parsed[i], now, i)
        const existingIdx = indexById.get(imported.id)
        if (existingIdx !== undefined) {
          merged[existingIdx] = imported
          updatedCount += 1
        } else {
          indexById.set(imported.id, merged.length)
          merged.push(imported)
          addedCount += 1
        }
      }

      if (coreStatus().state === 'ready') {
        await createConfigClient().setCustomPrompts(merged)
        await refresh()
      } else if (offlinePreviewMode()) {
        templates.set(merged)
      } else {
        throw new Error('Core runtime is unavailable. Reconnect Core before importing.')
      }

      pushToast({
        title: tr('promptSetting.importSuccess'),
        description: tr('promptSetting.importStats', {
          added: addedCount,
          updated: updatedCount
        }),
        tone: 'success'
      })
    } catch (error) {
      pushToast({
        title: tr('promptSetting.importFailed'),
        description: error instanceof Error ? error.message : String(error),
        tone: 'error'
      })
    } finally {
      batchBusy.set(false)
    }
  }

  const allSelected = () => templates().length > 0 && selectedIds().length === templates().length

  const toggleSelectAll = () => {
    if (allSelected()) {
      selectedIds.set([])
    } else {
      selectedIds.set(templates().map((p) => p.id))
    }
  }

  const exportLabel = () =>
    selectedIds().length > 0
      ? `${tr('promptSetting.export')} (${selectedIds().length})`
      : tr('promptSetting.export')

  return (
    <SettingsPageShell
      title={tr('promptSetting.title')}
      action={
        <View class="flex-row items-center gap-1.5">
          <Button
            testID="prompts-export-btn"
            variant="outline"
            size="sm"
            icon="download"
            disabled={batchBusy() || templates().length === 0}
            label={exportLabel()}
            onPress={() => void exportTemplates()}
          />
          <Button
            testID="prompts-import-btn"
            variant="outline"
            size="sm"
            icon="upload"
            loading={batchBusy()}
            label={tr('promptSetting.import')}
            onPress={() => void importTemplates()}
          />
          <Button
            testID="prompts-add-btn"
            variant="primary"
            size="sm"
            icon="plus"
            label={tr('promptSetting.addTitle')}
            onPress={openCreate}
          />
        </View>
      }
    >
      <If when={Boolean(loadError())}>
        <InlineError message={loadError()!} onRetry={() => void refresh()} />
      </If>

      <SettingsSectionCard
        title={tr('settings.model.systemPrompt.label')}
        description={tr('settings.model.systemPrompt.description')}
        action={
          <View class="flex-row items-center gap-1.5">
            <Button
              variant="outline"
              size="sm"
              icon="refresh-cw"
              disabled={savingDefault()}
              label={tr('settings.display.fontReset')}
              onPress={() => void resetDefaultPrompt()}
            />
            <Button
              testID="prompts-save-default-btn"
              variant="primary"
              size="sm"
              icon="save"
              loading={savingDefault()}
              label={tr('common.save')}
              onPress={() => void saveDefaultPrompt()}
            />
          </View>
        }
      >
        <If when={Boolean(defaultPromptError())}>
          <InlineError message={defaultPromptError()!} onRetry={() => void saveDefaultPrompt()} />
        </If>
        <TextArea
          value={defaultPrompt()}
          placeholder={tr('settings.model.systemPrompt.placeholder')}
          minHeight={110}
          onChange={(v) => {
            defaultPrompt.set(v)
            defaultPromptError.set(null)
            markSettingsDirty(v !== persistedDefaultPrompt())
          }}
        />
      </SettingsSectionCard>

      <SettingsSectionCard
        title={`${tr('promptSetting.title')} (${templates().length})`}
        action={
          <If when={templates().length > 0}>
            <View class="flex-row items-center gap-2">
              <If when={selectedIds().length > 0}>
                <Badge label={`${selectedIds().length} selected`} variant="secondary" />
              </If>
              <Button
                variant="ghost"
                size="sm"
                label={allSelected() ? tr('common.clear') : 'Select all'}
                onPress={toggleSelectAll}
              />
            </View>
          </If>
        }
      >
        <If when={templates().length === 0}>
          <Text class="text-xs text-muted-foreground">{tr('promptSetting.noPrompt')}</Text>
        </If>
        <Each of={templates()}>
          {(tpl) => {
            const isChecked = () => selectedIds().includes(tpl().id)
            const isBusy = () => busyPromptId() === tpl().id
            return (
              <View class="rounded-lg border border-border bg-background p-3 gap-1.5">
                <View class="flex-row items-center justify-between gap-2">
                  <View class="flex-row items-center gap-2 flex-1 min-w-0">
                    <Checkbox
                      checked={isChecked()}
                      onChange={(checked) =>
                        selectedIds.update((list) =>
                          checked
                            ? list.includes(tpl().id)
                              ? list
                              : [...list, tpl().id]
                            : list.filter((id) => id !== tpl().id)
                        )
                      }
                    />
                    <Text class="text-sm font-medium text-foreground flex-1 truncate">
                      {tpl().name}
                    </Text>
                  </View>
                  <View class="flex-row items-center gap-1.5 shrink-0">
                    <Switch
                      checked={tpl().enabled}
                      disabled={isBusy()}
                      onChange={(enabled) => void toggleTemplateEnabled(tpl(), enabled)}
                    />
                    <Button
                      variant="ghost"
                      size="icon"
                      icon="edit-3"
                      disabled={isBusy()}
                      accessibilityLabel={tr('promptSetting.editTitle')}
                      onPress={() => openEdit(tpl())}
                    />
                    <Button
                      variant="ghost"
                      size="icon"
                      icon="trash-2"
                      disabled={isBusy()}
                      accessibilityLabel={`${tr('common.delete')}: ${tpl().name}`}
                      onPress={() => pendingDeletePrompt.set(tpl())}
                    />
                  </View>
                </View>
                <If when={Boolean(tpl().description)}>
                  <Text class="text-xs text-muted-foreground">{tpl().description}</Text>
                </If>
                <Text class="text-xs font-mono text-foreground">{tpl().content}</Text>
              </View>
            )
          }}
        </Each>
      </SettingsSectionCard>

      <Dialog
        open={dialogOpen()}
        title={editingId() ? tr('promptSetting.editTitle') : tr('promptSetting.addTitle')}
        description={
          editingId() ? tr('promptSetting.editDescription') : tr('promptSetting.addDescription')
        }
        onClose={() => {
          if (!savingTemplate()) dialogOpen.set(false)
        }}
        footer={
          <>
            <Button
              variant="outline"
              label={tr('common.cancel')}
              disabled={savingTemplate()}
              onPress={() => dialogOpen.set(false)}
            />
            <Button
              testID="prompts-dialog-save-btn"
              variant="primary"
              label={tr('common.save')}
              loading={savingTemplate()}
              onPress={() => void saveTemplate()}
            />
          </>
        }
      >
        <View class="gap-3">
          <If when={Boolean(dialogError())}>
            <InlineError message={dialogError()!} />
          </If>
          <Input
            label={tr('promptSetting.name')}
            value={draftName()}
            placeholder={tr('promptSetting.namePlaceholder')}
            onChange={(v) => {
              draftName.set(v)
              dialogError.set(null)
            }}
          />
          <Input
            label={tr('promptSetting.description')}
            value={draftDesc()}
            placeholder={tr('promptSetting.descriptionPlaceholder')}
            onChange={(v) => {
              draftDesc.set(v)
              dialogError.set(null)
            }}
          />
          <TextArea
            label={tr('promptSetting.promptContent')}
            value={draftContent()}
            placeholder={tr('promptSetting.contentPlaceholder')}
            minHeight={110}
            onChange={(v) => {
              draftContent.set(v)
              dialogError.set(null)
            }}
          />
        </View>
      </Dialog>

      <ConfirmDialog
        open={Boolean(pendingDeletePrompt())}
        title={tr('promptSetting.confirmDelete', {
          name: pendingDeletePrompt()?.name ?? ''
        })}
        description={tr('promptSetting.confirmDeleteDescription')}
        confirmLabel={tr('common.delete')}
        cancelLabel={tr('common.cancel')}
        destructive
        loading={deletingPrompt()}
        onConfirm={() => void confirmDeleteTemplate()}
        onCancel={() => {
          if (!deletingPrompt()) pendingDeletePrompt.set(null)
        }}
      />
    </SettingsPageShell>
  )
}
