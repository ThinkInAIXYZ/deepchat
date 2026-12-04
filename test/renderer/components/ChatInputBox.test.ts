import { describe, expect, it, vi, beforeEach } from 'vitest'
import { flushPromises, mount } from '@vue/test-utils'
import { defineComponent, inject, ref, nextTick } from 'vue'
import { Schema } from '@tiptap/pm/model'
import { EditorState } from '@tiptap/pm/state'
import { closeHistory, history, undo } from '@tiptap/pm/history'
import { CHAT_INPUT_WORKSPACE_ITEM_MIME } from '@/lib/chatInputWorkspaceReference'
import { SESSION_REFERENCE_DRAG_TYPE } from '@shared/sessionReferences'
import { createSessionReferenceElement } from '@/lib/sessionReferenceClipboard'
import {
  ATTACHMENT_NODE_CONTEXT,
  type AttachmentNodeContext
} from '@/components/chat/nodes/symbols'

const handlePasteMock = vi.fn().mockResolvedValue(undefined)
const handleDropMock = vi.fn().mockResolvedValue(undefined)
const openFilePickerMock = vi.fn()
const deleteFileMock = vi.fn()
const updateFileMock = vi.fn()
const insertContentMock = vi.fn()
const selectedFilesRef = ref<any[]>([])
const activeSkillsRef = ref<string[]>([])
const pendingSkillsRef = ref<string[]>([])
const sessionActiveSkillsRef = ref<string[]>([])
const sessionActiveSkillsLoadingRef = ref(false)
const sessionActiveSkillRemovingRef = ref<string | null>(null)
const activateSkillMock = vi.fn().mockResolvedValue(undefined)
const deactivateSkillMock = vi.fn().mockResolvedValue(undefined)
const removeSessionActiveSkillMock = vi.fn().mockResolvedValue(undefined)
const notifyRendererMock = vi.hoisted(() => vi.fn())
const resolveReferenceMock = vi.hoisted(() => vi.fn())
vi.mock('@api/SessionClient', () => ({
  createSessionClient: () => ({ resolveReference: resolveReferenceMock })
}))
const closeDialogMock = vi.fn()
const getOcrRuntimeStatusMock = vi.fn()
const isSuggestionMenuOpenRef = ref(false)
const hasSelectableSuggestionsRef = ref(false)

function createDeferred<T>() {
  let resolve!: (value: T) => void
  const promise = new Promise<T>((innerResolve) => {
    resolve = innerResolve
  })
  return { promise, resolve }
}

const useChatInputMentionsMock = vi.fn((_options?: unknown) => ({
  atSuggestion: {},
  slashSuggestion: {},
  dialogState: ref(null),
  submitDialog: vi.fn(),
  closeDialog: closeDialogMock,
  isSuggestionMenuOpen: isSuggestionMenuOpenRef,
  hasSelectableSuggestions: hasSelectableSuggestionsRef,
  suggestionAttributes: ref({}),
  shouldSuppressSubmit: vi.fn(() => false)
}))
const useSkillsDataMock = vi.fn((_conversationId?: unknown, _agentId?: unknown) => ({
  skills: ref([]),
  activeSkills: activeSkillsRef,
  activeCount: ref(0),
  activeSkillItems: ref([]),
  composerActiveSkills: activeSkillsRef,
  composerActiveCount: ref(0),
  composerActiveSkillItems: ref([]),
  availableSkills: ref([]),
  loading: ref(false),
  pendingSkills: pendingSkillsRef,
  sessionActiveSkills: sessionActiveSkillsRef,
  sessionActiveSkillsLoading: sessionActiveSkillsLoadingRef,
  sessionActiveSkillRemoving: sessionActiveSkillRemovingRef,
  loadActiveSkills: vi.fn(),
  toggleSkill: vi.fn(),
  activateSkill: activateSkillMock,
  deactivateSkill: deactivateSkillMock,
  consumePendingSkills: consumePendingSkillsMock,
  clearPendingSkills: clearPendingSkillsMock,
  removeSessionActiveSkill: removeSessionActiveSkillMock
}))
let lastEditorOptions: any = null
let lastEditorInstance: any = null
let mockEditorText = ''
let mockEditorJson: any = { type: 'doc', content: [{ type: 'paragraph' }] }
const consumePendingSkillsMock = vi.fn(() => {
  const copied = [...pendingSkillsRef.value]
  pendingSkillsRef.value = []
  return copied
})
const clearPendingSkillsMock = vi.fn(() => {
  pendingSkillsRef.value = []
})

