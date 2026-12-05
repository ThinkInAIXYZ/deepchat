import { flushPromises, mount } from '@vue/test-utils'
import { defineComponent, nextTick, onMounted, onUnmounted } from 'vue'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import MessageItemAssistant from '@/components/message/MessageItemAssistant.vue'
import type {
  DisplayAssistantMessage,
  DisplayAssistantMessageBlock
} from '@/features/chat-page/model/displayMessage'

const memoryActivity = vi.hoisted(() => ({
  enabled: false,
  openTurnMemories: vi.fn(),
  rememberSelection: vi.fn()
}))
const notifyRenderer = vi.hoisted(() => vi.fn())
const configClient = vi.hoisted(() => ({
  getSetting: vi.fn(async () => true),
  setSetting: vi.fn(async () => undefined)
}))

vi.mock('vue-i18n', () => ({
  useI18n: () => ({
    t: (key: string) => key
  })
}))

vi.mock('@/stores/ui/memoryActivity', () => ({
  useMemoryActivityStore: () => memoryActivity
}))

vi.mock('@renderer-notifications/rendererNotificationPort', () => ({
  notifyRenderer
}))

vi.mock('@api/DeviceClient', () => ({
  createDeviceClient: () => ({
    copyText: vi.fn()
  })
}))

vi.mock('@api/ConfigClient', () => ({
  createConfigClient: () => configClient
}))

vi.mock('@/lib/markdownWorkerLifecycle', () => ({
  ensureMarkdownWorkers: async () => undefined
}))

vi.mock('@/stores/uiSettingsStore', () => ({
  useUiSettingsStore: () => ({})
}))

vi.mock('@/stores/theme', () => ({
  useThemeStore: () => ({
    isDark: false
  })
}))

vi.mock('@dc-ui/components/button', () => ({
  DcButton: defineComponent({
    name: 'Button',
    template: '<button type="button"><slot /></button>'
  })
}))

vi.mock('@shadcn/components/ui/dialog', () => ({
  Dialog: defineComponent({
    name: 'Dialog',
    template: '<div><slot /></div>'
  }),
  DialogContent: defineComponent({
    name: 'DialogContent',
    template: '<div><slot /></div>'
  }),
  DialogDescription: defineComponent({
    name: 'DialogDescription',
    template: '<div><slot /></div>'
  }),
  DialogFooter: defineComponent({
    name: 'DialogFooter',
    template: '<div><slot /></div>'
  }),
  DialogHeader: defineComponent({
    name: 'DialogHeader',
    template: '<div><slot /></div>'
  }),
  DialogTitle: defineComponent({
    name: 'DialogTitle',
    template: '<div><slot /></div>'
  })
}))

vi.mock('@shadcn/components/ui/context-menu', () => ({
  ContextMenu: defineComponent({
    name: 'ContextMenu',
    template: '<div><slot /></div>'
  }),
  ContextMenuContent: defineComponent({
    name: 'ContextMenuContent',
    template: '<div><slot /></div>'
  }),
  ContextMenuItem: defineComponent({
    name: 'ContextMenuItem',
    template: '<div><slot /></div>'
  }),
  ContextMenuSeparator: defineComponent({
    name: 'ContextMenuSeparator',
    template: '<div />'
  }),
  ContextMenuTrigger: defineComponent({
    name: 'ContextMenuTrigger',
    template: '<div><slot /></div>'
  })
}))

const componentStub = (name: string) =>
  defineComponent({
    name,
    template: '<div><slot /></div>'
  })

const createMessage = (
  status: 'sent' | 'pending' | 'error',
  content: DisplayAssistantMessage['content'],
  overrides: Partial<DisplayAssistantMessage> = {}
): DisplayAssistantMessage => ({
  id: 'm1',
  role: 'assistant',
  timestamp: 1,
  updatedAt: 1,
  avatar: '',
  name: 'Assistant',
  model_name: 'GPT-4',
  model_id: 'gpt-4',
  model_provider: 'openai',
  status,
  error: '',
  usage: {
    context_usage: 0,
    tokens_per_second: 0,
    total_tokens: 0,
    generation_time: 0,
    first_token_time: 0,
    reasoning_start_time: 0,
    reasoning_end_time: 0,
    input_tokens: 0,
    output_tokens: 0
  },
  conversationId: 's1',
  is_variant: 0,
  orderSeq: 1,
  content,
  ...overrides
})

