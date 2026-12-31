import { Text, View } from 'nsh'
import { Button as BaseButton } from 'nsh/base'
import { Button, EmptyState, Icon, InlineError, Skeleton, tr } from '../../../ui'
import { CodePane } from './CodePane'
import { DiffPane } from './DiffPane'
import { PreviewPane } from './PreviewPane'
import {
  activeWorkspaceTab,
  activeWorkspaceTabPath,
  closeWorkspaceTab,
  gitStatusByPath,
  guardDirtyTabs,
  isWorkspaceTabDirty,
  openWorkspaceTabs,
  setActiveWorkspaceTabPath,
  setWorkspaceTabMode
} from './useWorkspaceSync'

export function WorkspaceViewer() {
  const requestCloseTab = (filePath: string, name: string) => {
    guardDirtyTabs({
      filePaths: [filePath],
      actionDescription: `close "${name}"`,
      onProceed: () => closeWorkspaceTab(filePath)
    })
  }

  return (
    <View class="flex-1 bg-background">
      <If when={openWorkspaceTabs().length > 0}>
        <View class="h-9 flex-row items-center gap-1 px-2 border-b border-border bg-sidebar">
          <Each of={openWorkspaceTabs()} key={(tab) => tab.path}>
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
                  onPress={() => setActiveWorkspaceTabPath(tab().path)}
                  class="flex-row items-center gap-1"
                >
                  <Icon name="file-code" size={12} />
                  <Text class="text-xs text-foreground truncate">{tab().name}</Text>
                  <If when={isWorkspaceTabDirty(tab())}>
                    <Text
                      testID={`workspace-tab-dirty-${tab().name}`}
                      class="text-xs font-bold text-primary"
                    >
                      •
                    </Text>
                  </If>
                </BaseButton>
                <BaseButton
                  testID={`workspace-tab-close-${tab().name}`}
                  accessibilityLabel={`${tr('common.close')} ${tab().name}`}
                  onPress={() => requestCloseTab(tab().path, tab().name)}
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
                label={tr('artifacts.code')}
                onPress={() => setWorkspaceTabMode(tab().path, 'code')}
              />
              <Button
                testID="viewer-mode-diff-btn"
                variant={tab().viewMode === 'diff' ? 'secondary' : 'ghost'}
                size="sm"
                icon="git-branch"
                label={tr('chat.workspace.sections.git')}
                onPress={() => setWorkspaceTabMode(tab().path, 'diff')}
              />
              <Button
                testID="viewer-mode-preview-btn"
                variant={tab().viewMode === 'preview' ? 'secondary' : 'ghost'}
                size="sm"
                icon="eye"
                label={tr('artifacts.preview')}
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

            <If when={!tab().loading && Boolean(tab().error)}>
              <View class="p-3">
                <InlineError message={tab().error!} />
              </View>
            </If>

            <If when={!tab().loading && !tab().error && tab().viewMode === 'code'}>
              <CodePane tab={tab()} />
            </If>
            <If when={!tab().loading && !tab().error && tab().viewMode === 'diff'}>
              <DiffPane
                filePath={tab().path}
                diff={tab().diff}
                diffError={tab().diffError}
                hasGitChange={Boolean(gitStatusByPath()[tab().path])}
              />
            </If>
            <If when={!tab().loading && !tab().error && tab().viewMode === 'preview'}>
              <PreviewPane filePath={tab().path} preview={tab().preview} />
            </If>
          </View>
        )}
      </If>

      <If when={!activeWorkspaceTab()}>
        <EmptyState
          icon="file-code"
          title={tr('chat.input.fileSelect')}
          description={`${tr('artifacts.code')} · ${tr('chat.workspace.sections.git')} · ${tr('artifacts.preview')}`}
        />
      </If>
    </View>
  )
}
