import { describe, expect, it, vi } from 'vitest'
import { defineComponent, ref } from 'vue'
import { flushPromises, mount } from '@vue/test-utils'
import type { MemoryCommandResult, MemoryDirectiveItem } from '../../../src/shared/contracts/routes'
import {
  AGENT_MEMORY_ACTIVE_DIRECTIVE_MAX_COUNT,
  AGENT_MEMORY_DIRECTIVE_CONTENT_MAX_CHARS,
  AGENT_MEMORY_DIRECTIVE_TOPIC_MAX_CHARS
} from '../../../src/shared/types/agent-memory'

const passthrough = (name: string, tag = 'div') =>
  defineComponent({ name, template: `<${tag}><slot /></${tag}>` })

const modelStub = (name: string, tag = 'div') =>
  defineComponent({
    name,
    props: ['modelValue'],
    emits: ['update:modelValue'],
    template: tag === 'input' ? '<input />' : `<${tag}><slot /></${tag}>`
  })

const AlertDialogStub = defineComponent({
  name: 'AlertDialog',
  props: { open: { type: Boolean, default: false } },
  template: '<div v-if="open"><slot /></div>'
})

const stubs = {
  AlertDialog: AlertDialogStub,
  AlertDialogAction: passthrough('AlertDialogAction', 'button'),
  AlertDialogAsyncAction: passthrough('AlertDialogAsyncAction', 'button'),
  AlertDialogCancel: passthrough('AlertDialogCancel', 'button'),
  AlertDialogContent: passthrough('AlertDialogContent'),
  AlertDialogDescription: passthrough('AlertDialogDescription'),
  AlertDialogFooter: passthrough('AlertDialogFooter'),
  AlertDialogHeader: passthrough('AlertDialogHeader'),
  AlertDialogTitle: passthrough('AlertDialogTitle'),
  AlertDialogTrigger: passthrough('AlertDialogTrigger'),
  Badge: passthrough('Badge'),
  DcButton: defineComponent({
    name: 'Button',
    inheritAttrs: false,
    template: '<button v-bind="$attrs"><slot /></button>'
  }),
  Empty: passthrough('Empty'),
  EmptyDescription: passthrough('EmptyDescription'),
  EmptyHeader: passthrough('EmptyHeader'),
  EmptyMedia: passthrough('EmptyMedia'),
  EmptyTitle: passthrough('EmptyTitle'),
  Icon: passthrough('Icon'),
  Input: modelStub('Input', 'input'),
  ScrollArea: passthrough('ScrollArea'),
  Select: modelStub('Select'),
  SelectContent: passthrough('SelectContent'),
  SelectItem: passthrough('SelectItem'),
  SelectTrigger: passthrough('SelectTrigger'),
  SelectValue: passthrough('SelectValue'),
  Spinner: passthrough('Spinner'),
  Textarea: modelStub('Textarea', 'textarea')
}

function directive(
  id: string,
  status: MemoryDirectiveItem['status'] = 'active',
  overrides: Partial<MemoryDirectiveItem> = {}
): MemoryDirectiveItem {
  return {
    id,
    agentId: 'deepchat',
    kind: 'instruction',
    status,
    source: status === 'draft' ? 'derived_suggestion' : 'manual',
    content: `Directive ${id}`,
    topic: null,
    createdAt: 1,
    updatedAt: 1,
    ...overrides
  }
}

async function setup(initial: MemoryDirectiveItem[] = [], attachTo?: HTMLElement) {
  vi.resetModules()
  const memoryClient = {
    listDirectives: vi.fn().mockResolvedValue(initial),
    createDirective: vi.fn(),
    approveDirective: vi.fn(),
    rejectDirective: vi.fn(),
    deleteDirective: vi.fn()
  }
  vi.doMock('@api/MemoryClient', () => ({ createMemoryClient: () => memoryClient }))
  vi.doMock('vue-i18n', () => ({
    useI18n: () => ({
      locale: ref('en-US'),
      t: (key: string, params?: Record<string, unknown>) =>
        params ? `${key}:${JSON.stringify(params)}` : key
    })
  }))

  const Component = (
    await import('../../../src/renderer/settings/components/MemoryDirectivesPanel.vue')
  ).default
  const wrapper = mount(Component, {
    attachTo,
    props: { agentId: 'deepchat', memoryEnabled: true, refreshToken: 0 },
    global: { stubs }
  })
  await flushPromises()
  return { wrapper, memoryClient }
}

