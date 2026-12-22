import { cleanup, effect, keymap, Picker, signal, View } from 'nsh'
import { Input as BaseInput } from 'nsh/base'
import type { UserMessageInlineItem } from '@shared/types/agent-interface'
import {
  coreStatus,
  createFileClient,
  createSessionClient,
  createSkillClient,
  createWorkspaceClient,
  showNativeOpenDialog
} from '../../api'
import {
  clearSessionMessages,
  sendChatMessage,
  type PendingAttachment
} from '../../stores/chatStreamStore'
import { acpSessionCommands } from '../../stores/modelCatalogStore'
import { selectedAgentId, selectedProjectPath } from '../../stores/projectStore'
import {
  activeSession,
  activeSessionId,
  getComposerDraft,
  sessions,
  startNewThread,
  updateComposerDraft
} from '../../stores/sessionStore'
import { pushToast, tr } from '../../ui'
import { AttachmentShelf } from './AttachmentShelf'
import { ComposerToolbar } from './ComposerToolbar'
import {
  buildSlashSuggestions,
  detectComposerTrigger,
  filterSuggestions,
  type ComposerSuggestionItem
} from './extensions'
import { SuggestionPopover } from './SuggestionPopover'

export interface ChatComposerProps {
  /** Optional horizontal constraint (defaults to full width inside container). */
  maxWidth?: number
  /** Compact outer padding when centered on NewThreadView. */
  inset?: boolean
}

function bytesToBase64(bytes: Uint8Array): string {
  if (typeof Buffer !== 'undefined') {
    return Buffer.from(bytes).toString('base64')
  }
  let binary = ''
  const chunk = 0x8000
  for (let i = 0; i < bytes.length; i += chunk) {
    binary += String.fromCharCode(...bytes.subarray(i, i + chunk))
  }
  return btoa(binary)
}

function toRelativeWorkspacePath(filePath: string, rootDir: string | null): string {
  if (!rootDir) return filePath
  const normalizedRoot = rootDir.replace(/[/\\]+$/, '')
  if (filePath.startsWith(`${normalizedRoot}/`) || filePath.startsWith(`${normalizedRoot}\\`)) {
    return filePath.slice(normalizedRoot.length + 1)
  }
  return filePath
}

/**
 * Multi-line chat composer matching DeepChat's ChatInputBox.vue with IME composition guard,
 * real @ file / @session / / command triggers + keyboard navigation, per-agent & per-session
 * persisted drafts & attachments, pasted image persistence, and compact inline toolbar.
 */
