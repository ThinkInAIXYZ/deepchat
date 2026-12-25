import { signal, Text, View } from 'nsh'
import { Editor } from 'nsh/base'
import { coreStatus, createWorkspaceClient } from '../../../api'
import { quoteToComposer } from '../../../stores/uiLayoutStore'
import { Badge, Button, EmptyState, InlineError, tr } from '../../../ui'
import {
  discardWorkspaceTabDraft,
  guardDirtyTabs,
  isWorkspaceTabDirty,
  MAX_INLINE_EDITOR_BYTES,
  saveWorkspaceTab,
  setWorkspaceTabMode,
  setWorkspaceTabReadOnly,
  updateWorkspaceTabDraft,
  type OpenWorkspaceTab
} from './useWorkspaceSync'

export interface CodePaneProps {
  tab: OpenWorkspaceTab
}

export function CodePane(props: CodePaneProps) {
  const toolbarWidth = signal(0)
  const preview = () => props.tab.preview
  const filePath = () => props.tab.path
  const readOnly = () => props.tab.readOnly
  const dirty = () => isWorkspaceTabDirty(props.tab)
  const displayContent = () => props.tab.draftContent ?? preview()?.content ?? ''

  const fileSize = () => preview()?.metadata?.fileSize ?? preview()?.content.length ?? 0
  const isNonTextOrTooLarge = () => {
    const kind = preview()?.kind
    return (
      kind === 'binary' ||
      kind === 'pdf' ||
      kind === 'image' ||
      fileSize() > MAX_INLINE_EDITOR_BYTES
    )
  }

  // R27: keep file path + dirty badge strictly separated from action buttons unless the pane
  // is wide enough (fullscreen) to hold all controls without overlapping or clipping.
  const useStackedHeader = () => toolbarWidth() === 0 || toolbarWidth() < 560

  const toggleReadOnly = () => {
    const path = filePath()
    if (readOnly()) {
      setWorkspaceTabReadOnly(path, false)
      return
    }
    if (dirty()) {
      guardDirtyTabs({
        filePaths: [path],
        actionDescription: tr('sync.tunnel.readOnly'),
        onProceed: () => {
          discardWorkspaceTabDraft(path)
          setWorkspaceTabReadOnly(path, true)
        }
      })
      return
    }
    setWorkspaceTabReadOnly(path, true)
  }

  const renderActions = () => (
    <View class="flex-row flex-wrap items-center justify-end gap-1 shrink-0">
      <Button
        testID="code-pane-insert-btn"
        variant="ghost"
        size="sm"
        icon="message-square"
        label={tr('chat.workspace.files.contextMenu.insertPath')}
        onPress={() =>
          quoteToComposer(
            `File: \`${preview()?.relativePath ?? filePath()}\`\n\`\`\`${preview()?.language ?? ''}\n${displayContent().slice(0, 600)}\n\`\`\``
          )
        }
      />
      <If when={!readOnly() && dirty()}>
        <Button
          testID="code-pane-revert-btn"
          variant="ghost"
          size="sm"
          icon="rotate-ccw"
          label={tr('settings.toolchains.revert')}
          disabled={Boolean(props.tab.saving)}
          onPress={() => discardWorkspaceTabDraft(filePath())}
        />
        <Button
          testID="code-pane-save-btn"
          variant="primary"
          size="sm"
          icon="save"
          label={tr('common.save')}
          loading={Boolean(props.tab.saving)}
          onPress={() => void saveWorkspaceTab(filePath())}
        />
      </If>
      <Button
        testID="code-pane-readonly-toggle"
        variant={readOnly() ? 'ghost' : 'secondary'}
        size="sm"
        icon={readOnly() ? 'lock' : 'edit-3'}
        label={readOnly() ? tr('sync.tunnel.readOnly') : tr('common.edit')}
        disabled={Boolean(props.tab.saving)}
        onPress={toggleReadOnly}
      />
    </View>
  )

  return (
    <View class="flex-1 min-w-0 bg-background">
      <If when={isNonTextOrTooLarge()}>
        <EmptyState
          icon={preview()?.kind === 'pdf' ? 'file-text' : 'file'}
          title={preview()?.name ?? tr('chat.workspace.files.section')}
          description={
            preview()?.kind === 'pdf' || preview()?.kind === 'image'
              ? tr('artifacts.preview')
              : `${tr('common.size.bytes', { count: fileSize() })} · ${tr('chat.workspace.files.contextMenu.openWithSystemDefault')}`
          }
          actionLabel={
            preview()?.kind === 'pdf' || preview()?.kind === 'image'
              ? tr('artifacts.preview')
              : tr('chat.workspace.files.contextMenu.openWithSystemDefault')
          }
          onAction={() => {
            if (preview()?.kind === 'pdf' || preview()?.kind === 'image') {
              setWorkspaceTabMode(filePath(), 'preview')
              return
            }
            if (coreStatus().state === 'ready') {
              void createWorkspaceClient().openFile(filePath())
            }
          }}
        />
      </If>

      <If when={!isNonTextOrTooLarge()}>
        <View
          class="flex-1 min-w-0"
          onLayout={(ev) => {
            const w = Math.round(ev.bounds.size.width)
            if (w > 0 && w !== toolbarWidth()) toolbarWidth.set(w)
          }}
        >
          <If when={useStackedHeader()}>
            <View
              testID="code-pane-header"
              class="px-3 py-1.5 border-b border-border bg-card gap-1.5"
            >
              <View class="flex-row items-center justify-between gap-2 min-w-0 overflow-hidden">
                <Text class="text-xs text-muted-foreground flex-1 min-w-0 truncate">
                  {preview()?.relativePath ?? filePath()}
                </Text>
                <If when={dirty()}>
                  <View testID="code-pane-dirty-badge" class="shrink-0">
                    <Badge label={tr('settings.leaveGuard.dirtyTitle')} variant="warning" />
                  </View>
                </If>
              </View>
              {renderActions()}
            </View>
          </If>

          <If when={!useStackedHeader()}>
            <View
              testID="code-pane-header"
              class="h-9 px-3 border-b border-border bg-card flex-row items-center justify-between gap-2"
            >
              <View class="flex-row items-center gap-1.5 flex-1 min-w-0 overflow-hidden">
                <Text class="text-xs text-muted-foreground flex-1 min-w-0 truncate">
                  {preview()?.relativePath ?? filePath()}
                </Text>
                <If when={dirty()}>
                  <View testID="code-pane-dirty-badge" class="shrink-0">
                    <Badge label={tr('settings.leaveGuard.dirtyTitle')} variant="warning" />
                  </View>
                </If>
              </View>
              {renderActions()}
            </View>
          </If>

          <If when={Boolean(props.tab.saveError)}>
            <View class="px-3 py-1.5 border-b border-border">
              <InlineError message={props.tab.saveError!} />
            </View>
          </If>

          <Editor
            testID="workspace-code-editor"
            value={displayContent()}
            language={preview()?.language ?? preview()?.name ?? 'text'}
            readOnly={readOnly()}
            lineNumbers
            class="flex-1"
            onChange={(ev) => {
              if (!readOnly()) {
                updateWorkspaceTabDraft(filePath(), ev.value)
              }
            }}
          />
        </View>
      </If>
    </View>
  )
}
