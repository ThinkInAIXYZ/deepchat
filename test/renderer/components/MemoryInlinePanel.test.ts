import { afterEach, describe, expect, it, vi } from 'vitest'
import { defineComponent } from 'vue'
import { flushPromises, mount } from '@vue/test-utils'
import type {
  MemoryCommandResult,
  MemoryItem,
  MemorySourceSpan
} from '../../../src/shared/contracts/routes'

const passthrough = (name: string) => defineComponent({ name, template: '<div><slot /></div>' })

const ButtonStub = defineComponent({
  name: 'Button',
  props: { disabled: { type: Boolean, default: false } },
  emits: ['click'],
  template:
    '<button v-bind="$attrs" :disabled="disabled" @click="$emit(\'click\', $event)"><slot /></button>'
})

const TextareaStub = defineComponent({
  name: 'Textarea',
  props: { modelValue: { type: String, default: '' }, disabled: { type: Boolean, default: false } },
  emits: ['update:modelValue'],
  template:
    '<textarea v-bind="$attrs" :disabled="disabled" :value="modelValue" @input="$emit(\'update:modelValue\', $event.target.value)" />'
})

const SelectStub = defineComponent({
  name: 'Select',
  props: ['modelValue', 'disabled'],
  emits: ['update:modelValue'],
  template: '<div><slot /></div>'
})

const DialogStub = defineComponent({
  name: 'AlertDialog',
  props: { open: { type: Boolean, default: false } },
  emits: ['update:open'],
  template: '<div><slot /></div>'
})

const CollapsibleStub = defineComponent({
  name: 'Collapsible',
  props: { open: { type: Boolean, default: false } },
  emits: ['update:open'],
  template: '<div><slot /></div>'
})

const stubs = {
  DcButton: ButtonStub,
  Textarea: TextareaStub,
  Select: SelectStub,
  SelectContent: passthrough('SelectContent'),
  SelectItem: passthrough('SelectItem'),
  SelectTrigger: passthrough('SelectTrigger'),
  SelectValue: passthrough('SelectValue'),
  Collapsible: CollapsibleStub,
  CollapsibleContent: passthrough('CollapsibleContent'),
  CollapsibleTrigger: passthrough('CollapsibleTrigger'),
  AlertDialog: DialogStub,
  AlertDialogAction: ButtonStub,
  AlertDialogAsyncAction: ButtonStub,
  AlertDialogCancel: ButtonStub,
  AlertDialogContent: passthrough('AlertDialogContent'),
  AlertDialogDescription: passthrough('AlertDialogDescription'),
  AlertDialogFooter: passthrough('AlertDialogFooter'),
  AlertDialogHeader: passthrough('AlertDialogHeader'),
  AlertDialogTitle: passthrough('AlertDialogTitle'),
  AlertDialogTrigger: passthrough('AlertDialogTrigger'),
  MemoryLifecyclePanel: passthrough('MemoryLifecyclePanel'),
  Spinner: passthrough('Spinner'),
  Icon: passthrough('Icon')
}

function deferred<T>() {
  let resolve!: (value: T) => void
  let reject!: (reason?: unknown) => void
  const promise = new Promise<T>((next, fail) => {
    resolve = next
    reject = fail
  })
  return { promise, resolve, reject }
}

function memory(overrides: Partial<MemoryItem> = {}): MemoryItem {
  return {
    id: 'm1',
    agentId: 'deepchat',
    kind: 'semantic',
    category: null,
    content: 'user likes redis',
    importance: 0.42,
    status: 'embedded',
    sourceSession: null,
    sourceEntryIds: null,
    supersededBy: null,
    createdAt: 1700000000000,
    ...overrides
  }
}

