import { cleanup, effect, signal, Text, View } from 'nsh'
import { ResizablePanel, ResizablePanelGroup } from 'nsh/base'
import { coreStatus, createProjectClient, offlinePreviewMode } from '../../../api'
import { selectedProjectPath } from '../../../stores/projectStore'
import { activeSession } from '../../../stores/sessionStore'
import { activeWorkspacePath } from '../../../stores/uiLayoutStore'
import { Badge, Button, EmptyState, InlineError, Input, tr } from '../../../ui'
import {
  clearWorkspaceState,
  loadWorkspaceRoot,
  openWorkspaceFile,
  searchWorkspaceFiles,
  subscribeWorkspaceEvents,
  workspaceError,
  workspaceGitState,
  workspaceNodes,
  workspaceSearchQuery
} from './useWorkspaceSync'
import { WorkspaceFileTree } from './WorkspaceFileTree'
import { WorkspaceViewer } from './WorkspaceViewer'

export function WorkspacePanel() {
  const showGitOnly = signal(false)
  const unsub = subscribeWorkspaceEvents()
  cleanup(unsub)

  let lastLoadedKey = ''
  effect(() => {
    const status = coreStatus().state
    const sessionDir = activeSession()?.projectDir?.trim() || null
    const targetDir =
      sessionDir || selectedProjectPath()?.trim() || activeWorkspacePath()?.trim() || null
    if (status !== 'ready') {
      if (!offlinePreviewMode()) {
        lastLoadedKey = ''
      }
      return
    }
    const key = `${status}:${targetDir ?? ''}`
    if (key === lastLoadedKey) return
    lastLoadedKey = key
    if (targetDir) {
      queueMicrotask(() => void loadWorkspaceRoot(targetDir))
    } else if (!offlinePreviewMode()) {
      queueMicrotask(() => clearWorkspaceState())
    }
  })

  const handleChooseDirectory = async () => {
    if (coreStatus().state !== 'ready') return
    try {
      const picked = await createProjectClient().selectDirectory()
      if (picked) {
        lastLoadedKey = `ready:${picked}`
        void loadWorkspaceRoot(picked)
      }
    } catch {
      // cancelled
    }
  }

  return (
    <View class="flex-1 bg-background">
      <View class="px-3 py-2 border-b border-border bg-card gap-2">
        <View class="flex-row items-center justify-between gap-2">
          <View class="flex-row items-center gap-1.5 flex-1">
            <Text class="text-xs font-semibold text-foreground truncate">
              {activeWorkspacePath() ??
                (offlinePreviewMode() ? '/workspace' : tr('chat.workspace.title'))}
            </Text>
            <If when={workspaceGitState()?.branch}>
              {(branch) => <Badge label={branch()} variant="outline" />}
            </If>
          </View>
          <View class="flex-row items-center gap-1">
            <Button
              variant="ghost"
              size="icon"
              icon="folder-open"
              accessibilityLabel="Select workspace folder"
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
              accessibilityLabel="Refresh workspace"
              onPress={() => {
                const root = activeWorkspacePath()
                if (root) void loadWorkspaceRoot(root)
              }}
            />
          </View>
        </View>

        <Input
          testID="workspace-search-input"
          value={workspaceSearchQuery()}
          placeholder="Filter workspace files..."
          onChange={(v) => void searchWorkspaceFiles(v)}
        />
      </View>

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
          !activeWorkspacePath() &&
          workspaceNodes().length === 0 &&
          !workspaceError()
        }
      >
        <EmptyState
          icon="folder-open"
          title={tr('chat.workspace.title')}
          description={tr('common.project.openFolder')}
          actionLabel={tr('common.project.openFolder')}
          onAction={() => void handleChooseDirectory()}
        />
      </If>

      <If
        when={offlinePreviewMode() || Boolean(activeWorkspacePath()) || workspaceNodes().length > 0}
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