vi.mock('@tiptap/vue-3', () => {
  class MockEditor {
    public commands = {
      setContent: vi.fn()
    }
    public commandMock = vi.fn()
    public state = {
      doc: {
        content: {
          size: 0
        },
        textBetween: vi.fn(() => ''),
        descendants: vi.fn(),
        forEach: vi.fn(),
        firstChild: null,
        nodeAt: vi.fn(() => null)
      },
      selection: {
        from: 0,
        to: 0
      },
      tr: (() => {
        const tr: any = {
          meta: {},
          setSelection: vi.fn(() => tr),
          delete: vi.fn(() => tr),
          setMeta: vi.fn((key: string, value: unknown) => {
            tr.meta[key] = value
            return tr
          }),
          getMeta: vi.fn((key: string) => tr.meta[key])
        }
        return tr
      })()
    }
    public view = {
      pasteHTML: vi.fn(),
      dispatch: vi.fn((tr: any) => {
        this.commandMock(tr)
        lastEditorOptions?.onUpdate?.({ editor: this, transaction: tr })
      }),
      updateState: vi.fn()
    }
    public setEditable = vi.fn()
    constructor(options: any) {
      lastEditorOptions = options
      lastEditorInstance = this
    }
    getText() {
      return mockEditorText
    }
    getJSON() {
      return mockEditorJson
    }
    chain() {
      const api = {
        focus: () => api,
        scrollIntoView: () => api,
        setTextSelection: vi.fn(() => api),
        insertContent: (content: string) => {
          insertContentMock(content)
          lastEditorOptions?.onTransaction?.({ transaction: { docChanged: true } })
          return api
        },
        insertContentAt: vi.fn((...args: any[]) => {
          this.commandMock({ command: 'insertContentAt', args })
          return api
        }),
        deleteRange: vi.fn(() => api),
        run: () => true,
        setHardBreak: () => ({
          scrollIntoView: () => ({
            run: () => true
          })
        })
      }
      return {
        ...api
      }
    }
    destroy() {}
  }

  return {
    Editor: MockEditor,
    EditorContent: defineComponent({
      name: 'EditorContent',
      template: '<div data-testid="editor-content"></div>'
    })
  }
})

vi.mock('@tiptap/core', () => ({
  Node: {
    create: vi.fn((config: any) => config || {})
  },
  mergeAttributes: (...attrs: any[]) => Object.assign({}, ...attrs)
}))
vi.mock('@tiptap/extension-mention', () => ({
  default: {
    configure: () => ({}),
    extend: () => ({
      configure: () => ({})
    })
  }
}))
vi.mock('@tiptap/extension-document', () => ({ default: {} }))
vi.mock('@tiptap/extension-paragraph', () => ({ default: {} }))
vi.mock('@tiptap/extension-text', () => ({ default: {} }))
vi.mock('@tiptap/extension-placeholder', () => ({ default: { configure: () => ({}) } }))
vi.mock('@tiptap/extension-hard-break', () => ({ default: { extend: () => ({}) } }))
vi.mock('@tiptap/extension-history', () => ({ default: {} }))
vi.mock('@tiptap/pm/state', async (importOriginal) => ({
  ...(await importOriginal<typeof import('@tiptap/pm/state')>()),
  TextSelection: { atEnd: () => ({}) }
}))

