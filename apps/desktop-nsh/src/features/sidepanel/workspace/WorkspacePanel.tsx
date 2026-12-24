import { cleanup, effect, signal, Text, View } from 'nsh'
import { ResizablePanel, ResizablePanelGroup } from 'nsh/base'
import { coreStatus, createProjectClient, offlinePreviewMode } from '../../../api'
import { selectedProjectPath } from '../../../stores/projectStore'
import { activeSession, activeSessionId } from '../../../stores/sessionStore'
import { activeWorkspacePath, sidePanelOpen } from '../../../stores/uiLayoutStore'
import { Badge, Button, EmptyState, Icon, InlineError, Input, tr } from '../../../ui'
import {
  activeSessionManualRootOverride,
  activeSessionWorkspacePath,
  clearWorkspaceState,
  currentWorkspaceSessionKey,
  guardDirtyTabs,
  loadWorkspaceRoot,
  openWorkspaceFile,
  resolveWorkspaceRootForSession,
  searchWorkspaceFiles,
  setManualWorkspaceRootForSession,
  subscribeWorkspaceEvents,
  unwatchActiveWorkspace,
  workspaceError,
  workspaceGitState,
  workspaceNodes,
  workspaceSearchQuery,
  workspaceWatchStatus
} from './useWorkspaceSync'
import { WorkspaceFileTree } from './WorkspaceFileTree'
import { WorkspaceViewer } from './WorkspaceViewer'

