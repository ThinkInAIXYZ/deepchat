import { flushPromises, mount } from '@vue/test-utils'
import { defineComponent, h } from 'vue'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

const {
  getSearchResultsMock,
  hideReferenceMock,
  showReferenceMock,
  nanoidMock,
  navigateLinkMock,
  ensureMarkdownWorkersMock
} = vi.hoisted(() => ({
  getSearchResultsMock: vi.fn().mockResolvedValue([]),
  hideReferenceMock: vi.fn(),
  showReferenceMock: vi.fn(),
  nanoidMock: vi.fn(),
  navigateLinkMock: vi.fn().mockResolvedValue(true),
  ensureMarkdownWorkersMock: vi.fn().mockResolvedValue(undefined)
}))

const setup = async (props: Record<string, unknown> = {}) => {
  vi.resetModules()

  let customComponents: Record<string, (...args: any[]) => any> = {}
  const setCustomComponentsMock = vi.fn(
    (
      customIdOrComponents: string | Record<string, (...args: any[]) => any>,
      maybeComponents?: Record<string, (...args: any[]) => any>
    ) => {
      customComponents =
        typeof customIdOrComponents === 'string' ? (maybeComponents ?? {}) : customIdOrComponents
    }
  )
  const removeCustomComponentsMock = vi.fn()

  vi.doMock('nanoid', () => ({
    nanoid: nanoidMock
  }))

  vi.doMock('@/stores/reference', () => ({
    useReferenceStore: () => ({
      hideReference: hideReferenceMock,
      showReference: showReferenceMock
    })
  }))

  vi.doMock('@/stores/theme', () => ({
    useThemeStore: () => ({
      isDark: false
    })
  }))

  vi.doMock('@/stores/uiSettingsStore', () => ({
    useUiSettingsStore: () => ({
      formattedCodeFontFamily: 'monospace'
    })
  }))

  vi.doMock('@/lib/markdownWorkerLifecycle', () => ({
    ensureMarkdownWorkers: ensureMarkdownWorkersMock
  }))

  vi.doMock('@api/SessionClient', () => ({
    createSessionClient: vi.fn(() => ({
      getSearchResults: getSearchResultsMock
    }))
  }))

  vi.doMock('@/components/markdown/useMarkdownLinkNavigation', () => ({
    useMarkdownLinkNavigation: () => ({
      navigateLink: navigateLinkMock
    })
  }))

  vi.doMock('markstream-vue', () => {
    const NodeRenderer = defineComponent({
      name: 'NodeRenderer',
      props: {
        final: {
          type: Boolean,
          default: undefined
        },
        codeBlockStream: {
          type: Boolean,
          default: false
        },
        codeBlockProps: { type: Object, default: undefined },
        codeBlockOptions: {
          type: Object,
          default: undefined
        },
        themes: {
          type: Array,
          default: undefined
        },
        mermaidProps: {
          type: Object,
          default: undefined
        },
        customId: {
          type: String,
          default: undefined
        },
        content: {
          type: String,
          default: ''
        },
        parseOptions: {
          type: Object,
          default: undefined
        }
      },
      emits: ['click', 'mouseover', 'mouseout'],
      setup(props, { emit }) {
        return () =>
          h(
            'div',
            {
              'data-testid': 'node-renderer',
              'data-final': String(props.final),
              'data-code-block-stream': String(props.codeBlockStream),
              'data-preview-enabled': String(props.codeBlockProps?.showPreviewButton),
              'data-code-block-overflow': props.codeBlockOptions?.overflow,
              'data-code-block-font-family': props.codeBlockOptions?.fontFamily,
              'data-code-block-themes': props.themes?.join(','),
              'data-mermaid-strict': String(props.mermaidProps?.isStrict),
              'data-custom-id': props.customId,
              'data-content': props.content
            },
            [
              h(
                'a',
                {
                  href: 'https://example.com/link',
                  class: 'link-node',
                  'data-testid': 'rendered-link',
                  onClick: (event: MouseEvent) => emit('click', event)
                },
                'link'
              ),
              h(
                'a',
                {
                  href: '#unmarked-anchor',
                  'data-testid': 'unmarked-anchor',
                  onClick: (event: MouseEvent) => emit('click', event)
                },
                'unmarked anchor'
              ),
              h(
                'span',
                {
                  class: 'reference-node',
                  'data-testid': 'reference-node',
                  onClick: (event: MouseEvent) => emit('click', event),
                  onMouseover: (event: MouseEvent) => emit('mouseover', event),
                  onMouseout: (event: MouseEvent) => emit('mouseout', event)
                },
                '1'
              )
            ]
          )
      }
    })

    return {
      default: NodeRenderer,
      NodeRenderer,
      removeCustomComponents: removeCustomComponentsMock,
      normalizeLanguageIdentifier: (language?: string) => {
        const normalized = language?.trim().toLowerCase() ?? ''
        return normalized === 'zsh' ? 'shell' : normalized === 'plaintext' ? 'plain' : normalized
      },
      setCustomComponents: setCustomComponentsMock
    }
  })

  const MarkdownRenderer = (await import('@/components/markdown/MarkdownRenderer.vue')).default
  const wrapper = mount(MarkdownRenderer, {
    props: {
      content: '```html\n<h1>Hello</h1>\n```',
      ...props
    }
  })

  await flushPromises()

  return {
    wrapper,
    getCustomComponents: () => customComponents,
    setCustomComponentsMock,
    removeCustomComponentsMock
  }
}

