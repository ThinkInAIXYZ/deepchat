<template>
  <div
    data-testid="chat-input-box"
    :class="[
      'w-full overflow-hidden rounded-xl border border-input bg-card shadow-[var(--dc-panel-shadow)] transition-colors focus-within:border-ring',
      props.maxWidthClass
    ]"
    @dragover="onDragOver"
    @drop="onDrop"
  >
    <input ref="fileInput" type="file" class="hidden" multiple @change="onFileSelect" />

    <div
      v-if="skillsData.sessionActiveSkills.value.length > 0"
      class="flex border-b border-border/50 px-2 py-1"
    >
      <SessionSkillsIndicator
        :active-skills="skillsData.sessionActiveSkills.value"
        :loading="skillsData.sessionActiveSkillsLoading.value"
        :removing-skill="skillsData.sessionActiveSkillRemoving.value"
        :disabled="!editable || isGenerating"
        @remove="removeSessionActiveSkill"
      />
    </div>

    <div
      data-testid="chat-input-editor"
      :class="[
        'chat-input-editor px-3.5 pt-3 pb-2 text-sm',
        editable ? '' : 'pointer-events-none opacity-80'
      ]"
      :aria-disabled="!editable"
      @keydown="handleKeydown"
      @paste.capture="onPaste"
    >
      <fieldset :disabled="!editable" class="contents">
        <EditorContent
          :editor="editor"
          class="min-h-[60px]"
          @compositionstart="onCompositionStart"
          @compositionend="onCompositionEnd"
        />
      </fieldset>
    </div>

    <AttachmentShelf
      :files="files.selectedFiles.value"
      :editable="editable"
      @file-click="windowClient.previewFile"
      @remove="removeShelfFile"
      @update:representation="updateShelfFileRepresentation"
      @switch-vision-model="emit('switch-vision-model')"
    />

    <div
      v-if="isAttachmentPreparationPending"
      data-testid="attachment-preparation-pending"
      class="flex items-center gap-2 border-t border-border/50 px-4 py-2 text-xs text-muted-foreground"
      role="status"
      aria-live="polite"
    >
      <Spinner class="size-3.5" />
      <span>{{ t('chat.attachments.preparing') }}</span>
    </div>

    <slot name="toolbar" />
  </div>
</template>

<script setup lang="ts">
import { watch, ref, computed, onUnmounted, provide, nextTick, shallowReactive } from 'vue'
import { Editor as VueEditor, EditorContent } from '@tiptap/vue-3'
import type { Editor, JSONContent } from '@tiptap/core'
import Mention from '@tiptap/extension-mention'
import Document from '@tiptap/extension-document'
import Paragraph from '@tiptap/extension-paragraph'
import Text from '@tiptap/extension-text'
import Placeholder from '@tiptap/extension-placeholder'
import HardBreak from '@tiptap/extension-hard-break'
import History from '@tiptap/extension-history'
import { TextSelection } from '@tiptap/pm/state'
import type { MessageFile, UserMessageInlineItem } from '@shared/types/agent-interface'
import {
  SESSION_REFERENCE_DRAG_TYPE,
  SessionReferenceSchema,
  type SessionReference as ResolvedSessionReference
} from '@shared/sessionReferences'
import { useI18n } from 'vue-i18n'
import { Spinner } from '@shadcn/components/ui/spinner'
import { createOcrClient, type OcrClient } from '@api/OcrClient'
import { createSessionClient } from '@api/SessionClient'
import { createWindowClient } from '@api/WindowClient'
import { notifyRenderer } from '@renderer-notifications/rendererNotificationPort'
import {
  buildChatInputWorkspaceReferenceText,
  getChatInputWorkspaceItemDragData
} from '@/lib/chatInputWorkspaceReference'
import { extractPlainUrlFromClipboard } from '@/lib/clipboardUrlPaste'
import { createSessionReferenceElement } from '@/lib/sessionReferenceClipboard'
import { serializeComposerDocument } from '@/features/chat-page/model/composerDocumentSerialization'
import { useChatInputMentions } from './composables/useChatInputMentions'
import { useChatInputFiles } from './composables/useChatInputFiles'
import { useSkillsData } from '@/components/chat-input/composables/useSkillsData'
import SessionSkillsIndicator from '@/components/chat-input/SessionSkillsIndicator.vue'
import AttachmentShelf from './AttachmentShelf.vue'
import { SkillChip } from './nodes/skillChip'
import { FileAttachment } from './nodes/fileAttachment'
import { FileReference } from './nodes/fileReference'
import { SessionReference } from './nodes/sessionReference'
import { CommandForm } from './nodes/commandForm'
import {
  ATTACHMENT_NODE_CONTEXT,
  INPUT_NODE_ACTIONS,
  type AttachmentOcrAvailability,
  type InputNodeActions
} from './nodes/symbols'

