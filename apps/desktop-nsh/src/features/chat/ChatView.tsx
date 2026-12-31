import { cleanup, effect, keymap, signal, Text, token, View } from 'nsh'
import { Button as BaseButton, Input as BaseInput } from 'nsh/base'
import { MAX_PENDING_INPUTS } from '@shared/pendingInput'
import {
  coreStatus,
  createSessionClient,
  offlinePreviewMode,
  showNativeSaveDialog,
  writeGrantedFile
} from '../../api'
import { pendingSessionShortcutAction } from '../../shell/shortcutManager'
import {
  nativeGlassPillStyle,
  nativeMaterialEnabled,
  traceDebugEnabled,
  uiFontScale
} from '../../stores/app'
import {
  activePendingInputs,
  activePendingInteraction,
  activePendingResumeAvailable,
  clearSessionMessages,
  deleteQueuedInputItem,
  moveQueuedInputItem,
  resumeQueuedInputs,
  retryQueuedInputItem,
  steerQueuedInputItem,
  syncChatSearchSession
} from '../../stores/chatStreamStore'
import {
  basenameOfPath,
  defaultChatWorkspacePath,
  pickWorkspaceFolder,
  projects
} from '../../stores/projectStore'
import {
  activeSession,
  activeSessionId,
  deleteSession,
  moveSessionToProject,
  renameSession,
  togglePinSession
} from '../../stores/sessionStore'
import {
  chatSearchOpen,
  pendingClearSessionRequest,
  sidePanelOpen,
  tapeInspectorOpen,
  toggleSidePanel
} from '../../stores/uiLayoutStore'
import { Badge, Button, ConfirmDialog, Dialog, DropdownMenu, Icon, pushToast, tr } from '../../ui'
import { ChatComposer } from '../composer/ChatComposer'
import { ChatInteractionDock } from './ChatInteractionDock'
import { MessageList } from './MessageList'
import { closeChatSearch, MessageSearchBar, openChatSearch } from './MessageSearchBar'

/**
 * Active conversation view matching DeepChat's ChatTopBar.vue + ChatPage:
 * quiet borderless top bar with inline rename, export, move, clear, confirm-delete,
 * centered virtualized message stream, and bottom-docked composer.
 */