export function ChatComposer(props: ChatComposerProps = {}) {
  const isComposing = signal(false)
  const highlightedIndex = signal(0)
  const suggestions = signal<ComposerSuggestionItem[]>([])
  let suggestionQuerySeq = 0

  const currentAgentId = () => activeSession()?.agentId ?? selectedAgentId() ?? 'deepchat'
  const currentProjectDir = () => activeSession()?.projectDir ?? selectedProjectPath() ?? null
  const draft = () => getComposerDraft(activeSessionId(), currentAgentId())
  const text = () => draft().text
  const attachments = () => draft().attachments
  const inlineItems = () => draft().inlineItems

  const loadDynamicSuggestions = async (
    trigger: '@' | '/',
    query: string,
    subMode?: 'session' | 'skill'
  ) => {
    const seq = ++suggestionQuerySeq
    if (trigger === '/') {
      suggestions.set(buildSlashSuggestions(query, acpSessionCommands()))
      highlightedIndex.set(0)
      return
    }

    if (subMode === 'session') {
      const localMatches: ComposerSuggestionItem[] = sessions()
        .filter(
          (s) => s.id !== activeSessionId() && (!query || s.title.toLowerCase().includes(query))
        )
        .slice(0, 12)
        .map((s) => ({
          id: `session-ref-${s.id}`,
          kind: 'session',
          label: s.title,
          detail: s.projectDir ? s.projectDir.split(/[/\\]/).pop() : 'Chat',
          insertText: `@${s.title} `,
          sessionId: s.id
        }))
      suggestions.set(localMatches)
      highlightedIndex.set(0)
      if (coreStatus().state === 'ready') {
        try {
          const candidates = await createSessionClient().searchReferenceCandidates({
            projectDir: currentProjectDir(),
            query,
            excludeSessionId: activeSessionId() ?? undefined
          })
          if (seq !== suggestionQuerySeq) return
          const remoteItems: ComposerSuggestionItem[] = (candidates?.items ?? [])
            .slice(0, 15)
            .map((item: { sessionId: string; title: string; projectDir?: string | null }) => ({
              id: `session-ref-${item.sessionId}`,
              kind: 'session' as const,
              label: item.title || item.sessionId,
              detail: item.projectDir ? item.projectDir.split(/[/\\]/).pop() : 'Session',
              insertText: `@${item.title || item.sessionId} `,
              sessionId: item.sessionId
            }))
          if (remoteItems.length > 0) {
            suggestions.set(remoteItems)
            highlightedIndex.set(0)
          }
        } catch {
          // keep local matches
        }
      }
      return
    }

    if (subMode === 'skill') {
      if (coreStatus().state !== 'ready') {
        suggestions.set([])
        return
      }
      try {
        const allSkills = await createSkillClient().getAllSkills()
        if (seq !== suggestionQuerySeq) return
        const filtered = (allSkills ?? [])
          .filter(
            (s) =>
              !s.disabled &&
              (!query ||
                s.name.toLowerCase().includes(query) ||
                (s.description && s.description.toLowerCase().includes(query)))
          )
          .slice(0, 12)
          .map((s) => ({
            id: `skill-ref-${s.name}`,
            kind: 'skill' as const,
            label: s.name,
            detail: s.description || 'Skill',
            insertText: `@${s.name} `,
            inlineItem: {
              type: 'skill' as const,
              offset: 0,
              skillName: s.name
            }
          }))
        suggestions.set(filtered)
        highlightedIndex.set(0)
      } catch {
        suggestions.set([])
      }
      return
    }

    // Standard `@` trigger: show static mention items immediately, then enrich with real project files!
    const baseItems = filterSuggestions('@', query)
    suggestions.set(baseItems)
    highlightedIndex.set(0)

    const rootDir = currentProjectDir()
    if (coreStatus().state === 'ready' && rootDir) {
      try {
        const rawFiles = query
          ? await createWorkspaceClient().searchFiles(rootDir, query)
          : await createWorkspaceClient().readDirectory(rootDir)
        if (seq !== suggestionQuerySeq) return
        const fileItems: ComposerSuggestionItem[] = (rawFiles ?? [])
          .filter((node) => !node.isDirectory && node.path)
          .slice(0, 15)
          .map((node) => {
            const rel = toRelativeWorkspacePath(node.path, rootDir)
            return {
              id: `file-ref-${rel}`,
              kind: 'file' as const,
              label: node.name || rel.split(/[/\\]/).pop() || rel,
              detail: rel,
              insertText: `@${rel} `,
              filePath: node.path,
              relativePath: rel,
              inlineItem: {
                type: 'file-reference' as const,
                offset: 0,
                filePath: node.path,
                relativePath: rel
              }
            }
          })
        suggestions.set([...fileItems, ...baseItems])
        highlightedIndex.set(0)
      } catch {
        // keep base items
      }
    }
  }

  const updateText = (next: string) => {
    updateComposerDraft(activeSessionId(), (prev) => ({ ...prev, text: next }), currentAgentId())
    const trig = detectComposerTrigger(next)
    if (trig) {
      void loadDynamicSuggestions(trig.trigger, trig.query, trig.subMode)
    } else {
      suggestionQuerySeq += 1
      suggestions.set([])
      highlightedIndex.set(0)
    }
  }

  const executeSlashCommand = async (commandName: string): Promise<boolean> => {
    const sid = activeSessionId()
    if (commandName === 'new') {
      startNewThread()
      return true
    }
    if (commandName === 'clear') {
      if (!sid) return true
      await clearSessionMessages(sid)
      pushToast({ title: tr('thread.actions.cleanMessages'), tone: 'info', durationMs: 2000 })
      return true
    }
    if (commandName === 'compact') {
      if (!sid || coreStatus().state !== 'ready') {
        pushToast({
          title: 'Open an active conversation before running /compact',
          tone: 'warning',
          durationMs: 2400
        })
        return true
      }
      try {
        const res = await createSessionClient().compactSession(sid)
        pushToast({
          title: res.compacted ? 'Conversation context compacted' : 'No compaction needed',
          tone: 'success',
          durationMs: 2400
        })
      } catch (error) {
        pushToast({
          title: tr('common.error.operationFailed'),
          description: error instanceof Error ? error.message : String(error),
          tone: 'error'
        })
      }
      return true
    }
    return false
  }

  const applySuggestion = async (item: ComposerSuggestionItem) => {
    const current = text()
    const sid = activeSessionId()
    const aid = currentAgentId()

    if (item.kind === 'command' && item.commandName && !item.commandName.startsWith('acp:')) {
      const stripped = current.replace(/(^|\s)\/[^\s]*$/, '').trim()
      updateComposerDraft(sid, (prev) => ({ ...prev, text: stripped }), aid)
      suggestions.set([])
      await executeSlashCommand(item.commandName)
      return
    }

    if (item.id === 'mention-session') {
      const replaced = current.replace(/(^|\s)@[^\s]*$/, '$1@session:')
      updateText(replaced)
      return
    }
    if (item.id === 'mention-skill') {
      const replaced = current.replace(/(^|\s)@[^\s]*$/, '$1@skill:')
      updateText(replaced)
      return
    }

    if (item.kind === 'session' && item.sessionId) {
      let resolvedRef: UserMessageInlineItem | null = null
      if (coreStatus().state === 'ready') {
        try {
          const resolved = await createSessionClient().resolveReference({
            sessionId: item.sessionId
          })
          if (resolved?.reference) {
            resolvedRef = {
              type: 'session',
              offset: current.length,
              ...resolved.reference
            }
          }
        } catch {
          // fallback below
        }
      }
      if (!resolvedRef) {
        resolvedRef = {
          type: 'session',
          offset: current.length,
          sessionId: item.sessionId,
          title: item.label,
          projectDir: currentProjectDir()
        } as UserMessageInlineItem
      }
      const replaced = current.replace(/(^|\s)@[^\s]*$/, `$1${item.insertText}`)
      updateComposerDraft(
        sid,
        (prev) => ({
          ...prev,
          text: replaced,
          inlineItems: [...prev.inlineItems, resolvedRef!]
        }),
        aid
      )
      suggestions.set([])
      return
    }

    const replaced = current.replace(/(^|\s)[@/][^\s]*$/, `$1${item.insertText}`)
    updateComposerDraft(
      sid,
      (prev) => ({
        ...prev,
        text: replaced,
        inlineItems: item.inlineItem
          ? [...prev.inlineItems, { ...item.inlineItem, offset: replaced.length }]
          : prev.inlineItems
      }),
      aid
    )
    suggestions.set([])
  }

  // Keyboard navigation while SuggestionPopover is open (B07) — works over native focused text inputs!
  let unbindSuggestionKeys: (() => void) | null = null
  effect(() => {
    const active = suggestions().length > 0 && !isComposing()
    if (!active) {
      unbindSuggestionKeys?.()
      unbindSuggestionKeys = null
      return
    }
    if (unbindSuggestionKeys) return
    try {
      unbindSuggestionKeys = keymap.bind(
        {
          down: () => {
            const len = suggestions().length
            if (len > 0) highlightedIndex.update((i) => (i + 1) % len)
          },
          up: () => {
            const len = suggestions().length
            if (len > 0) highlightedIndex.update((i) => (i - 1 + len) % len)
          },
          tab: () => {
            const list = suggestions()
            const chosen = list[highlightedIndex()] ?? list[0]
            if (chosen) void applySuggestion(chosen)
          },
          enter: () => {
            const list = suggestions()
            const chosen = list[highlightedIndex()] ?? list[0]
            if (chosen) void applySuggestion(chosen)
          },
          escape: () => {
            suggestions.set([])
            highlightedIndex.set(0)
          }
        },
        { when: 'always', overFocused: true }
      )
    } catch {
      // ignore in headless test environments if keymap binding unavailable
    }
  })
  cleanup(() => {
    unbindSuggestionKeys?.()
    unbindSuggestionKeys = null
  })

  const handleSend = () => {
    if (isComposing()) return
    const list = suggestions()
    if (list.length > 0) {
      const chosen = list[highlightedIndex()] ?? list[0]
      if (chosen) {
        void applySuggestion(chosen)
      }
      return
    }
    const value = text().trim()
    const currentAtts = attachments()
    const currentInline = inlineItems()
    if (!value && currentAtts.length === 0) return

    // Intercept exact built-in slash commands even if typed manually (B08)
    const lower = value.toLowerCase()
    if (lower === '/compact' || lower === '/clear' || lower === '/new') {
      updateComposerDraft(activeSessionId(), (prev) => ({ ...prev, text: '' }), currentAgentId())
      void executeSlashCommand(lower.slice(1))
      return
    }

    suggestions.set([])
    void sendChatMessage(value, currentAtts, currentInline)
  }

  const addAttachmentsToDraft = (next: PendingAttachment[]) => {
    if (next.length === 0) return
    updateComposerDraft(
      activeSessionId(),
      (prev) => ({ ...prev, attachments: [...prev.attachments, ...next] }),
      currentAgentId()
    )
  }

  const handleAttachFiles = async () => {
    try {
      if (coreStatus().state === 'ready') {
        const picked = await showNativeOpenDialog({
          title: tr('chat.input.attach'),
          properties: ['openFile', 'multiSelections']
        })
        if (picked.canceled || picked.filePaths.length === 0) return
        const fileClient = createFileClient()
        const next: PendingAttachment[] = []
        for (const [idx, filePath] of picked.filePaths.entries()) {
          const baseName = filePath.split(/[/\\]/).pop() || 'file'
          try {
            const prepared = await fileClient.prepareFile(filePath)
            next.push({
              id: `att-${Date.now()}-${idx}`,
              name: prepared.name || baseName,
              path: prepared.path || filePath,
              mimeType: prepared.mimeType || 'application/octet-stream',
              size: prepared.size,
              previewUri:
                prepared.thumbnail ||
                (prepared.mimeType?.startsWith('image/') ? `file://${filePath}` : undefined),
              preparedFile: prepared
            })
          } catch {
            next.push({
              id: `att-${Date.now()}-${idx}`,
              name: baseName,
              path: filePath,
              mimeType: 'application/octet-stream'
            })
          }
        }
        addAttachmentsToDraft(next)
        return
      }

      const picked = await Picker.pickFiles({ multiple: true })
      if (!picked || picked.length === 0) return
      const next: PendingAttachment[] = []
      for (const [idx, file] of picked.entries()) {
        if (file.status === 'tooLarge') {
          pushToast({
            title: file.name || 'File too large',
            tone: 'error',
            durationMs: 2400
          })
          continue
        }
        const rel = typeof file.relativePath === 'string' ? file.relativePath : ''
        const resolvedName = file.name || (rel ? rel.split('/').pop() : '') || 'file'
        next.push({
          id: `att-${Date.now()}-${idx}`,
          name: resolvedName,
          path: rel || resolvedName,
          mimeType: file.type || 'application/octet-stream',
          size: file.size
        })
      }
      addAttachmentsToDraft(next)
    } catch (error) {
      const msg = error instanceof Error ? error.message : String(error)
      if (!/cancel/i.test(msg)) {
        pushToast({
          title: tr('common.error.operationFailed'),
          description: msg,
          tone: 'error',
          durationMs: 2400
        })
      }
    }
  }

  const handlePastedFiles = async (pastedFiles: File[]) => {
    const next: PendingAttachment[] = []
    const fileClient = coreStatus().state === 'ready' ? createFileClient() : null

    for (const [idx, file] of pastedFiles.entries()) {
      const mimeType = file.type || 'application/octet-stream'
      const origName = file.name || (mimeType.startsWith('image/') ? 'image.png' : 'pasted-file')
      const extMatch = origName.match(/(\.[a-z0-9]{1,8})$/i)
      const ext = extMatch ? extMatch[1] : mimeType === 'image/jpeg' ? '.jpg' : '.png'
      const uniqueName = `paste-${Date.now()}-${idx}-${Math.random().toString(36).slice(2, 6)}${ext}`

      try {
        const buffer = await file.arrayBuffer()
        const bytes = new Uint8Array(buffer)
        const base64 = bytesToBase64(bytes)
        const dataUri = `data:${mimeType};base64,${base64}`

        if (fileClient) {
          const savedPath = await fileClient.writeImageBase64({
            name: uniqueName,
            content: base64
          })
          const prepared = await fileClient.prepareFile(savedPath, mimeType).catch(() => undefined)
          next.push({
            id: `paste-${Date.now()}-${idx}`,
            name: origName,
            path: prepared?.path || savedPath,
            mimeType: prepared?.mimeType || mimeType,
            size: prepared?.size ?? bytes.byteLength,
            previewUri: prepared?.thumbnail || dataUri,
            preparedFile: prepared
              ? { ...prepared, name: origName, thumbnail: prepared.thumbnail || dataUri }
              : {
                  name: origName,
                  path: savedPath,
                  mimeType,
                  size: bytes.byteLength,
                  thumbnail: dataUri
                }
          })
          continue
        }

        // Offline preview fallback: keep data URI so preview never breaks with `file://image.png`
        next.push({
          id: `paste-${Date.now()}-${idx}`,
          name: origName,
          path: dataUri,
          mimeType,
          size: bytes.byteLength,
          previewUri: mimeType.startsWith('image/') ? dataUri : undefined
        })
      } catch (error) {
        pushToast({
          title: tr('common.error.operationFailed'),
          description: error instanceof Error ? error.message : String(error),
          tone: 'error'
        })
      }
    }
    addAttachmentsToDraft(next)
  }

  const wrapperClass = () => (props.inset ? 'w-full' : 'w-full px-6 pb-3 pt-1 items-center')

  return (
    <View class={wrapperClass()}>
      <View class="w-full" style={props.maxWidth ? { maxWidth: props.maxWidth } : undefined}>
        <SuggestionPopover
          items={suggestions()}
          highlightedIndex={highlightedIndex()}
          onSelect={(item) => void applySuggestion(item)}
        />

        <View class="rounded-2xl border border-input/70 bg-card overflow-hidden">
          <AttachmentShelf
            attachments={attachments()}
            inlineItems={inlineItems()}
            onRemove={(id) =>
              updateComposerDraft(
                activeSessionId(),
                (prev) => ({
                  ...prev,
                  attachments: prev.attachments.filter((a) => a.id !== id)
                }),
                currentAgentId()
              )
            }
            onRemoveInlineItem={(idx) =>
              updateComposerDraft(
                activeSessionId(),
                (prev) => ({
                  ...prev,
                  inlineItems: prev.inlineItems.filter((_, i) => i !== idx)
                }),
                currentAgentId()
              )
            }
          />

          <View class="px-3.5 pt-3 pb-1.5" style={{ minHeight: 62, maxHeight: 180 }}>
            <BaseInput
              testID="chat-composer-input"
              multiline
              value={text()}
              placeholder={tr('chat.input.placeholder')}
              submitBehavior="submit"
              class="flex-1 text-sm text-foreground"
              onChange={(ev) => updateText(ev.value)}
              onCompositionChange={(ev) => isComposing.set(ev.composing)}
              onPaste={(ev) => {
                if (ev.files && ev.files.length > 0) {
                  void handlePastedFiles(ev.files)
                }
              }}
              onSubmit={() => {
                if (!isComposing()) {
                  handleSend()
                }
              }}
            />
          </View>

          <ComposerToolbar
            canSend={Boolean(text().trim() || attachments().length > 0)}
            onAttachFile={() => void handleAttachFiles()}
            onInsertVoiceTranscript={(transcript) => {
              const cur = text()
              updateText(cur ? `${cur} ${transcript}` : transcript)
            }}
            onSend={handleSend}
          />
        </View>
      </View>
    </View>
  )
}