const SlashMention = Mention.extend({
  name: 'slashMention'
})

const props = withDefaults(
  defineProps<{
    modelValue?: string
    placeholder?: string
    sessionId?: string | null
    agentId?: string | null
    workspacePath?: string | null
    isAcpSession?: boolean
    supportsVision?: boolean | null
    isGenerating?: boolean
    editable?: boolean
    submitDisabled?: boolean
    queueSubmitEnabled?: boolean
    queueSubmitDisabled?: boolean
    isAttachmentPreparationPending?: boolean
    maxWidthClass?: string
    files?: MessageFile[]
  }>(),
  {
    modelValue: '',
    placeholder: '',
    sessionId: null,
    agentId: 'deepchat',
    workspacePath: null,
    isAcpSession: false,
    supportsVision: null,
    isGenerating: false,
    editable: true,
    submitDisabled: false,
    queueSubmitEnabled: false,
    queueSubmitDisabled: false,
    isAttachmentPreparationPending: false,
    maxWidthClass: 'max-w-2xl',
    files: () => []
  }
)

const emit = defineEmits<{
  'update:modelValue': [value: string]
  submit: []
  'queue-submit': []
  'update:files': [files: MessageFile[]]
  'command-submit': [command: string]
  'pending-skills-change': [skills: string[]]
  'switch-vision-model': []
  'draft-change': []
  'toggle-voice-input': []
}>()

const isComposing = ref(false)
const fileInput = ref<HTMLInputElement>()
const { t } = useI18n()
const windowClient = createWindowClient()
const resolvedPlaceholder = computed(() => props.placeholder?.trim() || t('chat.input.placeholder'))
let editorInstance: Editor | null = null
const getEditor = () => editorInstance
const pendingSessionReferences = shallowReactive(new Set<{ kind: 'mention' | 'drop' | 'paste' }>())
const isResolvingSessionReferences = () => pendingSessionReferences.size > 0
let isInsertingSessionReference = false

async function resolveSessionReference(
  sessionId: string,
  insert: (reference: ResolvedSessionReference) => void,
  kind: 'mention' | 'drop' = 'mention'
) {
  return resolveSessionReferences([{ sessionId }], ([reference]) => insert(reference), kind)
}

async function resolveSessionReferences(
  sources: { sessionId: string; expectedTapeIncarnationId?: string }[],
  insert: (references: ResolvedSessionReference[]) => void,
  kind: 'mention' | 'drop' | 'paste'
) {
  const request = { kind }
  pendingSessionReferences.add(request)
  try {
    const references = await Promise.all(
      sources.map(
        async (source) => (await createSessionClient().resolveReference(source)).reference
      )
    )
    if (!pendingSessionReferences.has(request) || !props.editable || editor.isDestroyed) {
      notifyRenderer({
        kind: 'warning',
        code: 'chat.sessionReference.targetChanged',
        title: t('chat.sessionReference.unavailableTitle'),
        description: t('chat.sessionReference.targetChangedDescription')
      })
      return
    }
    // Validate and insert in the same continuation; no intervening draft-restore microtask.
    isInsertingSessionReference = true
    insert(references)
  } finally {
    isInsertingSessionReference = false
    pendingSessionReferences.delete(request)
  }
}

const conversationId = computed(() => props.sessionId)
const skillAgentId = computed(() => props.agentId?.trim() || 'deepchat')
const skillsData = useSkillsData(
  conversationId,
  computed(() => (props.isAcpSession ? null : skillAgentId.value)),
  computed(() => (props.isAcpSession ? null : props.workspacePath))
)
const activeSkillNames = computed(() => skillsData.composerActiveSkills.value)