async function setup(
  options: {
    item?: MemoryItem | null
    mode?: 'view' | 'edit' | 'create'
    realAlertDialog?: boolean
    sourceSpans?: Array<Promise<MemorySourceSpan>>
    discardPrompt?: boolean
  } = {}
) {
  vi.resetModules()
  const memoryClient = {
    add: vi.fn().mockResolvedValue({ action: 'created', memoryId: 'created' }),
    update: vi.fn().mockResolvedValue({ action: 'updated', memoryId: options.item?.id ?? 'm1' }),
    getByIds: vi.fn().mockResolvedValue([]),
    archive: vi.fn().mockResolvedValue({ action: 'applied' }),
    restore: vi.fn().mockResolvedValue({ action: 'applied' }),
    remove: vi.fn().mockResolvedValue({ action: 'applied' }),
    getSourceSpan: vi.fn(),
    getLifecycle: vi.fn().mockResolvedValue(null)
  }
  for (const span of options.sourceSpans ?? []) {
    memoryClient.getSourceSpan.mockReturnValueOnce(span)
  }
  vi.doMock('@api/MemoryClient', () => ({ createMemoryClient: () => memoryClient }))
  vi.doMock('vue-i18n', () => ({
    useI18n: () => ({ t: (key: string) => key, locale: 'en-US' })
  }))
  vi.doMock('@iconify/vue', () => ({ Icon: passthrough('Icon') }))

  const MemoryInlinePanel = (
    await import('../../../src/renderer/settings/components/MemoryInlinePanel.vue')
  ).default
  const wrapper = mount(MemoryInlinePanel, {
    ...(options.realAlertDialog ? { attachTo: document.body } : {}),
    props: {
      agentId: 'deepchat',
      memory: options.item === undefined ? memory() : options.item,
      mode: options.mode ?? 'edit',
      discardPrompt: options.discardPrompt ?? false
    },
    global: {
      stubs: options.realAlertDialog
        ? {
            ...stubs,
            AlertDialog: false,
            AlertDialogAction: false,
            AlertDialogAsyncAction: false,
            AlertDialogCancel: false,
            AlertDialogContent: false,
            AlertDialogDescription: false,
            AlertDialogFooter: false,
            AlertDialogHeader: false,
            AlertDialogTitle: false,
            AlertDialogTrigger: false
          }
        : stubs
    }
  })
  await flushPromises()
  return { wrapper, memoryClient }
}

afterEach(() => {
  vi.restoreAllMocks()
  vi.clearAllMocks()
})