function buttonContaining(wrapper: Awaited<ReturnType<typeof setup>>['wrapper'], text: string) {
  const button = wrapper.findAll('button').find((candidate) => candidate.text().includes(text))
  if (!button) throw new Error(`Button not found: ${text}`)
  return button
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

describe('MemoryDirectivesPanel', () => {
  it('loads and orders active, draft, and rejected directives', async () => {
    const { wrapper, memoryClient } = await setup([
      directive('rejected', 'rejected', { updatedAt: 30 }),
      directive('draft', 'draft', { updatedAt: 20 }),
      directive('active', 'active', { updatedAt: 10 })
    ])

    expect(memoryClient.listDirectives).toHaveBeenCalledWith('deepchat', { limit: 200 })
    expect(memoryClient.listDirectives).toHaveBeenCalledWith('deepchat', {
      statuses: ['active'],
      limit: AGENT_MEMORY_ACTIVE_DIRECTIVE_MAX_COUNT
    })
    expect(
      wrapper
        .findAll('li[data-testid^="memory-directive-"]')
        .map((row) => row.attributes('data-testid'))
    ).toEqual(['memory-directive-active', 'memory-directive-draft', 'memory-directive-rejected'])
  })

  it('preserves the focused directive while refreshing persisted data', async () => {
    const saved = directive('saved')
    const { wrapper, memoryClient } = await setup([saved], document.body)
    const row = wrapper.get('[data-testid="memory-directive-saved"]').element as HTMLElement
    row.focus()
    const pending = deferred<MemoryDirectiveItem[]>()
    memoryClient.listDirectives.mockReturnValue(pending.promise)
    await wrapper.setProps({ refreshToken: 1 })
    expect(document.activeElement).toBe(row)
    pending.resolve([saved])
    await flushPromises()
    expect(document.activeElement).toBe(row)
    wrapper.unmount()
  })

  it('explains and rejects overbroad single-character CJK topics', async () => {
    const { wrapper } = await setup()
    const createButton = wrapper.find('[data-testid="memory-directive-create"]')

    wrapper.findComponent({ name: 'Select' }).vm.$emit('update:modelValue', 'suppress_topic')
    await flushPromises()
    wrapper
      .findComponent({ name: 'Textarea' })
      .vm.$emit('update:modelValue', 'Do not recall this topic.')
    wrapper.findComponent({ name: 'Input' }).vm.$emit('update:modelValue', '工\u200d')
    await flushPromises()

    expect(createButton.attributes('disabled')).toBe('')
    expect(wrapper.findComponent({ name: 'Input' }).attributes('aria-invalid')).toBe('true')
    expect(wrapper.find('[data-testid="memory-directive-topic-specificity"]').text()).toContain(
      'settings.memory.redesign.directiveTopicTooBroad'
    )

    wrapper.findComponent({ name: 'Input' }).vm.$emit('update:modelValue', '工作')
    await flushPromises()

    expect(createButton.attributes('disabled')).toBeUndefined()
    expect(wrapper.find('[data-testid="memory-directive-topic-specificity"]').exists()).toBe(false)
  })

  it('uses trimmed Unicode code points for content and topic limits', async () => {
    const { wrapper } = await setup()
    const createButton = wrapper.find('[data-testid="memory-directive-create"]')

    wrapper
      .findComponent({ name: 'Textarea' })
      .vm.$emit('update:modelValue', `  ${'😀'.repeat(AGENT_MEMORY_DIRECTIVE_CONTENT_MAX_CHARS)}  `)
    await flushPromises()
    expect(createButton.attributes('disabled')).toBeUndefined()

    wrapper
      .findComponent({ name: 'Textarea' })
      .vm.$emit('update:modelValue', '😀'.repeat(AGENT_MEMORY_DIRECTIVE_CONTENT_MAX_CHARS + 1))
    await flushPromises()
    expect(createButton.attributes('disabled')).toBe('')

    wrapper.findComponent({ name: 'Select' }).vm.$emit('update:modelValue', 'suppress_topic')
    wrapper
      .findComponent({ name: 'Textarea' })
      .vm.$emit('update:modelValue', 'Suppress this topic.')
    await flushPromises()
    wrapper
      .findComponent({ name: 'Input' })
      .vm.$emit('update:modelValue', ` ${'😀'.repeat(AGENT_MEMORY_DIRECTIVE_TOPIC_MAX_CHARS)} `)
    await flushPromises()
    expect(createButton.attributes('disabled')).toBeUndefined()

    wrapper
      .findComponent({ name: 'Input' })
      .vm.$emit('update:modelValue', '😀'.repeat(AGENT_MEMORY_DIRECTIVE_TOPIC_MAX_CHARS + 1))
    await flushPromises()
    expect(createButton.attributes('disabled')).toBe('')
  })

  it('keeps directive deletion pending and failure feedback inside its confirmation', async () => {
    const pending = deferred<MemoryCommandResult>()
    const { wrapper, memoryClient } = await setup([directive('active')])
    memoryClient.deleteDirective.mockReturnValueOnce(pending.promise)
    const consoleError = vi.spyOn(console, 'error').mockImplementation(() => undefined)

    await wrapper.get('[data-testid="memory-directive-delete-trigger"]').trigger('click')
    await wrapper.get('[data-testid="memory-directive-delete-confirm"]').trigger('click')
    await flushPromises()

    expect(
      wrapper.get('[data-testid="memory-directive-delete-confirm"]').attributes('disabled')
    ).toBeDefined()
    expect(
      wrapper.get('[data-testid="memory-directive-delete-cancel"]').attributes('disabled')
    ).toBeDefined()
    expect(wrapper.find('[data-testid="memory-directive-delete-spinner"]').exists()).toBe(true)

    pending.reject(new Error('secret directive failure'))
    await flushPromises()

    const feedback = wrapper.get('[data-testid="memory-inline-feedback"]')
    expect(feedback.attributes('data-tone')).toBe('error')
    expect(feedback.text()).toContain('settings.deepchatAgents.memoryManager.actionFailed')
    expect(wrapper.find('[data-testid="memory-directive-delete-confirm"]').exists()).toBe(true)
    expect(wrapper.find('[data-testid="memory-directive-active"]').exists()).toBe(true)

    memoryClient.deleteDirective.mockResolvedValueOnce({ action: 'applied' })
    await wrapper.get('[data-testid="memory-directive-delete-confirm"]').trigger('click')
    await flushPromises()

    expect(memoryClient.deleteDirective).toHaveBeenCalledTimes(2)
    expect(wrapper.find('[data-testid="memory-directive-delete-confirm"]').exists()).toBe(false)
    expect(wrapper.find('[data-testid="memory-directive-active"]').exists()).toBe(false)
    consoleError.mockRestore()
  })

  it('rejects a draft without activating it', async () => {
    const draft = directive('draft', 'draft')
    const rejected = { ...draft, status: 'rejected' as const, updatedAt: 2 }
    const { wrapper, memoryClient } = await setup([draft])
    memoryClient.rejectDirective.mockResolvedValue({
      action: 'applied',
      directive: rejected
    })

    await buttonContaining(wrapper, 'settings.deepchatAgents.memoryManager.reject').trigger('click')
    await flushPromises()

    expect(memoryClient.rejectDirective).toHaveBeenCalledWith('deepchat', 'draft')
    expect(wrapper.find('[data-testid="memory-directive-draft"]').text()).toContain(
      'settings.memory.redesign.directiveStatus.rejected'
    )
    expect(memoryClient.approveDirective).not.toHaveBeenCalled()
  })

  it('explains active-capacity rejection for create and approval', async () => {
    const draft = directive('draft', 'draft')
    const { wrapper, memoryClient } = await setup([draft])
    memoryClient.createDirective.mockResolvedValue({
      action: 'rejected',
      directive: null,
      reason: 'capacity'
    })
    memoryClient.approveDirective.mockResolvedValue({
      action: 'rejected',
      directive: null,
      reason: 'capacity'
    })

    wrapper
      .findComponent({ name: 'Textarea' })
      .vm.$emit('update:modelValue', 'Keep answers concise.')
    await flushPromises()
    await wrapper.find('[data-testid="memory-directive-create"]').trigger('click')
    await flushPromises()
    await buttonContaining(wrapper, 'settings.deepchatAgents.memoryManager.approve').trigger(
      'click'
    )
    await flushPromises()

    expect(wrapper.find('[data-testid="memory-directive-draft"]').text()).toContain(
      'settings.memory.redesign.directiveStatus.draft'
    )
    expect(memoryClient.createDirective).toHaveBeenCalledOnce()
    expect(memoryClient.approveDirective).toHaveBeenCalledOnce()
    const feedback = wrapper.get('[data-testid="memory-inline-feedback"]')
    expect(feedback.attributes('data-tone')).toBe('error')
    expect(feedback.text()).toContain('settings.memory.redesign.directiveCapacityTitle')
    expect(feedback.text()).toContain(String(AGENT_MEMORY_ACTIVE_DIRECTIVE_MAX_COUNT))
  })
})