const removeSessionActiveSkill = async (skillName: string) => {
  try {
    await skillsData.removeSessionActiveSkill(skillName)
  } catch (error) {
    console.error('[ChatInputBox] Failed to remove Session active Skill:', error)
    notifyRenderer({
      kind: 'error',
      code: 'chat.skill.removeSessionActiveFailed',
      title: t('common.error.operationFailed'),
      description: t('common.error.requestFailed')
    })
  }
}

const mentions = useChatInputMentions({
  skills: skillsData.skills,
  getEditor,
  workspacePath: computed(() => props.workspacePath),
  sessionId: computed(() => props.sessionId),
  agentId: skillAgentId,
  isAcpSession: computed(() => props.isAcpSession),
  isGenerating: computed(() => props.isGenerating),
  compactCommandDescription: computed(() => t('chat.compaction.commandDescription')),
  resolveSessionReference,
  onCommandSubmit: (command) => {
    if (!props.editable) return
    emit('command-submit', command)
  },
  onActivateSkill: async (skillName) => {
    if (!props.editable) return
    await skillsData.activateSkill(skillName)
  }
})

const files = useChatInputFiles(
  fileInput,
  (_event, nextFiles) => {
    emit('update:files', [...nextFiles])
  },
  t
)

// ── Inline Node action wiring ──────────────────────────────────
let isSyncingNodes = false
let isSubmittingCommandForm = false

function removeShelfFile(index: number) {
  if (!props.editable) return
  files.deleteFile(index)
  focusInput()
}

function updateShelfFileRepresentation(
  index: number,
  requestedRepresentation: MessageFile['requestedRepresentation']
) {
  if (!props.editable) return
  files.updateFile(index, { requestedRepresentation })
}

const actions: InputNodeActions = {
  prepareCommandFormSubmit: () => {
    if (!props.editable) return
    isSubmittingCommandForm = true
  },
  removeSkill: (skillName) => {
    if (!props.editable) return
    void skillsData.deactivateSkill(skillName)
  },
  setFileRepresentation: (filePath, preference) => {
    if (!props.editable) return
    const idx = files.selectedFiles.value.findIndex((f) => (f.path || f.name) === filePath)
    if (idx >= 0) {
      files.updateFile(idx, { requestedRepresentation: preference })
    }
  },
  switchToVisionModel: () => {
    if (!props.editable) return
    emit('switch-vision-model')
  },
  submitCommandForm: (values) => {
    if (!props.editable) return
    mentions.submitDialog(values)
  },
  cancelCommandForm: () => {
    mentions.closeDialog()
  }
}

provide(INPUT_NODE_ACTIONS, actions)

const attachmentOcrAvailability = ref<AttachmentOcrAvailability>({ status: 'unknown' })
const attachmentIsAcpSession = computed(() => props.isAcpSession)
const attachmentSupportsVision = computed(() => props.supportsVision)
const ATTACHMENT_OCR_AVAILABILITY_TTL_MS = 30_000
let attachmentOcrClient: OcrClient | null = null
let attachmentOcrStatusLoadedAt = 0
let attachmentOcrStatusRequest: Promise<void> | null = null
let attachmentOcrStatusRequestId = 0

async function refreshAttachmentOcrAvailability(): Promise<void> {
  const cacheAge = Date.now() - attachmentOcrStatusLoadedAt
  if (
    attachmentOcrAvailability.value.status !== 'unknown' &&
    cacheAge >= 0 &&
    cacheAge < ATTACHMENT_OCR_AVAILABILITY_TTL_MS
  ) {
    return
  }
  if (attachmentOcrStatusRequest) {
    await attachmentOcrStatusRequest
    return
  }

  const requestId = ++attachmentOcrStatusRequestId
  const request = (async () => {
    try {
      attachmentOcrClient ??= createOcrClient()
      const status = await attachmentOcrClient.getRuntimeStatus()
      if (requestId !== attachmentOcrStatusRequestId) {
        return
      }
      attachmentOcrAvailability.value = status.availability
      attachmentOcrStatusLoadedAt = Date.now()
    } catch (error) {
      if (requestId !== attachmentOcrStatusRequestId) {
        return
      }
      attachmentOcrAvailability.value = { status: 'unknown' }
      attachmentOcrStatusLoadedAt = 0
      console.warn('[ChatInputBox] Failed to load OCR availability:', error)
    }
  })()
  attachmentOcrStatusRequest = request
  try {
    await request
  } finally {
    if (attachmentOcrStatusRequest === request) {
      attachmentOcrStatusRequest = null
    }
  }
}

