import { mount } from '@vue/test-utils'
import { defineComponent, nextTick } from 'vue'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import MessageBlockAction from '@/components/message/MessageBlockAction.vue'
import MessageBlockError from '@/components/message/MessageBlockError.vue'
import MessageBlockQuestionRequest from '@/components/message/MessageBlockQuestionRequest.vue'
import ChatToolInteractionOverlay from '@/components/chat/ChatToolInteractionOverlay.vue'
import type { DisplayAssistantMessageBlock } from '@/features/chat-page/model/displayMessage'

vi.mock('vue-i18n', () => ({
  useI18n: () => ({
    t: (key: string, params?: Record<string, unknown>) => {
      const messages: Record<string, string> = {
        'chat.skillDraft.confirmationTitle': 'Skill Draft',
        'chat.skillDraft.confirmationQuestion': '已生成 skill draft：{name}',
        'chat.skillDraft.actions.view': '查看内容',
        'chat.skillDraft.actions.install': '安装为 Skill',
        'chat.skillDraft.actions.discard': '丢弃',
        'chat.skillDraft.previewTitle': 'Draft content preview'
      }
      return (messages[key] ?? key).replace(/\{(\w+)\}/g, (_, name) => String(params?.[name] ?? ''))
    }
  })
}))

vi.mock('@iconify/vue', () => ({
  Icon: defineComponent({
    name: 'Icon',
    template: '<i class="icon-stub" />'
  })
}))

vi.mock('@dc-ui/components/button', () => ({
  DcButton: defineComponent({
    name: 'Button',
    emits: ['click'],
    template: '<button type="button" @click="$emit(\'click\')"><slot /></button>'
  })
}))

const createBlock = (
  overrides: Partial<DisplayAssistantMessageBlock> = {}
): DisplayAssistantMessageBlock => ({
  type: 'action',
  status: 'success',
  timestamp: Date.now(),
  content: '',
  ...overrides
})