const createVideoLikeImageBlock = (
  overrides: Partial<DisplayAssistantMessageBlock> = {}
): DisplayAssistantMessageBlock => ({
  type: 'image',
  status: 'success',
  timestamp: 1,
  image_data: {
    data: 'https://example.com/sample.png',
    mimeType: 'image/png'
  },
  ...overrides
})

const createThinkingBlock = (
  overrides: Partial<DisplayAssistantMessageBlock> = {}
): DisplayAssistantMessageBlock => ({
  type: 'reasoning_content',
  content: 'thinking',
  status: 'success',
  timestamp: 1,
  ...overrides
})

const createToolCallBlock = (
  overrides: Partial<DisplayAssistantMessageBlock> = {}
): DisplayAssistantMessageBlock => ({
  type: 'tool_call',
  status: 'success',
  timestamp: 2,
  tool_call: {
    id: 'tc1',
    name: 'read_file'
  },
  ...overrides
})

describe('MessageItemAssistant', () => {
  beforeEach(() => {
    memoryActivity.enabled = false
    memoryActivity.openTurnMemories.mockClear()
    memoryActivity.rememberSelection.mockClear()
    notifyRenderer.mockClear()
  })

  const global = {
    stubs: {
      ModelIcon: componentStub('ModelIcon'),
      MessageInfo: componentStub('MessageInfo'),
      MessageBlockContent: defineComponent({
        name: 'MessageBlockContent',
        props: {
          disableMarkdownVirtualization: {
            type: Boolean,
            default: false
          },
          hiddenMarkdownImageSources: {
            type: Array,
            default: undefined
          }
        },
        template:
          '<div data-testid="message-block-content" :data-disable-markdown-virtualization="String(disableMarkdownVirtualization)" :data-hidden-image-sources="hiddenMarkdownImageSources?.join(\',\')"><slot /></div>'
      }),
      MessageBlockThink: componentStub('MessageBlockThink'),
      MessageBlockSearch: defineComponent({
        name: 'MessageBlockSearch',
        template: '<div data-testid="search-block" />'
      }),
      MessageBlockToolCall: componentStub('MessageBlockToolCall'),
      MessageBlockError: componentStub('MessageBlockError'),
      MessageBlockQuestionRequest: componentStub('MessageBlockQuestionRequest'),
      MessageToolbar: componentStub('MessageToolbar'),
      MessageBlockAction: componentStub('MessageBlockAction'),
      MessageBlockImage: componentStub('MessageBlockImage'),
      MessageBlockVideo: defineComponent({
        name: 'MessageBlockVideo',
        props: {
          block: {
            type: Object,
            required: false
          }
        },
        template: '<div data-testid="video-block" />'
      }),
      MessageBlockAudio: componentStub('MessageBlockAudio'),
      MessageBlockActivityGroup: defineComponent({
        name: 'MessageBlockActivityGroup',
        props: {
          blocks: {
            type: Array,
            required: true
          }
        },
        template:
          '<div data-testid="activity-group" :data-block-count="String(blocks.length)">activity</div>'
      })
    }
  }

  it('passes promoted local image sources to content blocks for Markdown deduplication', () => {
    const wrapper = mount(MessageItemAssistant, {
      props: {
        message: createMessage('sent', [
          createVideoLikeImageBlock({
            image_data: {
              data: 'imgcache://generated.png',
              mimeType: 'image/png'
            }
          }),
          createVideoLikeImageBlock({
            image_data: {
              data: 'https://example.com/remote.png',
              mimeType: 'image/png'
            }
          }),
          {
            type: 'content',
            content: '![generated](imgcache://generated.png)',
            status: 'success',
            timestamp: 2
          }
        ]),
        isCapturingImage: false
      },
      global
    })

    expect(
      wrapper.get('[data-testid="message-block-content"]').attributes('data-hidden-image-sources')
    ).toBe('imgcache://generated.png')
  })

  it.each(['MessageBlockThink', 'MessageBlockToolCall'])(
    'keeps a manually toggled %s in place after the reply finishes and on collapse',
    async (componentName) => {
      const blocks = [createThinkingBlock({ id: 'think-1' }), createToolCallBlock()]
      const wrapper = mount(MessageItemAssistant, {
        props: {
          message: createMessage('pending', blocks),
          isCapturingImage: false,
          isStreamingMessage: true
        },
        global
      })
      const expandedBlock = wrapper.findComponent({ name: componentName })
      const originalElement = expandedBlock.element
      expandedBlock.vm.$emit('manual-toggle', true)

      await wrapper.setProps({
        message: createMessage('sent', blocks),
        isStreamingMessage: false
      })

      expect(wrapper.findComponent({ name: componentName }).element).toBe(originalElement)
      expect(wrapper.find('[data-testid="activity-group"]').exists()).toBe(false)
      expect(wrapper.findComponent({ name: 'MessageBlockThink' }).exists()).toBe(true)
      expect(wrapper.findComponent({ name: 'MessageBlockToolCall' }).exists()).toBe(true)

      await wrapper.setProps({
        message: createMessage('sent', [createVideoLikeImageBlock(), ...blocks])
      })
      expect(wrapper.findComponent({ name: componentName }).element).toBe(originalElement)

      expandedBlock.vm.$emit('manual-toggle', false)
      await nextTick()

      expect(wrapper.findComponent({ name: componentName }).element).toBe(originalElement)
      expect(wrapper.find('[data-testid="activity-group"]').exists()).toBe(false)
    }
  )

  it.each(['thinking', 'tool', 'mcp-tool', 'plan'])(
    'keeps grouped %s details in place and restores disclosure state when the group reopens',
    async (kind) => {
      const selectedBlock = kind === 'thinking' ? createThinkingBlock() : createToolCallBlock()
      if (kind === 'plan') {
        selectedBlock.tool_call = {
          id: 'plan-1',
          name: 'update_plan',
          params: '{"plan":[{"step":"Inspect code","status":"completed"}]}',
          response: '{}'
        }
      }
      if (kind === 'mcp-tool') {
        selectedBlock.tool_call!.mcpResult = {
          schemaVersion: 1,
          serverId: 'server-id',
          configGeneration: 1,
          bindingHash: 'binding-hash',
          toolName: 'read_file',
          app: {
            schemaVersion: 1,
            serverId: 'server-id',
            configGeneration: 1,
            bindingHash: 'binding-hash',
            serverName: 'files',
            toolName: 'read_file',
            resourceUri: 'ui://files/index.html',
            resourceMimeType: 'text/html;profile=mcp-app'
          }
        }
      }
      const blocks: DisplayAssistantMessageBlock[] = [
        { type: 'content', content: 'Before activity', status: 'success', timestamp: 0 },
        selectedBlock,
        createToolCallBlock({ tool_call: { id: 'other-tool', name: 'other' } })
      ]
      const wrapper = mount(MessageItemAssistant, {
        attachTo: document.body,
        props: {
          message: createMessage('sent', blocks),
          isCapturingImage: false
        },
        global: {
          ...global,
          stubs: {
            ...global.stubs,
            MessageBlockActivityGroup: false,
            MessageBlockThink: false,
            MessageBlockToolCall: false,
            NodeRenderer: componentStub('NodeRenderer'),
            CodeBlockNode: componentStub('CodeBlockNode'),
            McpAppView: defineComponent({ template: '<div data-testid="mcp-app-view" />' })
          }
        }
      })
      await flushPromises()
      const appElement =
        kind === 'mcp-tool' ? wrapper.get('[data-testid="mcp-app-view"]').element : undefined
      const groupElement = wrapper.get('[data-testid="activity-group"]').element
      await wrapper.get('[data-testid="activity-group-toggle"]').trigger('click')
      await flushPromises()
      const componentName = kind === 'thinking' ? 'MessageBlockThink' : 'MessageBlockToolCall'
      const groupedBlock = wrapper
        .getComponent({ name: 'MessageBlockActivityGroup' })
        .getComponent({ name: componentName })
      const groupedTrigger = groupedBlock.get<HTMLButtonElement>('button[aria-expanded]')
      groupedTrigger.element.focus()
      await groupedTrigger.trigger('click')
      await flushPromises()

      const expanded = wrapper.getComponent({ name: componentName })
      expect(expanded.get('button[aria-expanded]').attributes('aria-expanded')).toBe('true')
      expect(expanded.element).toBe(groupedBlock.element)
      expect(expanded.element.closest('[data-testid="activity-group"]')).toBe(groupElement)
      expect(
        wrapper.getComponent({ name: 'MessageBlockActivityGroup' }).props('blocks')
      ).toHaveLength(2)
      expect(document.activeElement).toBe(expanded.get('button[aria-expanded]').element)
      if (kind === 'thinking') {
        expect(configClient.setSetting).toHaveBeenCalledWith('think_collapse', false)
      }

      await wrapper.setProps({
        message: createMessage('sent', [
          ...blocks,
          { type: 'content', content: 'Answer', status: 'success', timestamp: 3 }
        ])
      })
      await flushPromises()
      expect(wrapper.getComponent({ name: componentName }).element).toBe(groupedBlock.element)
      expect(expanded.get('button[aria-expanded]').attributes('aria-expanded')).toBe('true')
      if (kind === 'mcp-tool') {
        expect(wrapper.get('[data-testid="mcp-app-view"]').element).toBe(appElement)
      }

      const groupTrigger = wrapper.get<HTMLButtonElement>('[data-testid="activity-group-toggle"]')
      groupTrigger.element.focus()
      await groupTrigger.trigger('click')
      await vi.waitFor(() => {
        expect(wrapper.find('[data-testid="activity-group-body"]').exists()).toBe(false)
      })
      expect(wrapper.get('[data-testid="activity-group"]').element).toBe(groupElement)
      expect(document.activeElement).toBe(groupTrigger.element)
      await groupTrigger.trigger('click')
      await flushPromises()

      const restored = wrapper.getComponent({ name: componentName })
      expect(restored.get('button[aria-expanded]').attributes('aria-expanded')).toBe('true')
      expect(restored.element.closest('[data-testid="activity-group"]')).toBe(groupElement)
      if (kind === 'mcp-tool') {
        expect(wrapper.get('[data-testid="mcp-app-view"]').element).toBe(appElement)
      }

      const restoredTrigger = restored.get<HTMLButtonElement>('button[aria-expanded]')
      restoredTrigger.element.focus()
      await restoredTrigger.trigger('click')
      await nextTick()
      expect(wrapper.find('[data-testid="tool-call-details"]').exists()).toBe(false)
      expect(
        wrapper.getComponent({ name: 'MessageBlockActivityGroup' }).props('blocks')
      ).toHaveLength(2)
      expect(document.activeElement).toBe(restoredTrigger.element)

      await groupTrigger.trigger('click')
      await vi.waitFor(() => {
        expect(wrapper.find('[data-testid="activity-group-body"]').exists()).toBe(false)
      })
      // A saved per-call choice wins over a later global thinking preference.
      if (kind === 'thinking') configClient.getSetting.mockResolvedValueOnce(false)
      await groupTrigger.trigger('click')
      await flushPromises()
      expect(
        wrapper
          .getComponent({ name: componentName })
          .get('button[aria-expanded]')
          .attributes('aria-expanded')
      ).toBe('false')
      expect(wrapper.get('[data-testid="activity-group"]').element).toBe(groupElement)
      wrapper.unmount()
    }
  )

  it('does not remount an MCP App when live activity becomes grouped', async () => {
    let appMountCount = 0
    let appUnmountCount = 0
    const ToolCallStub = defineComponent({
      name: 'MessageBlockToolCall',
      props: {
        renderMode: {
          type: String,
          default: 'full'
        }
      },
      setup(componentProps) {
        onMounted(() => {
          if (componentProps.renderMode === 'app-only') {
            appMountCount += 1
          }
        })
        onUnmounted(() => {
          if (componentProps.renderMode === 'app-only') {
            appUnmountCount += 1
          }
        })
        return {}
      },
      template: '<div :data-render-mode="renderMode" />'
    })
    const appBlock = createToolCallBlock({
      tool_call: {
        id: 'tc-app',
        name: 'render_chart',
        mcpResult: {
          schemaVersion: 1,
          serverId: 'server-id',
          configGeneration: 1,
          bindingHash: 'binding-hash',
          toolName: 'render_chart',
          app: {
            schemaVersion: 1,
            serverId: 'server-id',
            configGeneration: 1,
            bindingHash: 'binding-hash',
            serverName: 'charts',
            toolName: 'render_chart',
            resourceUri: 'ui://chart/index.html',
            resourceMimeType: 'text/html;profile=mcp-app'
          }
        }
      }
    })
    const wrapper = mount(MessageItemAssistant, {
      props: {
        message: createMessage('sent', [createThinkingBlock(), appBlock]),
        isCapturingImage: false,
        isStreamingMessage: true
      },
      global: {
        ...global,
        stubs: {
          ...global.stubs,
          MessageBlockToolCall: ToolCallStub
        }
      }
    })

    expect(appMountCount).toBe(1)
    expect(wrapper.findAll('[data-render-mode="app-only"]')).toHaveLength(1)

    await wrapper.setProps({ isStreamingMessage: false })

    expect(wrapper.find('[data-testid="activity-group"]').exists()).toBe(true)
    expect(wrapper.findAll('[data-render-mode="app-only"]')).toHaveLength(1)
    expect(appMountCount).toBe(1)
    expect(appUnmountCount).toBe(0)
  })

  it('projects a guard stop from metadata and continues without showing the raw error', async () => {
    const wrapper = mount(MessageItemAssistant, {
      props: {
        message: createMessage(
          'error',
          [
            {
              type: 'error',
              status: 'error',
              timestamp: 1,
              content: 'Agent stopped after four identical tool batches produced no progress.'
            }
          ],
          { runStopReason: 'no_progress' }
        ),
        isCapturingImage: false,
        allowGuardStopContinue: true
      },
      global
    })

    expect(wrapper.find('[data-testid="guard-stop-banner"]').exists()).toBe(true)
    expect(wrapper.text()).toContain('chat.guardStop.noProgress')
    expect(wrapper.findComponent({ name: 'MessageBlockError' }).exists()).toBe(false)

    await wrapper.find('[data-testid="guard-stop-continue"]').trigger('click')
    expect(wrapper.emitted('continue')).toEqual([['s1', 'm1']])
  })

  describe('resolved permission projection', () => {
    const createPermissionActionBlock = (
      status: DisplayAssistantMessageBlock['status'],
      toolCallId = 'tc1'
    ): DisplayAssistantMessageBlock => ({
      type: 'action',
      action_type: 'tool_call_permission',
      status,
      timestamp: 1,
      tool_call: { id: toolCallId, name: 'run_command' }
    })

    const ToolCallStub = defineComponent({
      name: 'MessageBlockToolCall',
      props: {
        permissionStatus: {
          type: String,
          default: undefined
        }
      },
      template:
        '<div data-testid="tool-call-stub" :data-permission-status="permissionStatus ?? \'\'" />'
    })

    const mountWith = (content: DisplayAssistantMessageBlock[]) =>
      mount(MessageItemAssistant, {
        props: {
          message: createMessage('pending', content),
          isCapturingImage: false,
          isInGeneratingThread: true
        },
        global: {
          ...global,
          stubs: {
            ...global.stubs,
            MessageBlockToolCall: ToolCallStub
          }
        }
      })

    it('merges the outcome only into the tool call with the matching id', () => {
      const wrapper = mountWith([
        createPermissionActionBlock('granted', 'tc2'),
        createToolCallBlock({ tool_call: { id: 'tc1', name: 'run_command' } }),
        createToolCallBlock({ tool_call: { id: 'tc2', name: 'write_file' } })
      ])

      expect(wrapper.findComponent({ name: 'MessageBlockAction' }).exists()).toBe(false)
      const stubs = wrapper.findAll('[data-testid="tool-call-stub"]')
      expect(stubs).toHaveLength(2)
      expect(stubs[0].attributes('data-permission-status')).toBe('')
      expect(stubs[1].attributes('data-permission-status')).toBe('granted')
    })

    it('keeps pending permission action blocks visible and unmerged', () => {
      const wrapper = mountWith([
        createPermissionActionBlock('pending'),
        createToolCallBlock({ tool_call: { id: 'tc1', name: 'run_command' } })
      ])

      expect(wrapper.findComponent({ name: 'MessageBlockAction' }).exists()).toBe(true)
      expect(
        wrapper.find('[data-testid="tool-call-stub"]').attributes('data-permission-status')
      ).toBe('')
    })
  })
})