provide(ATTACHMENT_NODE_CONTEXT, {
  isAcpSession: attachmentIsAcpSession,
  supportsVision: attachmentSupportsVision,
  ocrAvailability: attachmentOcrAvailability,
  refreshOcrAvailability: refreshAttachmentOcrAvailability
})

// ── Editor helpers ─────────────────────────────────────────────

const sameFiles = (a: MessageFile[], b: MessageFile[]) => {
  if (a.length !== b.length) return false
  for (let i = 0; i < a.length; i += 1) {
    const left = a[i]
    const right = b[i]
    if (left.name !== right.name) return false
    if ((left.path || '') !== (right.path || '')) return false
    if ((left.mimeType || '') !== (right.mimeType || '')) return false
    if ((left.requestedRepresentation || 'auto') !== (right.requestedRepresentation || 'auto')) {
      return false
    }
  }
  return true
}

const toEditorDoc = (text: string) => {
  const lines = text.replace(/\r/g, '').split('\n')
  return {
    type: 'doc',
    content: lines.map((line) => ({
      type: 'paragraph',
      content: line ? [{ type: 'text', text: line }] : []
    }))
  }
}

const getEditorText = (editor: Editor): string => {
  return serializeComposerDocument(editor.getJSON()).text
}

const setCaretToEnd = (editor: Editor) => {
  const end = TextSelection.atEnd(editor.state.doc)
  editor.view.dispatch(editor.state.tr.setSelection(end))
}

type InlineNodeRange = { pos: number; size: number }
const CHAT_INPUT_SYNC_META = 'chatInputSync'

function syncEditorContent(applyChange: () => void) {
  isSyncingNodes = true
  try {
    applyChange()
  } finally {
    isSyncingNodes = false
  }
}

function deleteInlineNodes(ranges: InlineNodeRange[]) {
  if (ranges.length === 0) return

  let tr = editor.state.tr
  ranges
    .sort((a, b) => b.pos - a.pos)
    .forEach(({ pos, size }) => {
      tr = tr.delete(pos, pos + size)
    })

  editor.view.dispatch(tr.setMeta(CHAT_INPUT_SYNC_META, true).setMeta('addToHistory', false))
}

function getEditorSkillNames(): string[] {
  const names: string[] = []
  editor.state.doc.descendants((node) => {
    if (node.type.name === 'skillChip') {
      names.push(node.attrs.skillName as string)
    }
  })
  return names
}

function hasCommandFormNode(): boolean {
  let hasForm = false
  editor.state.doc.descendants((node) => {
    if (node.type.name === 'commandForm') {
      hasForm = true
      return false
    }
    return true
  })
  return hasForm
}

function reconcileEditorNodes() {
  if (isSyncingNodes) return

  const editorSkillNames = new Set(getEditorSkillNames())
  activeSkillNames.value
    .filter((name) => !editorSkillNames.has(name))
    .forEach((name) => {
      void skillsData.deactivateSkill(name)
    })

  // Undo can restore an old reference after its material was explicitly removed from the shelf.
  syncFileNodes()

  if (!hasCommandFormNode() && !isSubmittingCommandForm) {
    mentions.closeDialog()
  }
}

/** Ensure editor SkillChip nodes mirror skillsData.activeSkills */
function syncSkillNodes() {
  if (isSyncingNodes) return

  syncEditorContent(() => {
    const active = activeSkillNames.value
    const existing = new Map<string, InlineNodeRange>()

    editor.state.doc.descendants((node, pos) => {
      if (node.type.name === 'skillChip') {
        existing.set(node.attrs.skillName as string, { pos, size: node.nodeSize })
      }
    })

    deleteInlineNodes(
      Array.from(existing.entries())
        .filter(([name]) => !active.includes(name))
        .map(([, range]) => range)
    )

    const newSkillNodes = active
      .filter((name) => !existing.has(name))
      .map((name) => ({
        type: 'skillChip',
        attrs: { skillName: name }
      }))

    if (newSkillNodes.length > 0) {
      editor
        .chain()
        .insertContentAt(editor.state.selection.from, newSkillNodes, { updateSelection: false })
        .run()
    }
  })
}