describe('MarkdownRenderer', () => {
  beforeEach(() => {
    getSearchResultsMock.mockReset()
    getSearchResultsMock.mockResolvedValue([])
    hideReferenceMock.mockReset()
    showReferenceMock.mockReset()
    nanoidMock.mockReset()
    ensureMarkdownWorkersMock.mockReset()
    ensureMarkdownWorkersMock.mockResolvedValue(undefined)
    navigateLinkMock.mockReset()
    navigateLinkMock.mockImplementation(async (_href: string, event?: MouseEvent | null) => {
      event?.preventDefault()
      return true
    })
    nanoidMock.mockReturnValueOnce('fallback-message').mockReturnValueOnce('fallback-thread')
  })

  afterEach(() => {
    vi.useRealTimers()
  })

  it('suppresses only Markdown image nodes backed by promoted local images', async () => {
    const { wrapper } = await setup({
      hiddenImageSources: ['imgcache://generated.png']
    })
    const parseOptions = wrapper.findComponent({ name: 'NodeRenderer' }).props('parseOptions') as {
      postTransformNodes(nodes: any[]): any[]
    }
    const nodes = [
      {
        type: 'paragraph',
        raw: 'images',
        children: [
          {
            type: 'image',
            raw: '![generated](imgcache://generated.png)',
            src: 'imgcache://generated.png',
            alt: 'generated',
            title: null
          },
          {
            type: 'image',
            raw: '![external](https://example.com/external.png)',
            src: 'https://example.com/external.png',
            alt: 'external',
            title: null
          }
        ]
      }
    ]

    expect(parseOptions.postTransformNodes(nodes)).toEqual([
      {
        type: 'paragraph',
        raw: 'images',
        children: [
          {
            type: 'image',
            raw: '![external](https://example.com/external.png)',
            src: 'https://example.com/external.png',
            alt: 'external',
            title: null
          }
        ]
      }
    ])
  })

  it('retries reference interactions after a search-result request fails', async () => {
    getSearchResultsMock
      .mockRejectedValueOnce(new Error('transient search failure'))
      .mockResolvedValueOnce([{ url: 'https://example.com/reference' }])
    const { wrapper } = await setup({ messageId: 'message-1' })
    const referenceElement = wrapper.get('[data-testid="reference-node"]').element

    referenceElement.dispatchEvent(new MouseEvent('click'))
    await flushPromises()

    expect(navigateLinkMock).not.toHaveBeenCalled()
    expect(showReferenceMock).not.toHaveBeenCalled()

    referenceElement.dispatchEvent(new MouseEvent('mouseover'))
    await flushPromises()

    expect(getSearchResultsMock).toHaveBeenCalledTimes(2)
    expect(showReferenceMock).toHaveBeenCalledOnce()
  })

  it('splits long streaming content into a static prefix and a live tail', async () => {
    const longContent = Array.from(
      { length: 400 },
      (_, index) => `paragraph ${index} of text`
    ).join('\n\n')
    const { wrapper } = await setup({ streaming: true, content: longContent })
    await flushPromises()

    const renderers = wrapper.findAll('[data-testid="node-renderer"]')
    expect(renderers).toHaveLength(2)

    const prefix = renderers[0]
    const tail = renderers[1]
    expect(prefix.attributes('data-final')).toBe('true')
    expect(prefix.attributes('data-custom-id')).toMatch(/::prefix$/)
    expect(tail.attributes('data-final')).toBe('false')
    expect(tail.attributes('data-custom-id')).toMatch(/::tail$/)
    // Prefix + tail together reconstruct the whole document.
    expect(prefix.attributes('data-content') + tail.attributes('data-content')).toBe(longContent)
  })

  it('resets the split when a stream shrinks and restarts', async () => {
    const longContent = Array.from(
      { length: 400 },
      (_, index) => `paragraph ${index} of text`
    ).join('\n\n')
    const { wrapper } = await setup({ streaming: true, content: longContent })
    await flushPromises()
    expect(wrapper.findAll('[data-testid="node-renderer"]')).toHaveLength(2)

    const restartedContent = 'short regenerated answer'
    await wrapper.setProps({ content: restartedContent })
    await flushPromises()

    const renderers = wrapper.findAll('[data-testid="node-renderer"]')
    expect(renderers).toHaveLength(1)
    expect(renderers[0].attributes('data-content')).toBe(restartedContent)
  })
})
