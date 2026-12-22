import { signal, Text, View } from 'nsh'
import { DiffView, type DiffLayout } from 'nsh/base'
import type { WorkspaceGitDiff } from '@shared/types/workspace'
import { Button, EmptyState, tr } from '../../../ui'

export interface DiffPaneProps {
  filePath: string
  diff: WorkspaceGitDiff | null
}

export function DiffPane(props: DiffPaneProps) {
  const layout = signal<DiffLayout>('split')
  const ignoreWhitespace = signal(false)
  const source = signal<'unstaged' | 'staged'>('unstaged')

  const patchText = () => {
    if (!props.diff) return ''
    if (source() === 'staged' && props.diff.staged) return props.diff.staged
    return props.diff.unstaged || props.diff.staged || ''
  }

  return (
    <View class="flex-1 bg-background">
      <View class="h-8 px-3 border-b border-border bg-card flex-row items-center justify-between gap-2">
        <Text class="text-xs text-muted-foreground truncate">
          {props.diff?.relativePath ?? props.filePath}
        </Text>
        <View class="flex-row items-center gap-1">
          <Button
            testID="diff-layout-toggle-btn"
            variant="secondary"
            size="sm"
            label={layout() === 'split' ? 'Split' : 'Unified'}
            onPress={() => layout.update((v) => (v === 'split' ? 'unified' : 'split'))}
          />
          <Button
            variant={ignoreWhitespace() ? 'secondary' : 'ghost'}
            size="sm"
            label="Ignore WS"
            onPress={() => ignoreWhitespace.update((v) => !v)}
          />
          <If when={Boolean(props.diff?.staged && props.diff?.unstaged)}>
            <Button
              variant="ghost"
              size="sm"
              label={
                source() === 'unstaged'
                  ? tr('chat.workspace.git.unstaged')
                  : tr('chat.workspace.git.staged')
              }
              onPress={() => source.update((v) => (v === 'unstaged' ? 'staged' : 'unstaged'))}
            />
          </If>
        </View>
      </View>

      <If when={Boolean(patchText())}>
        <DiffView
          testID="workspace-diff-view"
          patch={patchText()}
          layout={layout()}
          ignoreWhitespace={ignoreWhitespace()}
          lineNumbers
          class="flex-1"
        />
      </If>

      <If when={!patchText()}>
        <EmptyState
          icon="git-branch"
          title={tr('chat.workspace.git.clean')}
          description={tr('chat.workspace.git.empty')}
        />
      </If>
    </View>
  )
}