/** Keep every legacy inline reference consistent with its authoritative shelf material. */
function syncFileNodes() {
  if (isSyncingNodes) return

  syncEditorContent(() => {
    const currentFiles = new Map(
      files.selectedFiles.value.map((file) => [file.path || file.name, file])
    )
    const removed: InlineNodeRange[] = []
    const tr = editor.state.tr

    editor.state.doc.descendants((node, pos) => {
      if (node.type.name === 'fileAttachment') {
        const file = currentFiles.get(node.attrs.filePath as string)
        if (!file) {
          removed.push({ pos, size: node.nodeSize })
        } else if (
          (node.attrs.requestedRepresentation || 'auto') !==
          (file.requestedRepresentation || 'auto')
        ) {
          tr.setNodeMarkup(pos, undefined, {
            ...node.attrs,
            requestedRepresentation: file.requestedRepresentation || 'auto'
          })
        }
      }
    })

    for (const { pos, size } of removed.reverse()) tr.delete(pos, pos + size)
    if (tr.docChanged) {
      editor.view.dispatch(tr.setMeta(CHAT_INPUT_SYNC_META, true).setMeta('addToHistory', false))
    }
  })
}

// ── Editor setup ───────────────────────────────────────────────

const editor = new VueEditor({
  editable: props.editable,
  editorProps: {
    attributes: () => ({
      'data-testid': 'chat-input-contenteditable',
      role: 'textbox',
      'aria-multiline': 'true',
      'aria-label': resolvedPlaceholder.value,
      ...mentions.suggestionAttributes.value,
      class: 'outline-none min-h-[60px] max-h-[240px] overflow-y-auto overscroll-contain'
    })
  },
  extensions: [
    Document,
    Paragraph,
    Text,
    History,
    SkillChip,
    FileAttachment,
    FileReference,
    SessionReference,
    CommandForm,
    Mention.configure({
      suggestion: mentions.atSuggestion as any,
      deleteTriggerWithBackspace: true
    }),
    SlashMention.configure({
      suggestion: mentions.slashSuggestion as any,
      deleteTriggerWithBackspace: true
    }),
    Placeholder.configure({
      placeholder: () => resolvedPlaceholder.value
    }),
    HardBreak.extend({
      addKeyboardShortcuts() {
        return {
          'Shift-Enter': () => this.editor.chain().setHardBreak().scrollIntoView().run()
        }
      }
    })
  ],
  content: toEditorDoc(props.modelValue || ''),
  onTransaction: ({ transaction }) => {
    if (!transaction.docChanged) return
    for (const request of pendingSessionReferences) {
      // Mentions/pastes capture a range; drops use the live selection and survive other insertions.
      // User edits and silent draft restores cancel every pending insertion.
      if (!isInsertingSessionReference || request.kind !== 'drop') {
        pendingSessionReferences.delete(request)
      }
    }
  },
  onUpdate: ({ editor, transaction }) => {
    const isInternalSync = Boolean(transaction.getMeta(CHAT_INPUT_SYNC_META) || isSyncingNodes)
    if (!isInternalSync) {
      reconcileEditorNodes()
    }
    isSubmittingCommandForm = false

    // File/skill chip reconciliation changes the TipTap document without changing the user's
    // typed text. During submit, the parent clears modelValue and files in the same tick; if the
    // file-node removal emits the old text here, it can restore the just-sent draft.
    if (isInternalSync) {
      return
    }

    const text = getEditorText(editor)
    if (text !== (props.modelValue || '')) {
      emit('update:modelValue', text)
    }
    emit('draft-change')
  }
})

editorInstance = editor

// ── Watchers ───────────────────────────────────────────────────

watch(
  () => [props.sessionId, props.agentId, props.workspacePath, props.isAcpSession, props.editable],
  () => pendingSessionReferences.clear(),
  { flush: 'sync' }
)

watch(
  () => props.editable,
  (editable) => {
    editor.setEditable(editable)
  }
)

