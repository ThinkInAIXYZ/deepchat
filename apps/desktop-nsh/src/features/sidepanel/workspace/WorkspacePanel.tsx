import { cleanup, signal, Text, View } from 'nsh'
import { ResizablePanel, ResizablePanelGroup } from 'nsh/base'
import { coreStatus, createProjectClient } from '../../../api'
import { activeWorkspacePath } from '../../../stores/uiLayoutStore'
import { Badge, Button, Input } from '../../../ui'
import {
  loadWorkspaceRoot,
  openWorkspaceFile,
  searchWorkspaceFiles,
  subscribeWorkspaceEvents,
  workspaceGitState,
  workspaceSearchQuery
} from './useWorkspaceSync'
import { WorkspaceFileTree } from './WorkspaceFileTree'
import { WorkspaceViewer } from './WorkspaceViewer'

export function WorkspacePanel() {
  const showGitOnly = signal(false)
  const unsub = subscribeWorkspaceEvents()
  cleanup(unsub)

  const handleChooseDirectory = async () => {
    if (coreStatus().state !== 'ready') return
    try {
      const picked = await createProjectClient().selectDirectory()
      if (picked) {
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
              {activeWorkspacePath() ?? '/workspace'}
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
    </View>
  )
}
