import { flushPromises, mount } from '@vue/test-utils'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { defineComponent } from 'vue'

const PREFERRED_OPEN_APP_STORAGE_KEY = 'workspace.openWith.preferredAppId'

const textFilePreview = {
  path: 'C:/repo/src/app.ts',
  relativePath: 'src/app.ts',
  name: 'app.ts',
  mimeType: 'application/typescript',
  kind: 'text',
  content: 'export const app = 1',
  language: 'ts',
  metadata: {
    fileName: 'app.ts',
    fileSize: 18,
    fileCreated: new Date('2024-01-01T00:00:00Z'),
    fileModified: new Date('2024-01-02T00:00:00Z')
  }
} as const

const textFileSession = {
  selectedFilePath: 'C:/repo/src/app.ts',
  selectedDiffPath: null,
  viewMode: 'preview',
  sections: {
    files: true,
    git: false
  }
} as const

describe('WorkspaceViewer', () => {
  afterEach(() => {
    localStorage.clear()
  })

  const setup = async (options?: {
    sessionState?: {
      selectedFilePath: string | null
      selectedDiffPath: string | null
      viewMode: 'preview' | 'code'
      sections: {
        files: boolean
        git: boolean
      }
    }
    props?: Record<string, unknown>
    preferredAppId?: string | null
    fileOpenApps?: Array<{ id: string; name: string; kind: 'editor' | 'terminal' }>
  }) => {
    vi.resetModules()

    const sessionState =
      options?.sessionState ??
      ({
        selectedFilePath: null,
        selectedDiffPath: null,
        viewMode: 'preview',
        sections: {
          files: true,
          git: false
        }
      } as const)

    const sidepanelStore = {
      getSessionState: vi.fn(() => sessionState),
      setViewMode: vi.fn()
    }

    const openFileMock = vi.fn().mockResolvedValue(undefined)
    const openFileWithAppMock = vi.fn().mockResolvedValue(undefined)
    const listFileOpenAppsMock = vi.fn().mockResolvedValue(options?.fileOpenApps ?? [])
    const notifyRenderer = vi.fn()

    if (options?.preferredAppId) {
      localStorage.setItem(PREFERRED_OPEN_APP_STORAGE_KEY, options.preferredAppId)
    } else {
      localStorage.removeItem(PREFERRED_OPEN_APP_STORAGE_KEY)
    }

    vi.doMock('vue-i18n', () => ({
      useI18n: () => ({
        t: (key: string) => key
      })
    }))

    vi.doMock('@/stores/ui/sidepanel', () => ({
      useSidepanelStore: () => sidepanelStore
    }))

    vi.doMock('@iconify/vue', () => ({
      Icon: defineComponent({
        name: 'Icon',
        template: '<span data-testid="icon" />'
      })
    }))

    vi.doMock('@renderer-notifications/rendererNotificationPort', () => ({
      notifyRenderer
    }))

    vi.doMock('@api/WorkspaceClient', () => ({
      createWorkspaceClient: () => ({
        openFile: openFileMock,
        listFileOpenApps: listFileOpenAppsMock,
        openFileWithApp: openFileWithAppMock
      })
    }))

    vi.doMock('@/components/sidepanel/viewer/WorkspaceCodePane.vue', () => ({
      default: defineComponent({
        name: 'WorkspaceCodePane',
        props: {
          source: {
            type: Object,
            required: true
          }
        },
        template: '<div data-testid="code-pane">{{ source.type }}</div>'
      })
    }))

    vi.doMock('@/components/sidepanel/viewer/WorkspacePreviewPane.vue', () => ({
      default: defineComponent({
        name: 'WorkspacePreviewPane',
        props: {
          sessionId: {
            type: String,
            default: undefined
          },
          previewKind: {
            type: String,
            required: true
          }
        },
        template:
          '<div data-testid="preview-pane" :data-session-id="sessionId">{{ previewKind }}</div>'
      })
    }))

    vi.doMock('@/components/sidepanel/viewer/WorkspaceInfoPane.vue', () => ({
      default: defineComponent({
        name: 'WorkspaceInfoPane',
        template: '<div data-testid="info-pane">info</div>'
      })
    }))

    const WorkspaceViewer = (await import('@/components/sidepanel/WorkspaceViewer.vue')).default
    const wrapper = mount(WorkspaceViewer, {
      props: {
        sessionId: 'thread-1',
        filePreview: null,
        gitDiff: null,
        loadingFilePreview: false,
        loadingGitDiff: false,
        isFullscreen: false,
        ...options?.props
      },
      global: {
        stubs: {
          DcButton: defineComponent({
            name: 'Button',
            emits: ['click'],
            template: '<button v-bind="$attrs" @click="$emit(\'click\', $event)"><slot /></button>'
          }),
          DropdownMenu: defineComponent({
            name: 'DropdownMenu',
            template: '<div><slot /></div>'
          }),
          DropdownMenuTrigger: defineComponent({
            name: 'DropdownMenuTrigger',
            template: '<div><slot /></div>'
          }),
          DropdownMenuContent: defineComponent({
            name: 'DropdownMenuContent',
            template: '<div><slot /></div>'
          }),
          DropdownMenuSeparator: defineComponent({
            name: 'DropdownMenuSeparator',
            template: '<div />'
          }),
          DropdownMenuItem: defineComponent({
            name: 'DropdownMenuItem',
            emits: ['select'],
            template: '<button type="button" @click="$emit(\'select\')"><slot /></button>'
          })
        }
      }
    })

    return {
      wrapper,
      sidepanelStore,
      openFileMock,
      openFileWithAppMock,
      listFileOpenAppsMock,
      notifyRenderer
    }
  }

  it('shows preview and code tabs for markdown files', async () => {
    const { wrapper, sidepanelStore } = await setup({
      sessionState: {
        selectedFilePath: 'C:/repo/README.md',
        selectedDiffPath: null,
        viewMode: 'preview',
        sections: {
          files: true,
          git: false
        }
      },
      props: {
        filePreview: {
          path: 'C:/repo/README.md',
          relativePath: 'README.md',
          name: 'README.md',
          mimeType: 'text/markdown',
          kind: 'markdown',
          content: '# Hello',
          language: 'markdown',
          metadata: {
            fileName: 'README.md',
            fileSize: 7,
            fileCreated: new Date('2024-01-01T00:00:00Z'),
            fileModified: new Date('2024-01-02T00:00:00Z')
          }
        }
      }
    })

    expect(wrapper.get('[data-testid="preview-pane"]').text()).toContain('markdown')
    expect(wrapper.get('[data-testid="preview-pane"]').attributes('data-session-id')).toBe(
      'thread-1'
    )

    const codeButton = wrapper
      .findAll('button')
      .find((button) => button.text().includes('artifacts.code'))
    expect(codeButton).toBeTruthy()

    await codeButton!.trigger('click')
    expect(sidepanelStore.setViewMode).toHaveBeenCalledWith('thread-1', 'code')
  })

  it('does not claim a system-default fallback when that open fails', async () => {
    const { wrapper, openFileMock, notifyRenderer } = await setup({
      sessionState: textFileSession,
      props: {
        filePreview: textFilePreview
      },
      preferredAppId: 'vscode',
      fileOpenApps: [{ id: 'cursor', name: 'Cursor', kind: 'editor' }]
    })

    openFileMock.mockRejectedValueOnce(new Error('open failed'))
    await flushPromises()

    const openButton = wrapper
      .findAll('button')
      .find(
        (button) => button.attributes('tooltip') === 'chat.workspace.files.contextMenu.openFile'
      )
    expect(openButton).toBeTruthy()
    await openButton!.trigger('click')
    await flushPromises()

    expect(notifyRenderer).toHaveBeenCalledWith(
      expect.objectContaining({
        kind: 'error',
        code: 'chat.workspace.openFileFailed'
      })
    )
    expect(notifyRenderer).not.toHaveBeenCalledWith(
      expect.objectContaining({
        code: 'chat.workspace.preferredAppUnavailable'
      })
    )

    wrapper.unmount()
  })

  it('remembers a preferred app only after a successful launch', async () => {
    const { wrapper, openFileWithAppMock } = await setup({
      sessionState: textFileSession,
      props: {
        filePreview: textFilePreview
      },
      fileOpenApps: [{ id: 'cursor', name: 'Cursor', kind: 'editor' }]
    })

    await flushPromises()

    const openInAppButton = wrapper
      .findAll('button')
      .find((button) => button.text().includes('chat.workspace.files.contextMenu.openInApp'))
    expect(openInAppButton).toBeTruthy()
    await openInAppButton!.trigger('click')
    await flushPromises()

    expect(openFileWithAppMock).toHaveBeenCalledWith('C:/repo/src/app.ts', 'cursor')
    expect(localStorage.getItem(PREFERRED_OPEN_APP_STORAGE_KEY)).toBe('cursor')

    wrapper.unmount()
  })
})