export function ChatView() {
  const editingTitle = signal(false)
  const titleDraft = signal('')
  const deleteConfirmOpen = signal(false)
  const deleteBusy = signal(false)
  const clearConfirmOpen = signal(false)
  const clearBusy = signal(false)
  const moveDialogOpen = signal(false)
  const exportBusy = signal(false)
  const dockHeight = signal(156)

  const session = () => activeSession()
  const showProjectBreadcrumb = () => {
    const dir = session()?.projectDir?.trim()
    if (!dir) return false
    const defaultChat = defaultChatWorkspacePath()?.trim()
    if (defaultChat && dir === defaultChat) return false
    return true
  }

  let handledActionNonce = 0
  effect(() => {
    const action = pendingSessionShortcutAction()
    const current = session()
    if (!action || !current || action.sessionId !== current.id) return
    if (action.nonce === handledActionNonce) return
    handledActionNonce = action.nonce
    if (action.type === 'clear') {
      queueMicrotask(() => clearConfirmOpen.set(true))
    } else if (action.type === 'delete') {
      queueMicrotask(() => deleteConfirmOpen.set(true))
    }
  })

  let handledClearNonce = 0
  effect(() => {
    const req = pendingClearSessionRequest()
    const current = session()
    if (!req || !current || req.sessionId !== current.id) return
    if (req.nonce === handledClearNonce) return
    handledClearNonce = req.nonce
    queueMicrotask(() => clearConfirmOpen.set(true))
  })

  // Open & focus in-chat search via Cmd+F / Ctrl+F in the main chat window.
  effect(() => {
    try {
      return keymap.bind(
        {
          'cmd+f': () => openChatSearch(),
          'ctrl+f': () => openChatSearch()
        },
        { when: 'always', scope: 'window' }
      )
    } catch {
      return undefined
    }
  })

  // Reset search state on any active session transition or when leaving ChatView.
  let lastObservedSearchSessionId = activeSessionId()
  effect(() => {
    const sid = activeSessionId()
    if (sid === lastObservedSearchSessionId) return
    lastObservedSearchSessionId = sid
    queueMicrotask(() => syncChatSearchSession(sid))
  })

  cleanup(() => {
    queueMicrotask(() => {
      if (!activeSessionId()) {
        syncChatSearchSession(null)
      }
    })
  })

  const beginInlineRename = () => {
    const current = session()
    if (!current) return
    titleDraft.set(current.title)
    editingTitle.set(true)
  }

  const commitInlineRename = async () => {
    const current = session()
    const nextTitle = titleDraft().trim()
    editingTitle.set(false)
    if (!current || !nextTitle || nextTitle === current.title) return
    await renameSession(current.id, nextTitle)
  }

  const handleExportFormat = async (format: 'markdown' | 'html' | 'txt' | 'nowledge-mem') => {
    const current = session()
    if (!current || exportBusy()) return
    if (coreStatus().state !== 'ready') {
      pushToast({
        title: tr('common.error.operationFailed'),
        description: 'Core runtime is unavailable.',
        tone: 'error'
      })
      return
    }
    exportBusy.set(true)
    try {
      const exported = await createSessionClient().exportSession(current.id, format)
      const ext =
        format === 'markdown'
          ? 'md'
          : format === 'html'
            ? 'html'
            : format === 'txt'
              ? 'txt'
              : 'json'
      const saveRes = await showNativeSaveDialog({
        title: tr('chat.topbar.share'),
        defaultPath: exported.filename || `${current.title || 'conversation'}.${ext}`,
        filters: [{ name: format.toUpperCase(), extensions: [ext] }]
      })
      if (saveRes.canceled || !saveRes.filePath) {
        return
      }
      await writeGrantedFile(saveRes.filePath, exported.content)
      pushToast({
        title: tr('common.export'),
        description: saveRes.filePath,
        tone: 'success',
        durationMs: 2800
      })
    } catch (error) {
      pushToast({
        title: tr('common.error.operationFailed'),
        description: error instanceof Error ? error.message : String(error),
        tone: 'error'
      })
    } finally {
      exportBusy.set(false)
    }
  }

  const handleExportObsidian = async (chooseVault: boolean) => {
    const current = session()
    if (!current || exportBusy()) return
    if (coreStatus().state !== 'ready') {
      pushToast({
        title: tr('common.error.operationFailed'),
        description: 'Core runtime is unavailable.',
        tone: 'error'
      })
      return
    }
    exportBusy.set(true)
    try {
      const res = await createSessionClient().exportSessionToObsidian(current.id, { chooseVault })
      if (res.status === 'exported') {
        pushToast({
          title: tr('thread.actions.exportObsidian'),
          description: res.filePath,
          tone: 'success',
          durationMs: 2800
        })
      }
    } catch (error) {
      pushToast({
        title: tr('common.error.operationFailed'),
        description: error instanceof Error ? error.message : String(error),
        tone: 'error'
      })
    } finally {
      exportBusy.set(false)
    }
  }

  const handleMoveToDir = async (dir: string | null) => {
    const current = session()
    if (!current) return
    const ok = await moveSessionToProject(current.id, dir)
    if (ok) {
      moveDialogOpen.set(false)
      pushToast({
        title: tr('thread.actions.moveConversation'),
        description: dir ? basenameOfPath(dir) : tr('chat.sidebar.chats'),
        tone: 'success',
        durationMs: 2200
      })
    }
  }

  return (
    <View testID="chat-view" class="flex-1 bg-background">
      <View class="h-12 flex-row items-center justify-between px-4 bg-background">
        <View class="flex-row items-center gap-1.5 flex-1">
          <If when={showProjectBreadcrumb()}>
            <View class="flex-row items-center gap-1">
              <Icon name="folder" size={14} color={token('muted-foreground')} />
              <Text class="text-xs text-muted-foreground truncate" style={{ maxWidth: 160 }}>
                {basenameOfPath(session()?.projectDir ?? '')}
              </Text>
              <Icon name="chevron-right" size={12} color={token('muted-foreground')} />
            </View>
          </If>

          <If when={!editingTitle()}>
            <BaseButton
              testID="chat-title-btn"
              accessibilityLabel={tr('thread.actions.rename')}
              onPress={beginInlineRename}
              class="flex-1 flex-row items-center rounded-md px-1.5 py-1 hover:bg-accent/60"
            >
              <Text
                class="text-sm font-medium text-foreground flex-1 truncate"
                style={{ fontSize: Math.round(14 * uiFontScale()) }}
              >
                {session()?.title ?? tr('common.newChat')}
              </Text>
            </BaseButton>
          </If>

          <If when={editingTitle()}>
            <View class="flex-1 flex-row items-center gap-1.5 pr-2">
              <BaseInput
                testID="chat-title-inline-input"
                value={titleDraft()}
                autoCorrect={false}
                autoCapitalize="none"
                autoFocus
                class="flex-1 h-7 px-2 rounded-md border border-primary bg-background text-sm text-foreground"
                onChange={(ev) => titleDraft.set(ev.value)}
                onSubmit={() => void commitInlineRename()}
                onBlur={() => void commitInlineRename()}
                onKeyDown={(ev) => {
                  if (ev.key === 'Escape') {
                    editingTitle.set(false)
                  }
                }}
              />
            </View>
          </If>
        </View>

        <View
          class={
            nativeMaterialEnabled()
              ? 'flex-row items-center gap-0.5 rounded-full px-1 py-0.5'
              : 'flex-row items-center gap-1'
          }
          style={nativeMaterialEnabled() ? nativeGlassPillStyle({ radius: 999 }) : undefined}
        >
          <BaseButton
            testID="chat-search-btn"
            accessibilityLabel={tr('chat.sidebar.searchCommand')}
            onPress={() => {
              if (chatSearchOpen()) {
                closeChatSearch()
              } else {
                openChatSearch()
              }
            }}
            class={
              chatSearchOpen()
                ? nativeMaterialEnabled()
                  ? 'h-7 w-7 rounded-full items-center justify-center bg-accent'
                  : 'h-7 w-7 rounded-md items-center justify-center bg-accent'
                : nativeMaterialEnabled()
                  ? 'h-7 w-7 rounded-full items-center justify-center hover:bg-accent'
                  : 'h-7 w-7 rounded-md items-center justify-center hover:bg-accent'
            }
          >
            <Icon name="search" size={15} color={token('muted-foreground')} />
          </BaseButton>

          <BaseButton
            testID="chat-workspace-btn"
            accessibilityLabel={tr('chat.workspace.title')}
            onPress={() => toggleSidePanel('workspace')}
            class={
              sidePanelOpen()
                ? nativeMaterialEnabled()
                  ? 'h-7 w-7 rounded-full items-center justify-center bg-accent'
                  : 'h-7 w-7 rounded-md items-center justify-center bg-accent'
                : nativeMaterialEnabled()
                  ? 'h-7 w-7 rounded-full items-center justify-center hover:bg-accent'
                  : 'h-7 w-7 rounded-md items-center justify-center hover:bg-accent'
            }
          >
            <Icon name="folder-tree" size={15} color={token('muted-foreground')} />
          </BaseButton>

          <If when={traceDebugEnabled() || offlinePreviewMode()}>
            <BaseButton
              testID="chat-inspector-btn"
              accessibilityLabel={tr('tapeInspector.actions.openSession')}
              onPress={() => tapeInspectorOpen.update((v) => !v)}
              class={
                nativeMaterialEnabled()
                  ? 'h-7 w-7 rounded-full items-center justify-center hover:bg-accent'
                  : 'h-7 w-7 rounded-md items-center justify-center hover:bg-accent'
              }
            >
              <Icon name="scan-search" size={15} color={token('muted-foreground')} />
            </BaseButton>
          </If>

          <If when={Boolean(session())}>
            <DropdownMenu
              align="end"
              items={[
                {
                  id: 'export-md',
                  label: `${tr('artifacts.markdownDocument')} (.md)`,
                  icon: 'file-text',
                  disabled: exportBusy(),
                  onSelect: () => void handleExportFormat('markdown')
                },
                {
                  id: 'export-html',
                  label: `${tr('artifacts.htmlDocument')} (.html)`,
                  icon: 'globe',
                  disabled: exportBusy(),
                  onSelect: () => void handleExportFormat('html')
                },
                {
                  id: 'export-txt',
                  label: `${tr('thread.actions.exportText')} (.txt)`,
                  icon: 'file-text',
                  disabled: exportBusy(),
                  onSelect: () => void handleExportFormat('txt')
                },
                {
                  id: 'export-nowledge',
                  label: `${tr('thread.actions.exportNowledgeMem')} (.json)`,
                  icon: 'brain',
                  disabled: exportBusy(),
                  onSelect: () => void handleExportFormat('nowledge-mem')
                },
                {
                  id: 'export-obsidian',
                  label: tr('thread.actions.exportObsidian'),
                  icon: 'book-open',
                  separatorBefore: true,
                  disabled: exportBusy(),
                  onSelect: () => void handleExportObsidian(false)
                },
                {
                  id: 'export-obsidian-vault',
                  label: tr('thread.actions.chooseObsidianVault'),
                  icon: 'folder-open',
                  disabled: exportBusy(),
                  onSelect: () => void handleExportObsidian(true)
                }
              ]}
              trigger={
                <View
                  testID="chat-export-btn"
                  accessibilityLabel={tr('chat.topbar.share')}
                  class={
                    nativeMaterialEnabled()
                      ? 'h-7 w-7 rounded-full items-center justify-center hover:bg-accent'
                      : 'h-7 w-7 rounded-md items-center justify-center hover:bg-accent'
                  }
                >
                  <Icon name="share" size={15} color={token('muted-foreground')} />
                </View>
              }
            />

            <DropdownMenu
              align="end"
              items={[
                {
                  id: 'rename',
                  label: tr('thread.actions.rename'),
                  icon: 'pencil',
                  onSelect: beginInlineRename
                },
                {
                  id: 'pin',
                  label: session()?.isPinned
                    ? tr('thread.actions.unpin')
                    : tr('thread.actions.pin'),
                  icon: 'pin',
                  onSelect: () => {
                    const s = session()
                    if (s) void togglePinSession(s.id)
                  }
                },
                {
                  id: 'move',
                  label: tr('thread.actions.moveConversation'),
                  icon: 'arrow-right',
                  onSelect: () => moveDialogOpen.set(true)
                },
                {
                  id: 'clear',
                  label: tr('thread.actions.cleanMessages'),
                  icon: 'x',
                  onSelect: () => clearConfirmOpen.set(true)
                },
                {
                  id: 'delete',
                  label: tr('thread.actions.delete'),
                  icon: 'trash-2',
                  destructive: true,
                  separatorBefore: true,
                  onSelect: () => deleteConfirmOpen.set(true)
                }
              ]}
              trigger={
                <View
                  testID="chat-more-btn"
                  accessibilityLabel={tr('chat.topbar.more')}
                  class={
                    nativeMaterialEnabled()
                      ? 'h-7 w-7 rounded-full items-center justify-center hover:bg-accent'
                      : 'h-7 w-7 rounded-md items-center justify-center hover:bg-accent'
                  }
                >
                  <Icon name="more-horizontal" size={15} color={token('muted-foreground')} />
                </View>
              }
            />
          </If>
        </View>
      </View>

      <MessageSearchBar />

      <View class="flex-1 relative">
        <MessageList
          bottomInset={nativeMaterialEnabled() ? Math.max(156, dockHeight() + 20) : 16}
          scrollPillBottomOffset={nativeMaterialEnabled() ? Math.max(140, dockHeight() + 12) : 12}
        />

        <View
          class={nativeMaterialEnabled() ? 'absolute left-0 right-0 bottom-0' : 'w-full'}
          style={nativeMaterialEnabled() ? { pointerEvents: 'box-none' } : undefined}
          onLayout={(ev) => {
            const nextHeight = Math.ceil(ev.bounds.size.height)
            if (nextHeight > 0 && Math.abs(nextHeight - dockHeight()) > 1) {
              dockHeight.set(nextHeight)
            }
          }}
        >
          <If when={activePendingInputs().length > 0}>
            <View
              testID="chat-pending-input-lane"
              class={
                nativeMaterialEnabled()
                  ? 'w-full px-6 pb-2 items-center'
                  : 'px-6 py-2 border-t border-border bg-muted/40 items-center'
              }
              style={nativeMaterialEnabled() ? { pointerEvents: 'box-none' } : undefined}
            >
              <View
                class={
                  nativeMaterialEnabled() ? 'w-full rounded-2xl p-2.5 gap-1.5' : 'w-full gap-1.5'
                }
                style={[
                  { maxWidth: 780, pointerEvents: 'auto' },
                  nativeMaterialEnabled()
                    ? nativeGlassPillStyle({ radius: 16, elevated: true })
                    : undefined
                ]}
              >
                <View class="flex-row items-center justify-between">
                  <View class="flex-row items-center gap-1.5">
                    <Badge
                      label={tr('chat.pendingInput.queueCount', {
                        count: activePendingInputs().length,
                        max: MAX_PENDING_INPUTS
                      })}
                      variant="secondary"
                    />
                  </View>
                  <If when={activePendingResumeAvailable()}>
                    <BaseButton
                      testID="pending-input-resume-btn"
                      accessibilityLabel={tr('chat.pendingInput.resume')}
                      onPress={() => {
                        const sid = activeSessionId()
                        if (sid) void resumeQueuedInputs(sid)
                      }}
                      class="h-6 px-2 rounded flex-row items-center gap-1 hover:bg-accent"
                    >
                      <Icon name="play" size={11} color={token('primary')} />
                      <Text class="text-xs text-primary">{tr('chat.pendingInput.resume')}</Text>
                    </BaseButton>
                  </If>
                </View>
                <Each of={activePendingInputs()}>
                  {(item, idx) => (
                    <View
                      testID={`pending-input-item-${item().id}`}
                      class="flex-row items-center justify-between gap-2 rounded-lg border border-border/70 bg-card/80 px-2.5 py-1.5"
                      style={{ borderCurve: 'continuous' }}
                    >
                      <View class="flex-row items-center gap-2 flex-1 min-w-0">
                        <Text class="text-xs text-muted-foreground">#{idx() + 1}</Text>
                        <Text class="text-xs text-foreground flex-1 truncate">
                          {item().payload?.text ||
                            tr('chat.pendingInput.attachmentsOnly', {
                              count: item().payload?.files?.length ?? 1
                            })}
                        </Text>
                        <If when={item().state === 'blocked' || item().state === 'retry_required'}>
                          <Badge
                            label={
                              item().state === 'retry_required'
                                ? tr('chat.pendingInput.retryRequired')
                                : tr('chat.attachments.pending.blocked')
                            }
                            variant="warning"
                          />
                        </If>
                      </View>
                      <View class="flex-row items-center gap-0.5 shrink-0">
                        <If when={item().state === 'retry_required' || item().state === 'blocked'}>
                          <BaseButton
                            accessibilityLabel={tr('chat.pendingInput.retry')}
                            onPress={() => void retryQueuedInputItem(item().sessionId, item().id)}
                            class="h-6 w-6 rounded hover:bg-accent items-center justify-center"
                          >
                            <Icon name="refresh-cw" size={12} color={token('foreground')} />
                          </BaseButton>
                        </If>
                        <If when={idx() > 0}>
                          <BaseButton
                            accessibilityLabel={tr('chat.pendingInput.reorder')}
                            onPress={() =>
                              void moveQueuedInputItem(item().sessionId, item().id, idx() - 1)
                            }
                            class="h-6 w-6 rounded hover:bg-accent items-center justify-center"
                          >
                            <Icon name="chevron-up" size={12} color={token('muted-foreground')} />
                          </BaseButton>
                        </If>
                        <If when={idx() < activePendingInputs().length - 1}>
                          <BaseButton
                            accessibilityLabel={tr('chat.pendingInput.reorder')}
                            onPress={() =>
                              void moveQueuedInputItem(item().sessionId, item().id, idx() + 1)
                            }
                            class="h-6 w-6 rounded hover:bg-accent items-center justify-center"
                          >
                            <Icon name="chevron-down" size={12} color={token('muted-foreground')} />
                          </BaseButton>
                        </If>
                        <BaseButton
                          testID={`pending-input-steer-${item().id}`}
                          accessibilityLabel={tr('chat.pendingInput.toSteer')}
                          onPress={() => void steerQueuedInputItem(item().sessionId, item().id)}
                          class="h-6 px-1.5 rounded hover:bg-accent items-center justify-center"
                        >
                          <Text class="text-xs text-primary">{tr('chat.pendingInput.steer')}</Text>
                        </BaseButton>
                        <BaseButton
                          testID={`pending-input-remove-${item().id}`}
                          accessibilityLabel={tr('chat.pendingInput.remove')}
                          onPress={() => void deleteQueuedInputItem(item().sessionId, item().id)}
                          class="h-6 w-6 rounded hover:bg-accent items-center justify-center"
                        >
                          <Icon name="x" size={12} color={token('muted-foreground')} />
                        </BaseButton>
                      </View>
                    </View>
                  )}
                </Each>
              </View>
            </View>
          </If>

          <ChatInteractionDock maxWidth={780} />

          <If when={!activePendingInteraction()}>
            <ChatComposer maxWidth={780} />
          </If>
        </View>
      </View>

      <ConfirmDialog
        open={clearConfirmOpen()}
        testID="chat-clear-confirm-dialog"
        title={tr('dialog.cleanMessages.title')}
        description={
          session()?.title
            ? `${session()!.title} — ${tr('dialog.cleanMessages.description')}`
            : tr('dialog.cleanMessages.description')
        }
        confirmLabel={tr('common.confirm')}
        cancelLabel={tr('common.cancel')}
        destructive
        loading={clearBusy()}
        onConfirm={() => {
          const s = session()
          if (!s || clearBusy()) return
          clearBusy.set(true)
          void clearSessionMessages(s.id)
            .then((ok) => {
              if (ok) {
                pushToast({
                  title: tr('thread.actions.cleanMessages'),
                  tone: 'info',
                  durationMs: 2000
                })
              }
            })
            .finally(() => {
              clearBusy.set(false)
              clearConfirmOpen.set(false)
            })
        }}
        onCancel={() => {
          if (!clearBusy()) clearConfirmOpen.set(false)
        }}
      />

      <ConfirmDialog
        open={deleteConfirmOpen()}
        testID="chat-delete-confirm-dialog"
        title={tr('dialog.delete.title')}
        description={session()?.title ?? tr('dialog.delete.description')}
        confirmLabel={tr('dialog.delete.confirm')}
        cancelLabel={tr('dialog.cancel')}
        destructive
        loading={deleteBusy()}
        onConfirm={() => {
          const s = session()
          if (!s || deleteBusy()) return
          deleteBusy.set(true)
          void deleteSession(s.id).finally(() => {
            deleteBusy.set(false)
            deleteConfirmOpen.set(false)
          })
        }}
        onCancel={() => {
          if (!deleteBusy()) deleteConfirmOpen.set(false)
        }}
      />

      <Dialog
        open={moveDialogOpen()}
        testID="chat-move-project-dialog"
        title={tr('thread.actions.moveConversation')}
        description="Choose a workspace folder for this conversation."
        width={460}
        onClose={() => moveDialogOpen.set(false)}
        footer={
          <>
            <Button
              variant="outline"
              label={tr('common.project.openFolder')}
              icon="folder-open"
              onPress={() => {
                void pickWorkspaceFolder().then((picked) => {
                  if (picked) void handleMoveToDir(picked)
                })
              }}
            />
            <Button
              variant="ghost"
              label={tr('common.cancel')}
              onPress={() => moveDialogOpen.set(false)}
            />
          </>
        }
      >
        <View class="gap-1.5">
          <BaseButton
            selected={!showProjectBreadcrumb()}
            onPress={() => void handleMoveToDir(defaultChatWorkspacePath() || null)}
            class={
              !showProjectBreadcrumb()
                ? 'w-full flex-row items-center justify-between px-3 py-2 rounded-md bg-accent'
                : 'w-full flex-row items-center justify-between px-3 py-2 rounded-md hover:bg-accent focus-visible:bg-accent'
            }
          >
            <View class="flex-row items-center gap-2">
              <Icon name="message-square" size={14} color={token('muted-foreground')} />
              <Text class="text-sm text-foreground">{tr('chat.sidebar.chats')}</Text>
            </View>
            <If when={!showProjectBreadcrumb()}>
              <Icon name="check" size={14} color={token('primary')} />
            </If>
          </BaseButton>
          <Each of={projects()}>
            {(proj) => {
              const isSelected = () => session()?.projectDir === proj().path
              return (
                <BaseButton
                  selected={isSelected()}
                  onPress={() => void handleMoveToDir(proj().path)}
                  class={
                    isSelected()
                      ? 'w-full flex-row items-center justify-between px-3 py-2 rounded-md bg-accent'
                      : 'w-full flex-row items-center justify-between px-3 py-2 rounded-md hover:bg-accent focus-visible:bg-accent'
                  }
                >
                  <View class="flex-row items-center gap-2 flex-1 min-w-0">
                    <Icon name="folder" size={14} color={token('muted-foreground')} />
                    <View class="flex-1 min-w-0">
                      <Text class="text-sm text-foreground truncate">{proj().name}</Text>
                      <Text class="text-xs text-muted-foreground truncate">{proj().path}</Text>
                    </View>
                  </View>
                  <If when={isSelected()}>
                    <Icon name="check" size={14} color={token('primary')} />
                  </If>
                </BaseButton>
              )
            }}
          </Each>
        </View>
      </Dialog>
    </View>
  )
}