watch(
  () => props.modelValue,
  (value) => {
    const next = value || ''
    const current = getEditorText(editor)
    if (next === current) return

    syncEditorContent(() => {
      editor.commands.setContent(toEditorDoc(next), { emitUpdate: false })
      setCaretToEnd(editor)
    })

    // Re-sync chips after content replacement
    void nextTick(() => {
      syncSkillNodes()
      syncFileNodes()
    })
  }
)

watch(
  () => props.files ?? [],
  (nextFiles) => {
    if (sameFiles(nextFiles, files.selectedFiles.value)) return
    files.selectedFiles.value = [...nextFiles]
  },
  { deep: true, immediate: true }
)

// Sync files → editor nodes
watch(
  () => [...files.selectedFiles.value],
  () => {
    syncFileNodes()
  },
  { deep: true, immediate: true }
)

// Sync skills → editor nodes
watch(
  () => [...activeSkillNames.value],
  () => {
    syncSkillNodes()
  },
  { deep: true, immediate: true }
)

watch([resolvedPlaceholder, mentions.suggestionAttributes], () => {
  editor.view.updateState(editor.state)
})

watch(
  () => [...skillsData.pendingSkills.value],
  (pendingSkills) => {
    emit('pending-skills-change', pendingSkills)
  },
  { immediate: true }
)

watch(
  () => props.sessionId,
  () => {
    emit('pending-skills-change', [...skillsData.pendingSkills.value])
  },
  { immediate: true }
)

onUnmounted(() => {
  attachmentOcrStatusRequestId += 1
  editor.destroy()
})

// ── Event handlers ─────────────────────────────────────────────

function onCompositionStart() {
  isComposing.value = true
}

function onCompositionEnd() {
  isComposing.value = false
}

function handleKeydown(e: KeyboardEvent) {
  if (!props.editable) {
    const isCopyOrSelectAll = (e.metaKey || e.ctrlKey) && ['a', 'c'].includes(e.key.toLowerCase())
    const isNavigationKey = [
      'ArrowDown',
      'ArrowLeft',
      'ArrowRight',
      'ArrowUp',
      'End',
      'Escape',
      'Home',
      'PageDown',
      'PageUp',
      'Tab'
    ].includes(e.key)
    if (!isCopyOrSelectAll && !isNavigationKey) {
      e.preventDefault()
    }
    return
  }

  // Embedded controls own Enter/Space activation and Tab navigation.
  if (
    e.target instanceof HTMLElement &&
    e.target.closest('button, input, textarea, select, [role="combobox"]')
  )
    return

  const isVoiceShortcut = (e.metaKey || e.ctrlKey) && e.shiftKey && e.key.toLowerCase() === 'm'
  if (isVoiceShortcut) {
    e.preventDefault()
    emit('toggle-voice-input')
    return
  }

  // IME confirmation belongs to the editor, even while submission is blocked.
  const isImeComposing = isComposing.value || e.isComposing || e.keyCode === 229
  if (isImeComposing) {
    return
  }

  const isPlainTab = e.key === 'Tab' && !e.shiftKey && !e.altKey && !e.ctrlKey && !e.metaKey
  if (isResolvingSessionReferences() && ((e.key === 'Enter' && !e.shiftKey) || isPlainTab)) {
    e.preventDefault()
    return
  }
  if (isPlainTab && props.queueSubmitEnabled && !props.queueSubmitDisabled) {
    if (mentions.hasSelectableSuggestions.value || mentions.shouldSuppressSubmit()) {
      return
    }
    e.preventDefault()
    emit('queue-submit')
    return
  }

  if (e.key !== 'Enter' || e.shiftKey) {
    return
  }

  if (mentions.hasSelectableSuggestions.value || mentions.shouldSuppressSubmit()) {
    return
  }

  if (props.submitDisabled) {
    e.preventDefault()
    return
  }

  e.preventDefault()
  emit('submit')
}

