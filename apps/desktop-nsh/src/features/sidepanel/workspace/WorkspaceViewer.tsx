import { Text, View } from 'nsh'
import { Button as BaseButton } from 'nsh/base'
import { Button, EmptyState, Icon, Skeleton } from '../../../ui'
import { CodePane } from './CodePane'
import { DiffPane } from './DiffPane'
import { PreviewPane } from './PreviewPane'
import {
  activeWorkspaceTab,
  activeWorkspaceTabPath,
  closeWorkspaceTab,
  openWorkspaceTabs,
  setWorkspaceTabMode
} from './useWorkspaceSync'

export function WorkspaceViewer() {
  return (
    <View class="flex-1 bg-background">
      <If when={openWorkspaceTabs().length > 0}>
        <View class="h-9 flex-row items-center gap-1 px-2 border-b border-border bg-sidebar">
          <Each of={openWorkspaceTabs()}>
            {(tab) => (
              <View
                class={`flex-row items-center gap-1 px-2 py-1 rounded-md ${
                  activeWorkspaceTabPath() === tab().path
                    ? 'bg-background border border-border'
                    : 'hover:bg-accent'
                }`}
              >
                <BaseButton
                  testID={`workspace-tab-${tab().name}`}
                  onPress={() => activeWorkspaceTabPath.set(tab().path)}
                  class="flex-row items-center gap-1"
                >
                  <Icon name="file-code" size={12} />
                  <Text class="text-xs text-foreground truncate">{tab().name}</Text>
                </BaseButton>
                <BaseButton
                  accessibilityLabel={`Close ${tab().name}`}
                  onPress={() => closeWorkspaceTab(tab().path)}
                  class="p-0.5 rounded hover:bg-muted"
                >
                  <Icon name="x" size={10} />
                </BaseButton>
              </View>
            )}
          </Each>
        </View>
      </If>

      <If when={activeWorkspaceTab()}>
        {(tab) => (
          <View class="flex-1">
            <View class="h-8 px-2 border-b border-border bg-card flex-row items-center gap-1">
              <Button
                testID="viewer-mode-code-btn"
                variant={tab().viewMode === 'code' ? 'secondary' : 'ghost'}
                size="sm"
                icon="code"
                label="Code"
                onPress={() => setWorkspaceTabMode(tab().path, 'code')}
              />
              <Button
                testID="viewer-mode-diff-btn"
                variant={tab().viewMode === 'diff' ? 'secondary' : 'ghost'}
                size="sm"
                icon="git-branch"
                label="Diff"
                onPress={() => setWorkspaceTabMode(tab().path, 'diff')}
              />
              <Button
                testID="viewer-mode-preview-btn"
                variant={tab().viewMode === 'preview' ? 'secondary' : 'ghost'}
                size="sm"
                icon="eye"
                label="Preview"
                onPress={() => setWorkspaceTabMode(tab().path, 'preview')}
              />
            </View>

            <If when={tab().loading}>
              <View class="p-4 gap-2">
                <Skeleton height={16} />
                <Skeleton height={16} width="70%" />
                <Skeleton height={120} />
              </View>
            </If>

            <If when={!tab().loading && tab().viewMode === 'code'}>
              <CodePane filePath={tab().path} preview={tab().preview} />
            </If>
            <If when={!tab().loading && tab().viewMode === 'diff'}>
              <DiffPane filePath={tab().path} diff={tab().diff} />
            </If>
            <If when={!tab().loading && tab().viewMode === 'preview'}>
              <PreviewPane filePath={tab().path} preview={tab().preview} />
            </If>
          </View>
        )}
      </If>

      <If when={!activeWorkspaceTab()}>
        <EmptyState
          icon="file-code"
          title="Select a file to inspect"
          description="Click any file in the tree to view code, Git diff, or sandboxed preview."
        />
      </If>
    </View>
  )
}