describe('MemoryInlinePanel', () => {
  it.each(['superseded', 'folded'] as const)(
    'selects the returned memory after a %s update',
    async (action) => {
      const replacement = memory({ id: `${action}-memory`, content: 'replacement fact' })
      const { wrapper, memoryClient } = await setup()
      memoryClient.update.mockResolvedValueOnce({
        action,
        memoryId: replacement.id,
        supersededId: 'm1'
      })
      memoryClient.getByIds.mockResolvedValueOnce([replacement])

      await wrapper.find('textarea').setValue('replacement fact')
      await flushPromises()
      const saveButton = wrapper.findAll('button').find((button) => button.text() === 'common.save')
      await saveButton!.trigger('click')
      await flushPromises()

      expect(wrapper.emitted('saved')?.[0]).toEqual([replacement])
      wrapper.unmount()
    }
  )

  it('surfaces create outcomes without silently closing duplicates or conflicts', async () => {
    const { wrapper, memoryClient } = await setup({ item: null, mode: 'create' })
    memoryClient.add.mockResolvedValueOnce({ action: 'noop', reason: 'duplicate' })

    await wrapper.find('textarea').setValue('remember this')
    const addButton = wrapper
      .findAll('button')
      .find((button) => button.text() === 'settings.memory.redesign.addMemory')
    await addButton!.trigger('click')
    await flushPromises()

    const duplicateFeedback = wrapper.get('[data-testid="memory-inline-feedback"]')
    expect(duplicateFeedback.attributes('data-tone')).toBe('info')
    expect(duplicateFeedback.text()).toContain('settings.deepchatAgents.memoryManager.addDuplicate')
    expect(wrapper.emitted('saved')).toBeUndefined()

    const challenged = memory({ id: 'challenger', content: 'challenged memory' })
    memoryClient.add.mockResolvedValueOnce({ action: 'challenged', memoryId: challenged.id })
    memoryClient.getByIds.mockResolvedValueOnce([challenged])
    await addButton!.trigger('click')
    await flushPromises()

    expect(wrapper.emitted('feedback')?.[0]).toEqual([
      {
        tone: 'warning',
        title: 'settings.deepchatAgents.memoryManager.addConflict'
      }
    ])
    expect(wrapper.emitted('saved')?.[0]).toEqual([challenged])
    wrapper.unmount()
  })

  it('keeps real delete confirmation progress and errors visible until dismissal', async () => {
    const pending = deferred<MemoryCommandResult>()
    const { wrapper, memoryClient } = await setup({ realAlertDialog: true })
    memoryClient.remove.mockReturnValueOnce(pending.promise)
    const consoleError = vi.spyOn(console, 'error').mockImplementation(() => undefined)

    await wrapper.get('[data-testid="memory-inline-delete-trigger"]').trigger('click')
    await flushPromises()
    document
      .querySelector<HTMLButtonElement>('[data-testid="memory-inline-delete-confirm"]')!
      .click()
    await flushPromises()

    const confirm = document.querySelector<HTMLButtonElement>(
      '[data-testid="memory-inline-delete-confirm"]'
    )
    expect(confirm).not.toBeNull()
    expect(confirm?.disabled).toBe(true)
    expect(
      document.querySelector<HTMLButtonElement>('[data-testid="memory-inline-delete-cancel"]')
        ?.disabled
    ).toBe(true)
    expect(document.querySelector('[data-testid="memory-inline-delete-spinner"]')).not.toBeNull()

    pending.reject(new Error('delete failed'))
    await flushPromises()

    expect(document.querySelector('[data-testid="memory-inline-delete-confirm"]')).not.toBeNull()
    const deleteContent = document
      .querySelector('[data-testid="memory-inline-delete-confirm"]')
      ?.closest('[data-slot="alert-dialog-content"]')
    expect(
      deleteContent
        ?.querySelector('[data-testid="memory-inline-feedback"]')
        ?.getAttribute('data-tone')
    ).toBe('error')
    expect(wrapper.find('[data-testid="memory-inline-feedback"]').exists()).toBe(false)
    expect(wrapper.emitted('close')).toBeUndefined()

    document
      .querySelector<HTMLButtonElement>('[data-testid="memory-inline-delete-confirm"]')!
      .click()
    await flushPromises()

    expect(memoryClient.remove).toHaveBeenCalledTimes(2)
    expect(document.querySelector('[data-testid="memory-inline-delete-confirm"]')).toBeNull()
    expect(wrapper.emitted('close')).toHaveLength(1)
    consoleError.mockRestore()
    wrapper.unmount()
  })

  it.each([
    ['archive', 'settings.memory.redesign.archive'],
    ['restore', 'settings.deepchatAgents.memoryManager.restore'],
    ['remove', 'settings.deepchatAgents.memoryManager.deletePermanent']
  ] as const)(
    'promotes feedback when the footer %s action requires parent reconciliation',
    async (action, label) => {
      const { wrapper, memoryClient } = await setup({
        item: action === 'restore' ? memory({ status: 'archived' }) : memory()
      })
      memoryClient[action].mockResolvedValueOnce({ action: 'rejected', reason: 'stale' })

      const button = wrapper.findAll('button').find((candidate) => candidate.text().includes(label))
      await button!.trigger('click')
      await flushPromises()

      expect(wrapper.find('[data-testid="memory-inline-feedback"]').exists()).toBe(false)
      expect(wrapper.emitted('feedback')).toEqual([
        [
          {
            tone: 'error',
            title: 'settings.deepchatAgents.memoryManager.commandRejected.stale'
          }
        ]
      ])
      expect(wrapper.emitted('reconcile')).toHaveLength(1)
      expect(wrapper.emitted('changed')).toBeUndefined()
      expect(wrapper.emitted('close')).toBeUndefined()
      wrapper.unmount()
    }
  )

  it('drops stale source responses after switching to another memory', async () => {
    const sourceA = deferred<MemorySourceSpan>()
    const sourceB = deferred<MemorySourceSpan>()
    const { wrapper } = await setup({
      item: memory({ id: 'a', sourceSession: 'session-a' }),
      sourceSpans: [sourceA.promise, sourceB.promise]
    })

    wrapper.findAllComponents({ name: 'Collapsible' })[0].vm.$emit('update:open', true)
    await flushPromises()
    await wrapper.setProps({ memory: memory({ id: 'b', sourceSession: 'session-b' }) })
    sourceA.resolve({
      sessionId: 'session-a',
      entries: [{ entryId: 1, role: 'user', content: 'stale source text', orderSeq: 1 }]
    })
    await flushPromises()

    expect(wrapper.text()).not.toContain('stale source text')

    wrapper.findAllComponents({ name: 'Collapsible' })[0].vm.$emit('update:open', true)
    sourceB.resolve({
      sessionId: 'session-b',
      entries: [{ entryId: 2, role: 'assistant', content: 'current source text', orderSeq: 2 }]
    })
    await flushPromises()

    expect(wrapper.text()).toContain('current source text')
    wrapper.unmount()
  })

  it('cancels the discard prompt on panel Escape but ignores global Escape', async () => {
    const { wrapper } = await setup({ discardPrompt: true })

    window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' }))
    expect(wrapper.emitted('cancel-pending')).toBeUndefined()

    await wrapper.find('[data-testid="memory-inline-panel"]').trigger('keydown', { key: 'Escape' })
    expect(wrapper.emitted('cancel-pending')).toHaveLength(1)
    expect(wrapper.emitted('close')).toBeUndefined()
    wrapper.unmount()
  })

  it('reseeds a blank form when create mode is reopened after a submit', async () => {
    const { wrapper } = await setup()
    await wrapper.setProps({ mode: 'create', memory: null })
    await flushPromises()

    await wrapper.find('textarea').setValue('remember this')
    await flushPromises()
    expect(wrapper.find('textarea').element.value).toBe('remember this')

    await wrapper.setProps({ mode: 'view', memory: memory() })
    await wrapper.setProps({ mode: 'create', memory: null })
    await flushPromises()

    expect(wrapper.find('textarea').element.value).toBe('')
    wrapper.unmount()
  })
})