function onPaste(event: ClipboardEvent) {
  if (!props.editable) {
    event.preventDefault()
    return
  }

  void files.handlePaste(event)

  if (event.clipboardData?.files && event.clipboardData.files.length > 0) {
    return
  }

  const template = document.createElement('template')
  template.innerHTML = event.clipboardData?.getData('text/html') || ''
  const nodes = Array.from(
    template.content.querySelectorAll<HTMLSpanElement>('span[data-session-reference]')
  )
  if (nodes.length) {
    event.preventDefault()
    event.stopPropagation()
    if (props.isAcpSession) {
      notifyRenderer({
        kind: 'error',
        code: 'chat.sessionReference.unsupported',
        title: t('chat.sessionReference.unsupportedTitle'),
        description: t('chat.sessionReference.unsupportedDescription')
      })
      return
    }
    const { from, to } = editor.state.selection
    void (async () => {
      const sources = nodes.map((node) => ({
        sessionId: SessionReferenceSchema.shape.sessionId.parse(
          node.getAttribute('data-sessionId')
        ),
        expectedTapeIncarnationId: SessionReferenceSchema.shape.tapeIncarnationId.parse(
          node.getAttribute('data-tapeIncarnationId')
        )
      }))
      await resolveSessionReferences(
        sources,
        (references) => {
          nodes.forEach((node, index) => {
            node.replaceWith(createSessionReferenceElement(references[index]))
          })
          editor.chain().focus().setTextSelection({ from, to }).run()
          editor.view.pasteHTML(template.innerHTML)
        },
        'paste'
      )
    })().catch(() => {
      notifyRenderer({
        kind: 'error',
        code: 'chat.sessionReference.unavailable',
        title: t('chat.sessionReference.unavailableTitle'),
        description: t('chat.sessionReference.unavailableDescription')
      })
    })
    return
  }

  const pastedUrl = extractPlainUrlFromClipboard(event.clipboardData)
  if (!pastedUrl) {
    return
  }

  event.preventDefault()
  event.stopPropagation()
  editor.chain().focus().insertContent(pastedUrl).run()
}

function onDragOver(event: DragEvent) {
  event.preventDefault()
  if (event.dataTransfer) {
    event.dataTransfer.dropEffect = props.editable ? 'copy' : 'none'
  }
}

function insertWorkspaceReference(targetPath: string) {
  if (!props.editable) return false

  const referenceText = buildChatInputWorkspaceReferenceText(
    targetPath,
    props.workspacePath,
    targetPath.split(/[/\\]/).pop()
  )
  if (!referenceText) {
    return false
  }

  const { from, to } = editor.state.selection
  const docSize = editor.state.doc.content.size
  const before =
    from > 0 ? editor.state.doc.textBetween(Math.max(0, from - 1), from, '\n', '\n') : ''
  const after =
    to < docSize ? editor.state.doc.textBetween(to, Math.min(docSize, to + 1), '\n', '\n') : ''
  const prefix = before && !/\s/.test(before) ? ' ' : ''
  const suffix = after && /\s/.test(after) ? '' : ' '

  editor
    .chain()
    .focus()
    .insertContent([
      ...(prefix ? [{ type: 'text', text: prefix }] : []),
      {
        type: 'fileReference',
        attrs: { filePath: targetPath, relativePath: referenceText.slice(1) }
      },
      ...(suffix ? [{ type: 'text', text: suffix }] : [])
    ])
    .run()
  return true
}

function onDrop(event: DragEvent) {
  event.preventDefault()
  if (!props.editable) return

  const sourceSessionId = event.dataTransfer?.types?.includes(SESSION_REFERENCE_DRAG_TYPE)
    ? event.dataTransfer.getData(SESSION_REFERENCE_DRAG_TYPE)
    : ''
  if (sourceSessionId) {
    if (props.isAcpSession) {
      notifyRenderer({
        kind: 'error',
        code: 'chat.sessionReference.unsupported',
        title: t('chat.sessionReference.unsupportedTitle'),
        description: t('chat.sessionReference.unsupportedDescription')
      })
      return
    }
    void resolveSessionReference(
      sourceSessionId,
      (reference) => {
        editor.chain().focus().insertContent({ type: 'sessionReference', attrs: reference }).run()
      },
      'drop'
    ).catch(() => {
      notifyRenderer({
        kind: 'error',
        code: 'chat.sessionReference.unavailable',
        title: t('chat.sessionReference.unavailableTitle'),
        description: t('chat.sessionReference.unavailableDescription')
      })
    })
    return
  }

  const workspaceItem = getChatInputWorkspaceItemDragData(event.dataTransfer)
  if (workspaceItem && insertWorkspaceReference(workspaceItem.path)) {
    return
  }

  if (!event.dataTransfer?.files || event.dataTransfer.files.length === 0) {
    return
  }
  void files.handleDrop(event.dataTransfer.files)
}