export function WorkspacePanel() {
  const showGitOnly = signal(false)
  const unsubEvents = subscribeWorkspaceEvents()

  cleanup(() => {
    unsubEvents()
    void unwatchActiveWorkspace()
  })

  let lastLoadedKey = ''
  effect(() => {
    const status = coreStatus().state
    const panelOpen = sidePanelOpen()
    const sid = activeSessionId()
    const sessionKey = currentWorkspaceSessionKey()
    // Read reactive dependencies explicitly so session/project/manual changes re-trigger sync
    const _sessionDir = activeSession()?.projectDir?.trim() || null
    const _selectedDir = selectedProjectPath()?.trim() || null
    const _manualOverride = activeSessionManualRootOverride()
    void _sessionDir
    void _selectedDir
    void _manualOverride

    const targetDir = resolveWorkspaceRootForSession(sid)

    if (!panelOpen) {
      lastLoadedKey = ''
      queueMicrotask(() => void unwatchActiveWorkspace())
      return
    }

    if (status !== 'ready') {
      if (!offlinePreviewMode()) {
        lastLoadedKey = ''
        queueMicrotask(() => {
          activeWorkspacePath.set(targetDir)
          void unwatchActiveWorkspace()
        })
      } else {
        queueMicrotask(() => activeWorkspacePath.set(targetDir ?? '/workspace'))
      }
      return
    }

    const key = `${sessionKey}:${status}:${targetDir ?? ''}`
    if (key === lastLoadedKey) return
    lastLoadedKey = key

    if (targetDir) {
      queueMicrotask(() => void loadWorkspaceRoot(targetDir, { sessionKey }))
    } else if (!offlinePreviewMode()) {
      queueMicrotask(() => {
        void unwatchActiveWorkspace()
        clearWorkspaceState(sessionKey)
      })
    }
  })

  const handleChooseDirectory = async () => {
    if (coreStatus().state !== 'ready') return
    const sessionKey = currentWorkspaceSessionKey()
    try {
      const picked = await createProjectClient().selectDirectory()
      if (!picked) return
      guardDirtyTabs({
        sessionKey,
        actionDescription: 'switch the workspace folder',
        onProceed: () => {
          lastLoadedKey = `${sessionKey}:ready:${picked.trim()}`
          void setManualWorkspaceRootForSession(picked, sessionKey)
        }
      })
    } catch {
      // cancelled
    }
  }

  const watchStatusBanner = () => {
    const root = activeSessionWorkspacePath()
    const status = workspaceWatchStatus()
    if (!root || !status || status.health === 'healthy') return null
    return status.health === 'failed'
      ? tr('chat.workspace.files.watchStatus.failed')
      : tr('chat.workspace.files.watchStatus.degraded')
  }

  return (
    <View class="flex-1 bg-background">
      <View class="px-3 py-2 border-b border-border bg-card gap-2">
        <View class="flex-row items-center justify-between gap-2">
          <View class="flex-row items-center gap-1.5 flex-1 min-w-0 overflow-hidden">
            <Text class="text-xs font-semibold text-foreground truncate flex-1">
              {activeSessionWorkspacePath() ??
                (offlinePreviewMode() ? '/workspace' : tr('chat.workspace.title'))}
            </Text>
            <If when={workspaceGitState()?.branch}>
              {(branch) => <Badge label={branch()} variant="outline" />}
            </If>
          </View>
          <View class="flex-row items-center gap-1 shrink-0">
            <Button
              variant="ghost"
              size="icon"
              icon="folder-open"
              accessibilityLabel={tr('chat.workspace.files.noWorkspace.button')}
              onPress={() => void handleChooseDirectory()}
            />
            <Button
              variant={showGitOnly() ? 'secondary' : 'ghost'}
              size="sm"
              icon="git-branch"
              label={`${workspaceGitState()?.changes.length ?? 0}`}
              onPress={() => showGitOnly.update((v) => !v)}
            />
            <Button
              variant="ghost"
              size="icon"
              icon="refresh-cw"
              accessibilityLabel={tr('mcp.tools.refresh')}
              onPress={() => {
                const root = activeSessionWorkspacePath()
                if (root) {
                  void loadWorkspaceRoot(root, {
                    sessionKey: currentWorkspaceSessionKey(),
                    forceRefresh: true
                  })
                }
              }}
            />
          </View>
        </View>

        <Input
          testID="workspace-search-input"
          value={workspaceSearchQuery()}
          placeholder={tr('chat.sidebar.searchCommand')}
          onChange={(v) => void searchWorkspaceFiles(v)}
        />
      </View>

      <If when={watchStatusBanner()}>
        {(msg) => (
          <View
            testID="workspace-watch-status"
            class="mx-2 mt-2 px-2.5 py-1.5 rounded-md border border-border bg-muted flex-row items-center gap-1.5"
          >
            <Icon name="alert-triangle" size={13} />
            <Text class="text-xs text-muted-foreground flex-1">{msg()}</Text>
          </View>
        )}
      </If>

      <If when={workspaceError()}>
        {(err) => (
          <View class="p-2">
            <InlineError message={err()} />
          </View>
        )}
      </If>

      <If
        when={
          !offlinePreviewMode() &&
          !activeSessionWorkspacePath() &&
          workspaceNodes().length === 0 &&
          !workspaceError()
        }
      >
        <EmptyState
          icon="folder-open"
          title={tr('chat.workspace.files.noWorkspace.title')}
          description={tr('chat.workspace.files.noWorkspace.description')}
          actionLabel={tr('chat.workspace.files.noWorkspace.button')}
          onAction={() => void handleChooseDirectory()}
        />
      </If>

      <If
        when={
          offlinePreviewMode() ||
          Boolean(activeSessionWorkspacePath()) ||
          workspaceNodes().length > 0
        }
      >
        <ResizablePanelGroup
          axis="vertical"
          class="flex-1"
          handleClass="h-1 bg-border hover:bg-primary/40"
        >
          <ResizablePanel size={220} minSize={120}>
            <If when={!showGitOnly()}>
              <WorkspaceFileTree />
            </If>
            <If when={showGitOnly()}>
              <View class="flex-1 p-2 gap-1">
                <If when={(workspaceGitState()?.changes ?? []).length === 0}>
                  <Text class="text-xs text-muted-foreground p-2">
                    {tr('chat.workspace.git.clean')}
                  </Text>
                </If>
                <Each of={workspaceGitState()?.changes ?? []}>
                  {(ch) => (
                    <Button
                      variant="ghost"
                      size="sm"
                      icon="git-branch"
                      label={`${ch().unstagedStatus || ch().stagedStatus || 'M'}  ${ch().relativePath}`}
                      onPress={() => void openWorkspaceFile(ch().path, 'diff')}
                    />
                  )}
                </Each>
              </View>
            </If>
          </ResizablePanel>

          <ResizablePanel minSize={180}>
            <WorkspaceViewer />
          </ResizablePanel>
        </ResizablePanelGroup>
      </If>
    </View>
  )
}