describe('MessageBlock basics', () => {
  beforeEach(() => {
    vi.restoreAllMocks()
  })

  it('emits continue for needContinue action', async () => {
    const wrapper = mount(MessageBlockAction, {
      props: {
        messageId: 'm1',
        conversationId: 's1',
        block: createBlock({
          extra: {
            needContinue: true
          },
          content: 'continue.prompt'
        })
      }
    })

    await wrapper.find('button').trigger('click')

    expect(wrapper.emitted('continue')).toEqual([['s1', 'm1']])
  })

  const createPermissionBlock = (
    status: DisplayAssistantMessageBlock['status'],
    overrides: Partial<DisplayAssistantMessageBlock> = {}
  ): DisplayAssistantMessageBlock =>
    createBlock({
      action_type: 'tool_call_permission',
      status,
      tool_call: { id: 'tc1', name: 'run_command' },
      ...overrides
    })

  it('renders granted permission outcome instead of the generic continued label', () => {
    const wrapper = mount(MessageBlockAction, {
      props: {
        messageId: 'm1',
        conversationId: 's1',
        block: createPermissionBlock('granted')
      }
    })

    const label = wrapper.find('[data-testid="permission-resolved-label"]')
    expect(label.exists()).toBe(true)
    expect(label.attributes('data-permission-status')).toBe('granted')
    expect(wrapper.text()).toContain('components.messageBlockPermissionRequest.granted')
    expect(wrapper.text()).not.toContain('components.messageBlockAction.continued')
  })

  it('renders denied permission outcome without any success affordance', () => {
    const wrapper = mount(MessageBlockAction, {
      props: {
        messageId: 'm1',
        conversationId: 's1',
        block: createPermissionBlock('denied', { content: 'User denied the request.' })
      }
    })

    const label = wrapper.find('[data-testid="permission-resolved-label"]')
    expect(label.attributes('data-permission-status')).toBe('denied')
    expect(wrapper.text()).toContain('components.messageBlockPermissionRequest.denied')
    expect(wrapper.text()).not.toContain('components.messageBlockAction.continued')
    expect(wrapper.findAll('button')).toHaveLength(0)
  })

  it('does not mark pending permission requests as resolved', () => {
    const wrapper = mount(MessageBlockAction, {
      props: {
        messageId: 'm1',
        conversationId: 's1',
        block: createPermissionBlock('pending', { extra: { needsUserAction: true } })
      }
    })

    expect(wrapper.find('[data-testid="permission-resolved-label"]').exists()).toBe(false)
  })

  it('translates skill draft question keys with the draft name', () => {
    const wrapper = mount(MessageBlockQuestionRequest, {
      props: {
        block: createBlock({
          action_type: 'question_request',
          content: '',
          extra: {
            questionText: 'chat.skillDraft.confirmationQuestion',
            questionOptions: JSON.stringify([
              { label: 'chat.skillDraft.actions.view' },
              { label: 'chat.skillDraft.actions.install' },
              { label: 'chat.skillDraft.actions.discard' }
            ]),
            answerText: 'chat.skillDraft.actions.install',
            skillDraftName: 'draft-skill'
          }
        })
      }
    })

    expect(wrapper.text()).toContain('已生成 skill draft：draft-skill')
    expect(wrapper.text()).toContain('查看内容')
    expect(wrapper.text()).toContain('安装为 Skill')
    expect(wrapper.text()).toContain('丢弃')
  })

  it('renders skill draft preview and emits the raw action key from the overlay', async () => {
    const wrapper = mount(ChatToolInteractionOverlay, {
      props: {
        interaction: {
          messageId: 'm1',
          toolCallId: 'tc1',
          actionType: 'question_request',
          toolName: 'skill_manage',
          toolArgs: '{}',
          block: createBlock({
            action_type: 'question_request',
            status: 'pending',
            extra: {
              questionHeader: 'chat.skillDraft.confirmationTitle',
              questionText: 'chat.skillDraft.confirmationQuestion',
              questionOptions: [
                { label: 'chat.skillDraft.actions.install' },
                { label: 'chat.skillDraft.actions.discard' }
              ],
              questionCustom: false,
              skillDraftAction: 'confirm',
              skillDraftName: 'draft-skill',
              skillDraftPreview: '# Draft body'
            }
          })
        }
      }
    })

    expect(wrapper.text()).toContain('已生成 skill draft：draft-skill')
    expect(wrapper.text()).toContain('Draft content preview')
    expect(wrapper.text()).toContain('# Draft body')
    expect(wrapper.text()).toContain('安装为 Skill')

    const installOption = wrapper
      .findAll('[data-testid="dc-choice-option"]')
      .find((option) => option.text().includes('安装为 Skill'))
    expect(installOption).toBeTruthy()
    await installOption!.trigger('click')
    expect(wrapper.emitted('respond')).toBeUndefined()
    const confirm = wrapper.findAll('button').find((button) => button.text() === 'common.confirm')
    expect(confirm).toBeTruthy()
    await confirm!.trigger('click')

    expect(wrapper.emitted('respond')).toEqual([
      [{ kind: 'question_option', optionLabel: 'chat.skillDraft.actions.install' }]
    ])
  })

  it.each([false, true])(
    'names question choices containing spaces (multiple=%s)',
    async (multiple) => {
      const wrapper = mount(ChatToolInteractionOverlay, {
        attachTo: document.body,
        props: {
          interaction: {
            messageId: 'm1',
            toolCallId: 'tc1',
            actionType: 'question_request',
            toolName: 'deepchat_question',
            toolArgs: '{}',
            block: createBlock({
              status: 'pending',
              extra: {
                questionText: 'Choose an option',
                questionMultiple: multiple,
                questionOptions: [{ label: 'Option A', description: 'First choice' }]
              }
            })
          }
        }
      })
      await nextTick()
      const group = wrapper.get(multiple ? '[role="group"]' : '[role="radiogroup"]')
      const choice = wrapper.get(multiple ? '[role="checkbox"]' : '[role="radio"]')
      expect(wrapper.get(`[id="${group.attributes('aria-labelledby')}"]`).text()).toBe(
        'Choose an option'
      )
      expect(wrapper.get(`[id="${choice.attributes('aria-labelledby')}"]`).text()).toBe('Option A')
      expect(wrapper.get(`[id="${choice.attributes('aria-describedby')}"]`).text()).toBe(
        'First choice'
      )
      expect(document.activeElement).toBe(wrapper.get('[role="region"]').element)
      wrapper.unmount()
    }
  )

  it('offers session approval only for a marked native exec and keeps one-time approval separate', async () => {
    const interaction = {
      messageId: 'm1',
      toolCallId: 'tc1',
      actionType: 'tool_call_permission' as const,
      toolName: 'exec',
      toolArgs: '{"command":"git status"}',
      block: createBlock({ action_type: 'tool_call_permission', status: 'pending' })
    }
    const wrapper = mount(ChatToolInteractionOverlay, { props: { interaction } })
    const actions = () => wrapper.get('[data-testid="tool-interaction-actions"]').findAll('button')
    expect(actions()).toHaveLength(2)
    await wrapper.setProps({
      interaction: {
        ...interaction,
        block: { ...interaction.block, extra: { dimCommandShell: 'wsl' } }
      }
    })
    expect(actions()).toHaveLength(3)
    await actions()[1].trigger('click')
    await actions()[2].trigger('click')
    expect(wrapper.emitted('respond')).toEqual([
      [{ kind: 'permission', granted: true }],
      [{ kind: 'permission', granted: true, remember: true }]
    ])
  })

  it('bounds standalone permission details while keeping actions outside the scroll region', () => {
    const wrapper = mount(ChatToolInteractionOverlay, {
      props: {
        interaction: {
          messageId: 'm1',
          toolCallId: 'tc1',
          actionType: 'tool_call_permission',
          toolName: 'deepchat_subagents',
          toolArgs: JSON.stringify({ prompt: 'Review the project. '.repeat(200) }),
          block: createBlock({
            action_type: 'tool_call_permission',
            status: 'pending',
            content: 'Approve this subagent task?'
          })
        }
      }
    })

    expect(wrapper.classes()).toContain('max-h-[min(70vh,calc(100vh-12rem))]')
    const scrollRegion = wrapper.get('[data-testid="tool-interaction-scroll-region"]')
    expect(scrollRegion.classes()).toContain('overflow-y-auto')
    expect(scrollRegion.findAll('button')).toHaveLength(0)
    expect(wrapper.get('[data-testid="tool-interaction-actions"]').findAll('button')).toHaveLength(
      2
    )
  })

  it.each([
    'Rejected. Largest estimated parts: messages 24000 tokens, tools 401 tokens',
    'Usage: 401 token'
  ])('shows token counts without inferring HTTP errors from %s', async (content) => {
    const wrapper = mount(MessageBlockError, {
      props: { block: createBlock({ type: 'error', content }) }
    })
    await wrapper.get('button').trigger('click')
    expect(wrapper.text()).toContain(content)
    expect(wrapper.text()).not.toContain('common.error.causeOfError')
  })

  it.each([
    ['HTTP 429 from upstream', 'common.error.error429'],
    ['HTTP 401 Token has expired', 'common.error.error401'],
    ['401 Token has expired', 'common.error.error401']
  ])('expands error details and explanation for %s', async (content, explanation) => {
    const wrapper = mount(MessageBlockError, {
      props: { block: createBlock({ type: 'error', content }) }
    })

    const trigger = wrapper.get('button')
    expect(trigger.attributes('aria-expanded')).toBe('false')
    await trigger.trigger('click')

    expect(trigger.attributes('aria-expanded')).toBe('true')
    expect(wrapper.text()).toContain('common.error.requestFailed')
    expect(wrapper.text()).toContain('common.error.causeOfError')
    expect(wrapper.text()).toContain(content)
    expect(wrapper.text()).toContain(explanation)
  })
})

describe('ChatToolInteractionOverlay custom answer input', () => {
  it('does not submit on Enter while an IME composition is active', async () => {
    const wrapper = mount(ChatToolInteractionOverlay, {
      props: {
        interaction: {
          messageId: 'm1',
          toolCallId: 'tc1',
          actionType: 'question_request',
          toolName: 'deepchat_question',
          toolArgs: '{}',
          block: createBlock({
            action_type: 'question_request',
            status: 'pending',
            extra: { questionText: 'Which one?', questionCustom: true }
          })
        }
      }
    })
    const input = wrapper.get('input[type="text"]')
    await input.setValue('中文')

    await input.trigger('keydown', { key: 'Enter', isComposing: true })
    await input.trigger('keydown', { key: 'Enter', keyCode: 229 })
    expect(wrapper.emitted('respond')).toBeUndefined()

    await input.trigger('keydown', { key: 'Enter' })
    expect(wrapper.emitted('respond')).toEqual([[{ kind: 'question_custom', answerText: '中文' }]])
  })
})
