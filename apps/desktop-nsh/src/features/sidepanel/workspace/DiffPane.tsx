import { signal, Text, View } from 'nsh'
import { DiffView, type DiffLayout } from 'nsh/base'
import type { WorkspaceGitDiff } from '@shared/types/workspace'
import { Button, EmptyState, InlineError, tr } from '../../../ui'

export interface DiffPaneProps {
  filePath: string
  diff: WorkspaceGitDiff | null
  diffError?: string | null
  hasGitChange?: boolean
}

export function DiffPane(props: DiffPaneProps) {
  const layout = signal<DiffLayout>('split')
  const ignoreWhitespace = signal(false)
  const source = signal<'unstaged' | 'staged'>('unstaged')
  const headerWidth = signal(0)

  const patchText = () => {
    if (!props.diff) return ''
    if (source() === 'staged' && props.diff.staged) return props.diff.staged
    return props.diff.unstaged || props.diff.staged || ''
  }

  const hasInvalidRelativePath = () => {
    const rel = props.diff?.relativePath?.trim()
    return Boolean(rel && (rel.startsWith('/') || /^[a-zA-Z]:[\\/]/.test(rel)))
  }

  const displayPath = () => {
    const rel = props.diff?.relativePath?.trim()
    if (rel && !hasInvalidRelativePath()) return rel
    return props.filePath
  }

  const effectiveError = () => {
    if (props.diffError) return props.diffError
    if (hasInvalidRelativePath()) return tr('chat.workspace.git.loadFailed')
    if (!props.diff && props.hasGitChange) return tr('chat.workspace.git.loadFailed')
    return null
  }

  const useStackedHeader = () => headerWidth() === 0 || headerWidth() < 460

  const renderControls = () => (
    <View class="flex-row flex-wrap items-center justify-end gap-1 shrink-0">
      <Button
        testID="diff-layout-toggle-btn"
        variant="secondary"
        size="sm"
        label={
          layout() === 'split'
            ? tr('chat.workspace.git.layoutSplit')
            : tr('chat.workspace.git.layoutUnified')
        }
        onPress={() => layout.update((v) => (v === 'split' ? 'unified' : 'split'))}
      />
      <Button
        testID="diff-ignore-ws-btn"
        variant={ignoreWhitespace() ? 'secondary' : 'ghost'}
        size="sm"
        label={tr('chat.workspace.git.ignoreWhitespace')}
        onPress={() => ignoreWhitespace.update((v) => !v)}
      />
      <If when={Boolean(props.diff?.staged && props.diff?.unstaged)}>
        <Button
          testID="diff-source-toggle-btn"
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
  )

  return (
    <View
      class="flex-1 min-w-0 bg-background"
      onLayout={(ev) => {
        const w = Math.round(ev.bounds.size.width)
        if (w > 0 && w !== headerWidth()) headerWidth.set(w)
      }}
    >
      <If when={useStackedHeader()}>
        <View class="px-3 py-1.5 border-b border-border bg-card gap-1.5">
          <Text class="text-xs text-muted-foreground truncate">{displayPath()}</Text>
          {renderControls()}
        </View>
      </If>

      <If when={!useStackedHeader()}>
        <View class="h-9 px-3 border-b border-border bg-card flex-row items-center justify-between gap-2">
          <Text class="text-xs text-muted-foreground flex-1 min-w-0 truncate">{displayPath()}</Text>
          {renderControls()}
        </View>
      </If>

      <If when={Boolean(effectiveError())}>
        <View testID="workspace-diff-error" class="p-3">
          <InlineError message={effectiveError()!} />
        </View>
      </If>

      <If when={!effectiveError() && Boolean(patchText())}>
        <DiffView
          testID="workspace-diff-view"
          patch={patchText()}
          layout={layout()}
          ignoreWhitespace={ignoreWhitespace()}
          lineNumbers
          class="flex-1"
        />
      </If>

      <If when={!effectiveError() && !patchText()}>
        <EmptyState
          icon="git-branch"
          title={tr('chat.workspace.git.clean')}
          description={tr('chat.workspace.git.empty')}
        />
      </If>
    </View>
  )
}
