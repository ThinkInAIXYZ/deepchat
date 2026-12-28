import { mount } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { MarkdownLinkContext } from '@/components/markdown/linkTypes'

describe('LinkNode', () => {
  const setup = async (options: { href: string; linkContext?: MarkdownLinkContext }) => {
    vi.resetModules()

    const sidepanelStore = {
      openBrowser: vi.fn(),
      selectFile: vi.fn()
    }

    const sessionStore = {
      sessions: [
        {
          id: 'session-1',
          projectDir: '/repo'
        }
      ],
      activeSessionId: 'session-1',
      activeSession: {
        id: 'session-1',
        projectDir: '/repo'
      }
    }

    vi.doMock('@/stores/ui/sidepanel', () => ({
      useSidepanelStore: () => sidepanelStore
    }))

    vi.doMock('@/stores/ui/session', () => ({
      useSessionStore: () => sessionStore
    }))

    const LinkNode = (await import('@/components/markdown/LinkNode.vue')).default
    const wrapper = mount(LinkNode, {
      props: {
        node: {
          href: options.href
        },
        linkContext:
          options.linkContext ??
          ({
            source: 'chat',
            sessionId: 'session-1'
          } satisfies MarkdownLinkContext)
      },
      slots: {
        default: 'Open link'
      }
    })

    return {
      wrapper,
      sidepanelStore,
      sessionStore
    }
  }

  beforeEach(() => {
    window.api = {
      ...window.api,
      openExternal: vi.fn().mockResolvedValue(undefined)
    }
  })

  afterEach(() => {
    document.body.innerHTML = ''
  })

  it('falls back to node text when markstream does not provide a slot', async () => {
    vi.resetModules()

    const sidepanelStore = {
      openBrowser: vi.fn(),
      selectFile: vi.fn()
    }

    vi.doMock('@/stores/ui/sidepanel', () => ({
      useSidepanelStore: () => sidepanelStore
    }))

    vi.doMock('@/stores/ui/session', () => ({
      useSessionStore: () => ({
        sessions: [],
        activeSessionId: null,
        activeSession: undefined
      })
    }))

    const LinkNode = (await import('@/components/markdown/LinkNode.vue')).default
    const wrapper = mount(LinkNode, {
      props: {
        node: {
          href: './docs/README.md',
          text: 'README.md'
        },
        linkContext: {
          source: 'workspace',
          sessionId: 'session-1',
          sourceFilePath: '/repo/guide.md'
        }
      }
    })

    expect(wrapper.get('a').text()).toBe('README.md')
  })

  it('opens local markdown links in the workspace preview', async () => {
    const deepchatInvoke = window.deepchat.invoke as ReturnType<typeof vi.fn>
    deepchatInvoke.mockImplementation((routeName: string) => {
      if (routeName === 'workspace.resolveMarkdownLinkedFile') {
        return Promise.resolve({
          resolution: {
            path: '/repo/docs/README.md',
            name: 'README.md',
            relativePath: 'docs/README.md',
            workspaceRoot: '/repo'
          }
        })
      }

      return Promise.resolve({})
    })

    const { wrapper, sidepanelStore } = await setup({
      href: './docs/README.md',
      linkContext: {
        source: 'workspace',
        sessionId: 'session-1',
        sourceFilePath: '/repo/guide.md'
      }
    })

    await wrapper.get('a').trigger('click')

    expect(window.deepchat.invoke).toHaveBeenCalledWith('workspace.resolveMarkdownLinkedFile', {
      workspacePath: '/repo',
      href: './docs/README.md',
      sourceFilePath: '/repo/guide.md'
    })
    expect(sidepanelStore.selectFile).toHaveBeenCalledWith('session-1', '/repo/docs/README.md', {
      open: true,
      viewMode: 'preview'
    })
  })

  it('scrolls to anchor fragments containing malformed percent sequences without throwing', async () => {
    const target = document.createElement('div')
    target.id = '100%-done'
    const scrollIntoView = vi.fn()
    target.scrollIntoView = scrollIntoView
    document.body.appendChild(target)

    const { wrapper } = await setup({
      href: '#100%-done'
    })

    await wrapper.get('a').trigger('click')

    expect(scrollIntoView).toHaveBeenCalledWith({ block: 'start' })
  })
})