function triggerAttach() {
  if (!props.editable) return
  files.openFilePicker()
}

function insertRecognizedText(text: string) {
  if (!props.editable) return
  const normalizedText = text.trim()
  if (!normalizedText) {
    return
  }

  editor.chain().focus().insertContent(normalizedText).run()
}

function onFileSelect(event: Event) {
  if (!props.editable) {
    ;(event.target as HTMLInputElement).value = ''
    return
  }
  void files.handleFileSelect(event)
}

function getInlineItemsSnapshot(): UserMessageInlineItem[] {
  return serializeComposerDocument(editor.getJSON()).inlineItems
}

function getPendingSkillsSnapshot(): string[] {
  return Array.from(new Set(skillsData.pendingSkills.value))
}

function consumePendingSkills(): string[] {
  return Array.from(new Set(skillsData.consumePendingSkills()))
}

function clearPendingSkills() {
  skillsData.clearPendingSkills()
}

function setPendingSkills(skillNames: string[]) {
  skillsData.pendingSkills.value = Array.from(
    new Set(skillNames.map((skillName) => skillName.trim()).filter(Boolean))
  )
}

function getDocumentSnapshot(): JSONContent {
  return editor.getJSON()
}

function restoreDocumentSnapshot(document: JSONContent) {
  syncEditorContent(() => {
    editor.commands.setContent(document, { emitUpdate: false })
    setCaretToEnd(editor)
  })
  void nextTick(() => {
    syncSkillNodes()
    syncFileNodes()
  })
}

function focusInput() {
  editor.chain().focus().scrollIntoView().run()
  setCaretToEnd(editor)
}

function focusAndPaste(event: ClipboardEvent) {
  const data = event.clipboardData
  if (!props.editable || event.defaultPrevented || !data) {
    return
  }

  const text = data.getData('text/plain') || data.getData('text/uri-list').replace(/\r?\n/g, ' ')
  const html = data.getData('text/html')
  if (!data.files.length && !text && !html) {
    return
  }

  focusInput()
  onPaste(event)

  // Routed pastes are handled before reaching their target, so insert through the editor API.
  if (!event.defaultPrevented) {
    if (html) {
      editor.view.pasteHTML(html, event)
    } else if (text) {
      editor.view.pasteText(text, event)
    }
    event.preventDefault()
  }
}

/**
 * Focuses the composer and types `text` at the end of the existing draft.
 *
 * Used by type-to-focus: the triggering keystroke already happened outside the
 * editor, so the character has to be inserted rather than replayed. Unlike
 * `insertRecognizedText` this keeps whitespace intact.
 */
function focusAndInsertText(text: string) {
  if (!props.editable || !text) {
    return
  }

  editor.chain().focus().scrollIntoView().run()
  setCaretToEnd(editor)
  // A text node (not a string) so a lone space is not collapsed by the parser.
  editor.chain().insertContent({ type: 'text', text }).run()
}

defineExpose({
  triggerAttach,
  isResolvingSessionReferences,
  insertRecognizedText,
  insertWorkspaceReference,
  getInlineItemsSnapshot,
  getPendingSkillsSnapshot,
  consumePendingSkills,
  clearPendingSkills,
  setPendingSkills,
  getDocumentSnapshot,
  restoreDocumentSnapshot,
  focusInput,
  focusAndPaste,
  focusAndInsertText
})
</script>

<style scoped>
:deep(.chat-input-editor .tiptap p.is-editor-empty:first-child::before) {
  color: var(--muted-foreground);
  content: attr(data-placeholder);
  float: left;
  height: 0;
  pointer-events: none;
}

/* ProseMirror injects an unlayered `.ProseMirror { overflow-wrap: break-word }` rule, which
   wins over layered utilities. `anywhere` (unlike `break-word`) also collapses intrinsic
   min-content, so long unbroken tokens (e.g. pasted paths) wrap instead of widening the composer. */
:deep(.chat-input-editor .tiptap) {
  overflow-wrap: anywhere;
}
</style>