vi.mock('@/components/chat/composables/useChatInputFiles', () => ({
  useChatInputFiles: () => ({
    selectedFiles: selectedFilesRef,
    handleFileSelect: vi.fn(),
    handlePaste: handlePasteMock,
    handleDrop: handleDropMock,
    deleteFile: deleteFileMock,
    updateFile: updateFileMock,
    clearFiles: vi.fn(),
    handlePromptFiles: vi.fn(),
    openFilePicker: openFilePickerMock
  })
}))

vi.mock('@/components/chat/composables/useChatInputMentions', () => ({
  useChatInputMentions: (options: unknown) => useChatInputMentionsMock(options)
}))

vi.mock('@/components/chat-input/composables/useSkillsData', () => ({
  useSkillsData: (conversationId: unknown, agentId: unknown) =>
    useSkillsDataMock(conversationId, agentId)
}))

vi.mock('@/stores/mcp', () => ({
  useMcpStore: () => ({
    mcpEnabled: false
  })
}))

vi.mock('@/components/chat-input/McpIndicator.vue', () => ({
  default: defineComponent({
    name: 'McpIndicator',
    template: '<div data-testid="mcp-indicator"></div>'
  })
}))

vi.mock('@api/OcrClient', () => ({
  createOcrClient: () => ({
    getRuntimeStatus: getOcrRuntimeStatusMock
  })
}))

vi.mock('@renderer-notifications/rendererNotificationPort', () => ({
  notifyRenderer: notifyRendererMock
}))

vi.mock('vue-i18n', () => ({
  useI18n: () => ({
    t: (key: string) => key
  })
}))

