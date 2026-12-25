import { cleanup, computed, effect, keymap, Picker, signal, View, type InputRef } from 'nsh'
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
import { uiFontScale } from '../../stores/app'
import {
  isSubmittingNewTurn,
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
import { requestClearSessionConfirm } from '../../stores/uiLayoutStore'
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

function fileUriToLocalPath(rawUri: string): string | null {
  const trimmed = rawUri.trim()
  if (!trimmed) return null
  if (trimmed.startsWith('file://')) {
    try {
      const url = new URL(trimmed)
      let decoded = decodeURIComponent(url.pathname)
      if (/^\/[A-Za-z]:/.test(decoded)) {
        decoded = decoded.slice(1)
      }
      return decoded
    } catch {
      return decodeURIComponent(trimmed.replace(/^file:\/\//i, ''))
    }
  }
  if (trimmed.startsWith('/') || /^[A-Za-z]:[\\/]/.test(trimmed)) {
    return trimmed
  }
  return null
}

function guessMimeFromName(name: string): string {
  const ext = name.split('.').pop()?.toLowerCase() ?? ''
  switch (ext) {
    case 'png':
      return 'image/png'
    case 'jpg':
    case 'jpeg':
      return 'image/jpeg'
    case 'gif':
      return 'image/gif'
    case 'webp':
      return 'image/webp'
    case 'svg':
      return 'image/svg+xml'
    case 'pdf':
      return 'application/pdf'
    case 'txt':
    case 'md':
      return 'text/plain'
    default:
      return 'application/octet-stream'
  }
}

function isPastedTextOnlyFilePaths(
  pasteText: string,
  pastedUris: string[],
  pastedFiles: File[]
): boolean {
  const trimmed = pasteText.trim()
  if (!trimmed) return true
  if (pastedUris.length === 0 && pastedFiles.length === 0) return false

  const fileTokens = new Set<string>()
  for (const rawUri of pastedUris) {
    const cleanUri = rawUri.trim()
    if (cleanUri) fileTokens.add(cleanUri)
    const localPath = fileUriToLocalPath(cleanUri)
    if (localPath) {
      fileTokens.add(localPath)
      const base = localPath.split(/[/\\]/).pop()
      if (base) fileTokens.add(base)
    }
  }
  for (const file of pastedFiles) {
    const name = file.name?.trim()
    if (name) fileTokens.add(name)
  }

  const lines = trimmed
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter(Boolean)
  if (lines.length === 0) return true

  return lines.every((line) => {
    if (fileTokens.has(line)) return true
    const decoded = fileUriToLocalPath(line)
    if (decoded && fileTokens.has(decoded)) return true
    return false
  })
}

const registeredMentionWorkspaces = new Set<string>()
let activeComposerInputRef: InputRef | null = null

export function focusChatComposerInput(): void {
  activeComposerInputRef?.focus()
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
  const suggestionsLoading = signal(false)
  const suggestionsError = signal<string | null>(null)
  const suggestionsEmptyMessage = signal<string | null>(null)
  let suggestionQuerySeq = 0
  let lastHandledNavKey = ''
  let lastHandledNavAt = 0
  let composerInputRef: InputRef | null = null

  cleanup(() => {
    if (activeComposerInputRef === composerInputRef) {
      activeComposerInputRef = null
    }
    composerInputRef = null
  })

  const currentAgentId = () => activeSession()?.agentId ?? selectedAgentId() ?? 'deepchat'
  const currentProjectDir = () => activeSession()?.projectDir ?? selectedProjectPath() ?? null
  const isNewTurnLocked = () => !activeSessionId() && isSubmittingNewTurn()
  const draft = () => getComposerDraft(activeSessionId(), currentAgentId())
  const text = () => draft().text
  const attachments = () => draft().attachments
  const inlineItems = () => draft().inlineItems

  const clearSuggestions = () => {
    suggestionQuerySeq += 1
    suggestions.set([])
    suggestionsLoading.set(false)
    suggestionsError.set(null)
    suggestionsEmptyMessage.set(null)
    highlightedIndex.set(0)
  }

  // Clear stale suggestions when switching session or project so old workspace files never leak (B05)
  let lastContextKey = ''
  effect(() => {
    const key = `${activeSessionId() ?? '__new__'}::${currentProjectDir() ?? ''}`
    if (key === lastContextKey) return
    lastContextKey = key
    queueMicrotask(() => clearSuggestions())
  })

  const loadDynamicSuggestions = async (
    trigger: '@' | '/',
    query: string,
    subMode?: 'session' | 'skill'
  ) => {
    const seq = ++suggestionQuerySeq
    suggestionsError.set(null)
    suggestionsEmptyMessage.set(null)

    if (trigger === '/') {
      suggestionsLoading.set(false)
      const slashItems = buildSlashSuggestions(query, acpSessionCommands())
      suggestions.set(slashItems)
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
        suggestionsLoading.set(true)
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
          } else if (localMatches.length === 0) {
            suggestionsEmptyMessage.set(tr('chat.spotlight.emptyTitle'))
          }
        } catch (err) {
          if (seq === suggestionQuerySeq && localMatches.length === 0) {
            suggestionsError.set(err instanceof Error ? err.message : String(err))
          }
        } finally {
          if (seq === suggestionQuerySeq) suggestionsLoading.set(false)
        }
      }
      return
    }

    if (subMode === 'skill') {
      if (coreStatus().state !== 'ready') {
        suggestions.set([])
        suggestionsLoading.set(false)
        return
      }
      suggestionsLoading.set(true)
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
        if (filtered.length === 0) {
          suggestionsEmptyMessage.set(tr('chat.spotlight.emptyTitle'))
        }
      } catch (err) {
        if (seq === suggestionQuerySeq) {
          suggestions.set([])
          suggestionsError.set(err instanceof Error ? err.message : String(err))
        }
      } finally {
        if (seq === suggestionQuerySeq) suggestionsLoading.set(false)
      }
      return
    }

    // Standard `@` trigger: show matching static mentions immediately, then query real workspace files (B05)
    const baseItems = filterSuggestions('@', query)
    suggestions.set(baseItems)
    highlightedIndex.set(0)

    const rootDir = currentProjectDir()
    if (coreStatus().state === 'ready' && rootDir) {
      suggestionsLoading.set(true)
      try {
        const workspaceClient = createWorkspaceClient()
        if (!registeredMentionWorkspaces.has(rootDir)) {
          await workspaceClient.registerWorkspace(rootDir, 'workspace')
          registeredMentionWorkspaces.add(rootDir)
        }
        if (seq !== suggestionQuerySeq) return
        let rawFiles = query
          ? await workspaceClient.searchFiles(rootDir, query)
          : await workspaceClient.readDirectory(rootDir)
        if (seq !== suggestionQuerySeq) return

        // If query matched nothing via searchFiles (e.g. cold index), fall back to shallow directory prefix filter
        if (query && (!rawFiles || rawFiles.length === 0)) {
          const dirEntries = await workspaceClient.readDirectory(rootDir).catch(() => [])
          if (seq !== suggestionQuerySeq) return
          const lowerQ = query.toLowerCase()
          rawFiles = dirEntries.filter(
            (node) =>
              node.name.toLowerCase().includes(lowerQ) || node.path.toLowerCase().includes(lowerQ)
          )
        }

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
        const combined = [...fileItems, ...baseItems]
        suggestions.set(combined)
        highlightedIndex.set(0)
        if (combined.length === 0 && query) {
          suggestionsEmptyMessage.set(tr('chat.workspace.files.empty'))
        }
      } catch (err) {
        registeredMentionWorkspaces.delete(rootDir)
        if (seq === suggestionQuerySeq) {
          suggestionsError.set(err instanceof Error ? err.message : String(err))
        }
      } finally {
        if (seq === suggestionQuerySeq) suggestionsLoading.set(false)
      }
    } else if (baseItems.length === 0 && query) {
      suggestionsEmptyMessage.set(tr('chat.spotlight.emptyTitle'))
    }
  }

  const updateText = (next: string) => {
    if (isNewTurnLocked()) return
    updateComposerDraft(activeSessionId(), (prev) => ({ ...prev, text: next }), currentAgentId())
    const trig = detectComposerTrigger(next)
    if (trig) {
      void loadDynamicSuggestions(trig.trigger, trig.query, trig.subMode)
    } else {
      clearSuggestions()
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
      // Always route `/clear` through the shared confirmation dialog (Q12)
      requestClearSessionConfirm(sid)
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
      clearSuggestions()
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
      clearSuggestions()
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
    clearSuggestions()
  }

  const handleSuggestionKeyAction = (action: 'down' | 'up' | 'accept' | 'dismiss'): boolean => {
    if (isComposing()) return false
    const hasPopover =
      suggestions().length > 0 ||
      suggestionsLoading() ||
      Boolean(suggestionsError()) ||
      Boolean(suggestionsEmptyMessage())
    if (!hasPopover) return false

    const now = Date.now()
    if (action === lastHandledNavKey && now - lastHandledNavAt < 24) {
      return true
    }
    lastHandledNavKey = action
    lastHandledNavAt = now

    if (action === 'dismiss') {
      clearSuggestions()
      return true
    }
    const list = suggestions()
    if (list.length === 0) return false
    if (action === 'down') {
      highlightedIndex.update((i) => (i + 1) % list.length)
      return true
    }
    if (action === 'up') {
      highlightedIndex.update((i) => (i - 1 + list.length) % list.length)
      return true
    }
    const chosen = list[highlightedIndex()] ?? list[0]
    if (chosen) {
      void applySuggestion(chosen)
      return true
    }
    return false
  }

  const hasOpenSuggestions = () =>
    suggestions().length > 0 ||
    suggestionsLoading() ||
    Boolean(suggestionsError()) ||
    Boolean(suggestionsEmptyMessage())

  // Keep a derived boolean so async suggestion refreshes do not tear down and leak keybindings (B07).
  const suggestionKeysActive = computed(() => hasOpenSuggestions() && !isComposing())

  // Keyboard navigation while SuggestionPopover is open (B07) — works over native focused text inputs!
  effect(() => {
    if (!suggestionKeysActive()) return
    try {
      return keymap.bind(
        {
          down: () => {
            handleSuggestionKeyAction('down')
          },
          up: () => {
            handleSuggestionKeyAction('up')
          },
          tab: () => {
            handleSuggestionKeyAction('accept')
          },
          enter: () => {
            handleSuggestionKeyAction('accept')
          },
          escape: () => {
            handleSuggestionKeyAction('dismiss')
          }
        },
        { when: 'always', overFocused: true, scope: 'app' }
      )
    } catch {
      return undefined
    }
  })

  const handleSend = () => {
    if (isComposing()) return
    if (!activeSessionId() && isSubmittingNewTurn()) return
    if (lastHandledNavKey === 'accept' && Date.now() - lastHandledNavAt < 50) return
    const list = suggestions()
    if (list.length > 0) {
      handleSuggestionKeyAction('accept')
      return
    }
    const value = text().trim()
    const currentAtts = attachments()
    const currentInline = inlineItems()
    if (!value && currentAtts.length === 0) return

    // Intercept exact built-in slash commands even if typed manually (B08 / Q12)
    const lower = value.toLowerCase()
    if (lower === '/compact' || lower === '/clear' || lower === '/new') {
      updateComposerDraft(activeSessionId(), (prev) => ({ ...prev, text: '' }), currentAgentId())
      void executeSlashCommand(lower.slice(1))
      return
    }

    clearSuggestions()
    void sendChatMessage(value, currentAtts, currentInline)
  }

  const addAttachmentsToTargetDraft = (
    next: PendingAttachment[],
    targetSessionId: string | null,
    targetAgentId: string
  ) => {
    if (next.length === 0) return
    // Never write into a session that was deleted while preparing attachments (Q10)
    if (targetSessionId && !sessions().some((s) => s.id === targetSessionId)) {
      return
    }
    updateComposerDraft(
      targetSessionId,
      (prev) => ({ ...prev, attachments: [...prev.attachments, ...next] }),
      targetAgentId
    )
  }

  const handleAttachFiles = async () => {
    const targetSessionId = activeSessionId()
    const targetAgentId = currentAgentId()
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
              mimeType: prepared.mimeType || guessMimeFromName(baseName),
              size: prepared.size,
              previewUri:
                prepared.thumbnail ||
                (prepared.mimeType?.startsWith('image/') ? `file://${filePath}` : undefined),
              preparedFile: prepared
            })
          } catch (error) {
            pushToast({
              title: tr('common.error.operationFailed'),
              description: `${baseName}: ${error instanceof Error ? error.message : String(error)}`,
              tone: 'error',
              durationMs: 3200
            })
          }
        }
        addAttachmentsToTargetDraft(next, targetSessionId, targetAgentId)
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
          mimeType: file.type || guessMimeFromName(resolvedName),
          size: file.size
        })
      }
      addAttachmentsToTargetDraft(next, targetSessionId, targetAgentId)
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

  const handlePasteEvent = async (
    pastedFiles: File[],
    pastedUris: string[],
    targetSessionId: string | null,
    targetAgentId: string
  ) => {
    const fileClient = coreStatus().state === 'ready' ? createFileClient() : null
    const next: PendingAttachment[] = []
    const seenLocalPaths = new Set<string>()
    const seenUriNames = new Set<string>()
    const uriImageSizes = new Set<number>()

    // 1. Process file:// URIs first (Finder / file manager copy-paste keeps exact local paths).
    for (const [idx, rawUri] of pastedUris.entries()) {
      const trimmedUri = rawUri.trim()
      if (!trimmedUri) continue
      const localPath = fileUriToLocalPath(trimmedUri)
      if (!localPath) {
        pushToast({
          title: tr('common.error.operationFailed'),
          description: `${trimmedUri}: ${tr('chat.input.pasteUnsupported')}`,
          tone: 'warning',
          durationMs: 4000
        })
        continue
      }
      if (seenLocalPaths.has(localPath)) continue
      seenLocalPaths.add(localPath)
      const baseName = localPath.split(/[/\\]/).pop() || 'file'
      const guessedMime = guessMimeFromName(baseName)
      try {
        if (fileClient) {
          const prepared = await fileClient.prepareFile(localPath)
          if (!prepared) {
            throw new Error(tr('chat.input.pasteUnsupported'))
          }
          const mime = prepared.mimeType || guessedMime
          if (mime.startsWith('image/') && typeof prepared.size === 'number') {
            uriImageSizes.add(prepared.size)
          }
          seenUriNames.add(baseName.toLowerCase())
          next.push({
            id: `paste-uri-${Date.now()}-${idx}`,
            name: prepared.name || baseName,
            path: prepared.path || localPath,
            mimeType: mime,
            size: prepared.size,
            previewUri:
              prepared.thumbnail || (mime.startsWith('image/') ? `file://${localPath}` : undefined),
            preparedFile: prepared
          })
        } else {
          seenUriNames.add(baseName.toLowerCase())
          next.push({
            id: `paste-uri-${Date.now()}-${idx}`,
            name: baseName,
            path: localPath,
            mimeType: guessedMime,
            previewUri: guessedMime.startsWith('image/') ? `file://${localPath}` : undefined
          })
        }
      } catch (error) {
        pushToast({
          title: tr('common.error.operationFailed'),
          description: `${baseName}: ${error instanceof Error ? error.message : String(error)}`,
          tone: 'error',
          durationMs: 3600
        })
      }
    }

    // 2. Process raw File blobs (screenshots, image copies, or direct file bytes) without dropping URIs (R06).
    for (const [idx, file] of pastedFiles.entries()) {
      const origName = file.name || (file.type?.startsWith('image/') ? 'image.png' : 'pasted-file')
      if (seenUriNames.has(origName.toLowerCase())) {
        continue
      }
      const mimeType = file.type || guessMimeFromName(origName)
      const isImage = mimeType.startsWith('image/')
      const extMatch = origName.match(/(\.[a-z0-9]{1,8})$/i)
      const ext =
        extMatch?.[1] ??
        (mimeType === 'image/jpeg'
          ? '.jpg'
          : mimeType === 'image/webp'
            ? '.webp'
            : isImage
              ? '.png'
              : '.txt')
      const uniqueName = `paste-${Date.now()}-${idx}-${Math.random().toString(36).slice(2, 6)}${ext}`

      try {
        const buffer = await file.arrayBuffer()
        const bytes = new Uint8Array(buffer)
        if (file.size > 0 && bytes.byteLength === 0) {
          pushToast({
            title: tr('common.error.operationFailed'),
            description: `${origName}: ${tr('chat.input.pasteUnsupported')}`,
            tone: 'warning',
            durationMs: 4000
          })
          continue
        }
        // macOS Finder copy of an image often provides both file:// URI and a generic image.png bitmap
        if (
          isImage &&
          uriImageSizes.size > 0 &&
          /^image\.(png|tiff?|jpe?g|webp)$/i.test(origName) &&
          uriImageSizes.has(bytes.byteLength)
        ) {
          continue
        }
        const base64 = bytesToBase64(bytes)
        const dataUri = `data:${mimeType};base64,${base64}`

        if (fileClient) {
          let savedPath: string
          if (isImage) {
            // Core's file.writeImageBase64 strictly requires `data:image/...` prefix (B02)
            savedPath = await fileClient.writeImageBase64({
              name: uniqueName,
              content: dataUri
            })
          } else {
            // Route non-image pasted bytes through Core temp staging instead of sandboxed fs/promises (R06)
            savedPath = await fileClient.writeTempBase64({
              name: uniqueName,
              contentBase64: base64
            })
          }
          const prepared = await fileClient.prepareFile(savedPath, mimeType)
          if (!prepared) {
            throw new Error(tr('chat.input.pasteUnsupported'))
          }
          next.push({
            id: `paste-${Date.now()}-${idx}`,
            name: origName,
            path: prepared.path || savedPath,
            mimeType: prepared.mimeType || mimeType,
            size: prepared.size ?? bytes.byteLength,
            previewUri: prepared.thumbnail || (isImage ? dataUri : undefined),
            preparedFile: {
              ...prepared,
              name: origName,
              thumbnail: prepared.thumbnail || (isImage ? dataUri : undefined)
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
          previewUri: isImage ? dataUri : undefined
        })
      } catch (error) {
        pushToast({
          title: tr('common.error.operationFailed'),
          description: `${origName}: ${error instanceof Error ? error.message : String(error)}`,
          tone: 'error',
          durationMs: 3600
        })
      }
    }

    if (next.length > 0) {
      addAttachmentsToTargetDraft(next, targetSessionId, targetAgentId)
    }
  }

  const wrapperClass = () => (props.inset ? 'w-full' : 'w-full px-6 pb-3 pt-1 items-center')

  return (
    <View class={wrapperClass()}>
      <View class="w-full" style={props.maxWidth ? { maxWidth: props.maxWidth } : undefined}>
        <SuggestionPopover
          items={suggestions()}
          highlightedIndex={highlightedIndex()}
          loading={suggestionsLoading()}
          error={suggestionsError()}
          emptyMessage={suggestionsEmptyMessage()}
          onSelect={(item) => void applySuggestion(item)}
        />

        <View
          class="rounded-2xl border border-input/70 bg-card overflow-hidden"
          onFileDrop={(ev) => {
            if (isNewTurnLocked()) return
            const droppedUris = ev.uris ?? []
            const droppedFiles: File[] = []
            for (const entry of ev.files ?? []) {
              if (entry.status === 'tooLarge') {
                const sizeLabel =
                  entry.size >= 1024 * 1024
                    ? `${(entry.size / 1024 / 1024).toFixed(1)} MB`
                    : `${Math.max(1, Math.round(entry.size / 1024))} KB`
                pushToast({
                  title: tr('common.error.operationFailed'),
                  description: `${entry.name} (${sizeLabel})`,
                  tone: 'error',
                  durationMs: 3600
                })
                continue
              }
              if (!entry.file) {
                pushToast({
                  title: tr('common.error.operationFailed'),
                  description: `${entry.name}: ${tr('chat.input.pasteUnsupported')}`,
                  tone: 'warning',
                  durationMs: 4000
                })
                continue
              }
              droppedFiles.push(entry.file)
            }
            if (droppedFiles.length > 0 || droppedUris.length > 0) {
              void handlePasteEvent(droppedFiles, droppedUris, activeSessionId(), currentAgentId())
            }
          }}
        >
          <AttachmentShelf
            attachments={attachments()}
            inlineItems={inlineItems()}
            onRemove={(id) => {
              if (isNewTurnLocked()) return
              updateComposerDraft(
                activeSessionId(),
                (prev) => ({
                  ...prev,
                  attachments: prev.attachments.filter((a) => a.id !== id)
                }),
                currentAgentId()
              )
            }}
            onRemoveInlineItem={(idx) => {
              if (isNewTurnLocked()) return
              updateComposerDraft(
                activeSessionId(),
                (prev) => ({
                  ...prev,
                  inlineItems: prev.inlineItems.filter((_, i) => i !== idx)
                }),
                currentAgentId()
              )
            }}
          />

          <View
            captureKeys={suggestionKeysActive() ? ['up', 'down', 'tab', 'escape'] : 'none'}
            class="px-3.5 pt-3 pb-1.5"
            style={{ minHeight: 62, maxHeight: 180 }}
          >
            <BaseInput
              ref={(r) => {
                composerInputRef = r
                activeComposerInputRef = r
              }}
              testID="chat-composer-input"
              multiline
              autoCorrect={false}
              autoCapitalize="none"
              readonly={isNewTurnLocked()}
              pasteBehavior="report"
              value={text()}
              placeholder={tr('chat.input.placeholder')}
              submitBehavior="submit"
              class={`flex-1 text-sm text-foreground${isNewTurnLocked() ? ' opacity-60' : ''}`}
              style={{ fontSize: Math.round(14 * uiFontScale()) }}
              onChange={(ev) => updateText(ev.value)}
              onCompositionChange={(ev) => isComposing.set(ev.composing)}
              onKeyDown={(ev) => {
                if (!hasOpenSuggestions() || isComposing() || isNewTurnLocked()) return
                if (ev.key === 'ArrowDown') handleSuggestionKeyAction('down')
                else if (ev.key === 'ArrowUp') handleSuggestionKeyAction('up')
                else if (ev.key === 'Tab') handleSuggestionKeyAction('accept')
                else if (ev.key === 'Escape') handleSuggestionKeyAction('dismiss')
              }}
              onPaste={(ev) => {
                if (isNewTurnLocked()) return
                const targetSid = activeSessionId()
                const targetAid = currentAgentId()
                const oversizedList = ev.tooLarge ?? []
                if (oversizedList.length > 0) {
                  for (const oversized of oversizedList) {
                    const sizeLabel =
                      oversized.size >= 1024 * 1024
                        ? `${(oversized.size / 1024 / 1024).toFixed(1)} MB`
                        : `${Math.max(1, Math.round(oversized.size / 1024))} KB`
                    pushToast({
                      title: tr('common.error.operationFailed'),
                      description: `${oversized.name} (${sizeLabel})`,
                      tone: 'error',
                      durationMs: 3600
                    })
                  }
                }
                const pastedFiles = ev.files ?? []
                const pastedUris = ev.uris ?? []
                if (pastedFiles.length > 0 || pastedUris.length > 0) {
                  void handlePasteEvent(pastedFiles, pastedUris, targetSid, targetAid)
                }

                // With pasteBehavior="report", insert genuine user text via InputRef.insertText
                // while suppressing macOS synthetic file path / URI text on file pastes (S02).
                const pasteText = ev.text ?? ''
                if (pasteText && !isPastedTextOnlyFilePaths(pasteText, pastedUris, pastedFiles)) {
                  if (composerInputRef) {
                    composerInputRef.insertText(pasteText)
                  } else {
                    updateText(`${text()}${pasteText}`)
                  }
                } else if (
                  !pasteText &&
                  !ev.html &&
                  pastedFiles.length === 0 &&
                  pastedUris.length === 0 &&
                  oversizedList.length === 0
                ) {
                  // Surface explicit feedback when host delivers no readable payload for a paste gesture (R06)
                  pushToast({
                    title: tr('common.error.operationFailed'),
                    description: tr('chat.input.pasteUnsupported'),
                    tone: 'warning',
                    durationMs: 4000
                  })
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
            canSend={
              Boolean(text().trim() || attachments().length > 0) &&
              !(isSubmittingNewTurn() && !activeSessionId())
            }
            onAttachFile={() => {
              if (!isNewTurnLocked()) void handleAttachFiles()
            }}
            onInsertVoiceTranscript={(transcript) => {
              if (isNewTurnLocked()) return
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