describe('ChatInputBox attachments', () => {
  beforeEach(() => {
    vi.clearAllMocks()
    selectedFilesRef.value = []
    activeSkillsRef.value = []
    pendingSkillsRef.value = []
    sessionActiveSkillsRef.value = []
    sessionActiveSkillsLoadingRef.value = false
    sessionActiveSkillRemovingRef.value = null
    lastEditorOptions = null
    lastEditorInstance = null
    mockEditorText = ''
    mockEditorJson = { type: 'doc', content: [{ type: 'paragraph' }] }
    closeDialogMock.mockClear()
    getOcrRuntimeStatusMock.mockReset()
    isSuggestionMenuOpenRef.value = false
    hasSelectableSuggestionsRef.value = false
    Object.assign(((window as any).api ??= {}), {
      toRelativePath: vi.fn((filePath: string, basePath?: string) => {
        if (typeof filePath !== 'string' || typeof basePath !== 'string') {
          return filePath
        }

        const normalize = (value: string) => value.replace(/\\/g, '/').replace(/\/+$/, '').trim()
        const normalizedFilePath = normalize(filePath)
        const normalizedBasePath = normalize(basePath)

        if (!normalizedBasePath) {
          return filePath
        }

        if (normalizedFilePath === normalizedBasePath) {
          return ''
        }

        const basePrefix = `${normalizedBasePath}/`
        if (normalizedFilePath.startsWith(basePrefix)) {
          return normalizedFilePath.slice(basePrefix.length)
        }

        return filePath
      })
    })
  })

  const mountComponent = async (options?: { files?: any[]; agentId?: string }) => {
    const ChatInputBox = (await import('@/components/chat/ChatInputBox.vue')).default
    return mount(ChatInputBox, {
      props: {
        modelValue: '',
        files: options?.files ?? [],
        agentId: options?.agentId
      },
      global: {
        stubs: {
          CommandInputDialog: true
        }
      }
    })
  }

  it('passes a reactive Agent scope to Skill picker data and mentions', async () => {
    const wrapper = await mountComponent({ agentId: 'agent-b' })
    const skillsAgentId = useSkillsDataMock.mock.calls.at(-1)?.[1] as { value: string } | undefined
    const mentionOptions = useChatInputMentionsMock.mock.calls.at(-1)?.[0] as
      | { agentId: { value: string } }
      | undefined

    expect(skillsAgentId?.value).toBe('agent-b')
    expect(mentionOptions?.agentId.value).toBe('agent-b')

    await wrapper.setProps({ agentId: 'agent-a' })

    expect(skillsAgentId?.value).toBe('agent-a')
    expect(mentionOptions?.agentId.value).toBe('agent-a')
  })

  it('retains known OCR availability while refreshing and reuses a short-lived snapshot', async () => {
    let attachmentContext: AttachmentNodeContext | undefined
    const Probe = defineComponent({
      setup() {
        attachmentContext = inject(ATTACHMENT_NODE_CONTEXT)
        return () => null
      }
    })
    const unavailable = {
      status: 'unavailable',
      reason: 'service_closed',
      lightOcrVersion: '0.5.5',
      bundleId: 'test-bundle'
    } as const
    const available = {
      status: 'available',
      lightOcrVersion: '0.5.5',
      bundleId: 'test-bundle'
    } as const
    const nextStatus = createDeferred<{ availability: typeof available }>()
    const nowSpy = vi.spyOn(Date, 'now').mockReturnValue(1_000)
    getOcrRuntimeStatusMock
      .mockResolvedValueOnce({ availability: unavailable })
      .mockReturnValueOnce(nextStatus.promise)
    const ChatInputBox = (await import('@/components/chat/ChatInputBox.vue')).default
    const wrapper = mount(ChatInputBox, {
      props: { modelValue: '' },
      slots: { toolbar: Probe }
    })
    const context = attachmentContext!

    try {
      await context.refreshOcrAvailability()
      expect(context.ocrAvailability.value).toEqual(unavailable)

      await context.refreshOcrAvailability()
      expect(getOcrRuntimeStatusMock).toHaveBeenCalledOnce()

      nowSpy.mockReturnValue(31_001)
      const refresh = context.refreshOcrAvailability()
      const joinedRefresh = context.refreshOcrAvailability()

      expect(getOcrRuntimeStatusMock).toHaveBeenCalledTimes(2)
      expect(context.ocrAvailability.value).toEqual(unavailable)

      nextStatus.resolve({ availability: available })
      await Promise.all([refresh, joinedRefresh])
      expect(context.ocrAvailability.value).toEqual(available)
    } finally {
      wrapper.unmount()
      nowSpy.mockRestore()
    }
  })

  const dispatchPaste = async (wrapper: Awaited<ReturnType<typeof mountComponent>>, data: any) => {
    const event = new Event('paste', {
      bubbles: true,
      cancelable: true
    })
    Object.defineProperty(event, 'clipboardData', {
      value: data
    })
    const preventDefault = vi.spyOn(event, 'preventDefault')
    const stopPropagation = vi.spyOn(event, 'stopPropagation')

    wrapper.find('.chat-input-editor').element.dispatchEvent(event)
    await nextTick()

    return {
      preventDefault,
      stopPropagation
    }
  }

  it('preserves copy, selection, and focus navigation while editing is disabled', async () => {
    const wrapper = await mountComponent()
    await wrapper.setProps({ editable: false })
    const editor = wrapper.get('[data-testid="chat-input-editor"]').element
    const dispatchKey = (key: string, init: KeyboardEventInit = {}) => {
      const event = new KeyboardEvent('keydown', {
        key,
        bubbles: true,
        cancelable: true,
        ...init
      })
      editor.dispatchEvent(event)
      return event.defaultPrevented
    }

    expect(dispatchKey('Tab')).toBe(false)
    expect(dispatchKey('ArrowLeft', { shiftKey: true })).toBe(false)
    expect(dispatchKey('c', { ctrlKey: true })).toBe(false)
    expect(dispatchKey('a', { metaKey: true })).toBe(false)
    expect(dispatchKey('x')).toBe(true)
    expect(dispatchKey('v', { metaKey: true })).toBe(true)
  })

  it.each(['drop', 'mention'])('blocks submission until a %s reference resolves', async (entry) => {
    const wrapper = await mountComponent()
    await wrapper.setProps({ queueSubmitEnabled: true })
    const deferred = createDeferred<{ reference: object }>()
    resolveReferenceMock.mockReturnValueOnce(deferred.promise)
    const insertReference = vi.fn()
    let resolution: Promise<unknown> | undefined
    if (entry === 'drop') {
      await wrapper.trigger('drop', {
        dataTransfer: { types: [SESSION_REFERENCE_DRAG_TYPE], getData: () => 'source' }
      })
    } else {
      const mentions = useChatInputMentionsMock.mock.calls.at(-1)![0] as {
        resolveSessionReference: (id: string, insert: (reference: object) => void) => Promise<void>
      }
      resolution = mentions.resolveSessionReference('source', insertReference)
    }
    expect((wrapper.vm as any).isResolvingSessionReferences()).toBe(true)
    await wrapper.find('.chat-input-editor').trigger('keydown', { key: 'Enter' })
    await wrapper.find('.chat-input-editor').trigger('keydown', { key: 'Tab' })
    expect(wrapper.emitted('submit')).toBeUndefined()
    expect(wrapper.emitted('queue-submit')).toBeUndefined()
    const reference = {
      sessionId: 'source',
      title: 'Notes',
      projectDir: null,
      tapeIncarnationId: 'tape-1'
    }
    deferred.resolve({ reference })
    await flushPromises()
    expect((wrapper.vm as any).isResolvingSessionReferences()).toBe(false)
    if (entry === 'drop') {
      expect(insertContentMock).toHaveBeenCalledExactlyOnceWith({
        type: 'sessionReference',
        attrs: reference
      })
    } else {
      await resolution
      expect(insertReference).toHaveBeenCalledExactlyOnceWith(reference)
    }
    await wrapper.find('.chat-input-editor').trigger('keydown', { key: 'Enter' })
    expect(wrapper.emitted('submit')).toHaveLength(1)
    wrapper.unmount()
  })

  it.each(['composition-event', 'isComposing', 'keyCode'])(
    'preserves IME confirmation with %s while a reference is resolving',
    async (signal) => {
      const wrapper = await mountComponent()
      await wrapper.setProps({ queueSubmitEnabled: true })
      const deferred = createDeferred<{ reference: object }>()
      resolveReferenceMock.mockReturnValueOnce(deferred.promise)
      await wrapper.trigger('drop', {
        dataTransfer: { types: [SESSION_REFERENCE_DRAG_TYPE], getData: () => 'source' }
      })
      const editor = wrapper.get('[data-testid="editor-content"]')
      if (signal === 'composition-event') await editor.trigger('compositionstart')
      for (const key of ['Enter', 'Tab']) {
        const event = new KeyboardEvent('keydown', {
          key,
          bubbles: true,
          cancelable: true,
          isComposing: signal === 'isComposing',
          keyCode: signal === 'keyCode' ? 229 : 0
        })
        editor.element.dispatchEvent(event)
        expect(event.defaultPrevented).toBe(false)
      }
      expect(wrapper.emitted('submit')).toBeUndefined()
      expect(wrapper.emitted('queue-submit')).toBeUndefined()
      if (signal === 'composition-event') await editor.trigger('compositionend')
      const submit = new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true })
      editor.element.dispatchEvent(submit)
      expect(submit.defaultPrevented).toBe(true)
      expect(wrapper.emitted('submit')).toBeUndefined()
      deferred.resolve({ reference: { sessionId: 'source' } })
      await flushPromises()
      wrapper.unmount()
    }
  )

  it('keeps concurrent drops pending until both references are inserted', async () => {
    const wrapper = await mountComponent()
    const first = createDeferred<{ reference: object }>()
    const second = createDeferred<{ reference: object }>()
    resolveReferenceMock.mockReturnValueOnce(first.promise).mockReturnValueOnce(second.promise)
    for (const id of ['source-a', 'source-b']) {
      await wrapper.trigger('drop', {
        dataTransfer: { types: [SESSION_REFERENCE_DRAG_TYPE], getData: () => id }
      })
    }
    // Resolve in reverse order: one reference's insertion must not cancel the other request.
    second.resolve({ reference: { sessionId: 'source-b' } })
    await flushPromises()
    expect((wrapper.vm as any).isResolvingSessionReferences()).toBe(true)
    await wrapper.find('.chat-input-editor').trigger('keydown', { key: 'Enter' })
    expect(wrapper.emitted('submit')).toBeUndefined()
    first.resolve({ reference: { sessionId: 'source-a' } })
    await flushPromises()
    expect(insertContentMock.mock.calls.map(([node]) => node.attrs.sessionId)).toEqual([
      'source-b',
      'source-a'
    ])
    expect((wrapper.vm as any).isResolvingSessionReferences()).toBe(false)
    expect(notifyRendererMock).not.toHaveBeenCalled()
    await wrapper.find('.chat-input-editor').trigger('keydown', { key: 'Enter' })
    expect(wrapper.emitted('submit')).toHaveLength(1)
    wrapper.unmount()
  })

  it.each(['target', 'document'])(
    'cancels pending references when the %s changes',
    async (change) => {
      const wrapper = await mountComponent()
      const deferred = createDeferred<{ reference: object }>()
      resolveReferenceMock.mockReturnValueOnce(deferred.promise)
      await wrapper.trigger('drop', {
        dataTransfer: { types: [SESSION_REFERENCE_DRAG_TYPE], getData: () => 'source' }
      })
      if (change === 'target') {
        await wrapper.setProps({ sessionId: 'another-session' })
      } else {
        lastEditorOptions.onTransaction({ transaction: { docChanged: true } })
      }
      expect((wrapper.vm as any).isResolvingSessionReferences()).toBe(false)
      const next = createDeferred<{ reference: object }>()
      resolveReferenceMock.mockReturnValueOnce(next.promise)
      await wrapper.trigger('drop', {
        dataTransfer: { types: [SESSION_REFERENCE_DRAG_TYPE], getData: () => 'next-source' }
      })
      deferred.resolve({ reference: { sessionId: 'source' } })
      await flushPromises()
      expect(insertContentMock).not.toHaveBeenCalled()
      expect((wrapper.vm as any).isResolvingSessionReferences()).toBe(true)
      expect(notifyRendererMock).toHaveBeenCalledWith(
        expect.objectContaining({ code: 'chat.sessionReference.targetChanged' })
      )
      next.resolve({ reference: { sessionId: 'next-source' } })
      await flushPromises()
      expect((wrapper.vm as any).isResolvingSessionReferences()).toBe(false)
      expect(insertContentMock).toHaveBeenCalledExactlyOnceWith({
        type: 'sessionReference',
        attrs: { sessionId: 'next-source' }
      })
      wrapper.unmount()
    }
  )

  const sourceReference = {
    sessionId: 'source',
    title: 'Source notes',
    projectDir: '/other-workspace',
    tapeIncarnationId: 'source-tape'
  }
  const referenceClipboard = (html = createSessionReferenceElement(sourceReference).outerHTML) => ({
    files: { length: 0 },
    getData: (format: string) => (format === 'text/html' ? html : '')
  })

  it.each(['target', 'document'])(
    'discards a pending reference paste after its %s changes',
    async (change) => {
      const wrapper = await mountComponent()
      const pending = createDeferred<{ reference: typeof sourceReference }>()
      resolveReferenceMock.mockReturnValueOnce(pending.promise)
      await dispatchPaste(wrapper, referenceClipboard())
      if (change === 'target') await wrapper.setProps({ sessionId: 'new-target' })
      else lastEditorOptions.onTransaction({ transaction: { docChanged: true } })
      pending.resolve({ reference: sourceReference })
      await flushPromises()
      expect(lastEditorInstance.view.pasteHTML).not.toHaveBeenCalled()
      expect((wrapper.vm as any).isResolvingSessionReferences()).toBe(false)
      expect(notifyRendererMock).toHaveBeenCalledWith(
        expect.objectContaining({ code: 'chat.sessionReference.targetChanged' })
      )
      wrapper.unmount()
    }
  )

  it.each(['acp', 'malformed', 'unavailable'])(
    'rejects a reference paste for an %s source or target',
    async (failure) => {
      const wrapper = await mountComponent()
      if (failure === 'acp') await wrapper.setProps({ isAcpSession: true })
      if (failure === 'unavailable') {
        resolveReferenceMock.mockRejectedValueOnce(new Error('Source deleted or reset'))
      }
      await dispatchPaste(
        wrapper,
        referenceClipboard(
          failure === 'malformed' ? '<span data-session-reference>Invalid</span>' : undefined
        )
      )
      await flushPromises()
      expect(lastEditorInstance.view.pasteHTML).not.toHaveBeenCalled()
      expect((wrapper.vm as any).isResolvingSessionReferences()).toBe(false)
      if (failure !== 'unavailable') expect(resolveReferenceMock).not.toHaveBeenCalled()
      expect(notifyRendererMock).toHaveBeenCalledWith(
        expect.objectContaining({
          code: `chat.sessionReference.${failure === 'acp' ? 'unsupported' : 'unavailable'}`
        })
      )
      wrapper.unmount()
    }
  )

  it('inserts workspace references for internal workspace drops', async () => {
    const wrapper = await mountComponent()
    const dataTransfer = {
      types: [CHAT_INPUT_WORKSPACE_ITEM_MIME],
      getData: vi.fn(() =>
        JSON.stringify({
          path: '/repo/src/App.vue',
          isDirectory: false
        })
      )
    } as unknown as DataTransfer

    await wrapper.setProps({
      workspacePath: '/repo'
    })
    await wrapper.trigger('drop', { dataTransfer })

    expect(insertContentMock).toHaveBeenCalledWith([
      {
        type: 'fileReference',
        attrs: { filePath: '/repo/src/App.vue', relativePath: 'src/App.vue' }
      },
      { type: 'text', text: ' ' }
    ])
    expect(handleDropMock).not.toHaveBeenCalled()
  })

  const node = (name: string, attrs: Record<string, string>, nodeSize = 1) => ({
    type: { name },
    attrs,
    nodeSize
  })

  it('removes inline references without deleting shelf attachments needed by undo', async () => {
    const wrapper = await mountComponent()
    activeSkillsRef.value = ['skillA']
    selectedFilesRef.value = [
      { name: 'file.pdf', path: '/tmp/file.pdf', mimeType: 'application/pdf' }
    ]
    const editor = lastEditorInstance
    expect(editor).toBeTruthy()
    editor.state.doc.descendants = (callback: (node: any, pos: number) => void) => {
      callback(node('fileAttachment', { filePath: '/tmp/file.pdf' }, 1), 0)
    }
    ;(wrapper.vm as any).restoreDocumentSnapshot({ type: 'doc', content: [] })
    await nextTick()

    editor.state.doc.descendants = (callback: (node: any, pos: number) => void) => {
      callback(node('paragraph', {}, 1), 0)
    }

    lastEditorOptions.onUpdate({
      editor,
      transaction: { getMeta: vi.fn(() => false) }
    })

    expect(deactivateSkillMock).toHaveBeenCalledWith('skillA')
    expect(deleteFileMock).not.toHaveBeenCalled()
    expect(selectedFilesRef.value).toHaveLength(1)
    expect(wrapper.emitted('draft-change')).toHaveLength(1)
  })

  it.each([false, true])(
    'synchronizes legacy materials through undo (remove a reference first: %s)',
    async (removeReferenceFirst) => {
      const file = { name: 'file.pdf', path: '/tmp/file.pdf', mimeType: 'application/pdf' }
      const wrapper = await mountComponent({ files: [file] })
      const editor = lastEditorInstance
      const schema = new Schema({
        nodes: {
          doc: { content: 'paragraph+' },
          paragraph: { content: 'inline*', group: 'block' },
          text: { group: 'inline' },
          fileAttachment: {
            inline: true,
            group: 'inline',
            atom: true,
            attrs: { filePath: {}, requestedRepresentation: { default: 'auto' } }
          }
        }
      })
      const attachment = schema.node('fileAttachment', { filePath: file.path })
      editor.state = EditorState.create({
        schema,
        doc: schema.node('doc', null, [
          schema.node('paragraph', null, [
            schema.text('before '),
            attachment,
            schema.text(' after')
          ])
        ]),
        plugins: [history()]
      })
      editor.view.dispatch = (tr: any) => {
        editor.state = editor.state.apply(tr)
        lastEditorOptions.onUpdate({ editor, transaction: tr })
      }
      const attachments = () => {
        const result: any[] = []
        editor.state.doc.descendants((node: any) => {
          if (node.type.name === 'fileAttachment') result.push(node.attrs)
        })
        return result
      }
      // Repeated references share one material, but occupy different document positions.
      editor.view.dispatch(editor.state.tr.insert(2, attachment))
      expect(attachments()).toHaveLength(2)
      await wrapper.setProps({ files: [{ ...file, requestedRepresentation: 'ocr_text' }] })
      expect(attachments().map((attrs) => attrs.requestedRepresentation)).toEqual([
        'ocr_text',
        'ocr_text'
      ])
      if (removeReferenceFirst) editor.view.dispatch(closeHistory(editor.state.tr.delete(2, 3)))
      await wrapper.setProps({ files: [] })
      expect(attachments()).toEqual([])
      expect(undo(editor.state, editor.view.dispatch)).toBe(true)
      expect(attachments()).toEqual([])
      expect(editor.state.doc.textContent).toBe('before  after')
      wrapper.unmount()
    }
  )

  it('exposes and clears deduplicated pending skills snapshot', async () => {
    pendingSkillsRef.value = ['review', 'review', 'commit']
    const wrapper = await mountComponent()
    expect((wrapper.vm as any).getPendingSkillsSnapshot()).toEqual(['review', 'commit'])
    expect((wrapper.vm as any).consumePendingSkills()).toEqual(['review', 'commit'])
    expect(pendingSkillsRef.value).toEqual([])

    pendingSkillsRef.value = ['commit']
    ;(wrapper.vm as any).clearPendingSkills()
    expect(pendingSkillsRef.value).toEqual([])
  })

  it('emits queue-submit on Tab only when queue submit is available', async () => {
    const wrapper = await mountComponent()

    await wrapper.setProps({
      queueSubmitEnabled: true,
      queueSubmitDisabled: false
    })
    await wrapper.get('[data-testid="chat-input-editor"]').trigger('keydown', {
      key: 'Tab'
    })

    expect(wrapper.emitted('queue-submit')).toEqual([[]])

    await wrapper.setProps({
      queueSubmitDisabled: false
    })
    await wrapper.get('[data-testid="chat-input-editor"]').trigger('keydown', {
      key: 'Tab',
      shiftKey: true
    })

    expect(wrapper.emitted('queue-submit')).toEqual([[]])

    await wrapper.setProps({
      queueSubmitDisabled: true
    })
    await wrapper.get('[data-testid="chat-input-editor"]').trigger('keydown', {
      key: 'Tab'
    })

    expect(wrapper.emitted('queue-submit')).toEqual([[]])
  })
})
