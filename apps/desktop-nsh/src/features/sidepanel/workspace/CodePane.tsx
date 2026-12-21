import { signal, Text, View } from 'nsh'
import { Editor } from 'nsh/base'
import type { WorkspaceFilePreview } from '@shared/types/workspace'
import { coreStatus, createWorkspaceClient } from '../../../api'
import { quoteToComposer } from '../../../stores/uiLayoutStore'
import { Button, EmptyState } from '../../../ui'
import { MAX_INLINE_EDITOR_BYTES } from './useWorkspaceSync'

export interface CodePaneProps {
  filePath: string
  preview: WorkspaceFilePreview | null
}

export function CodePane(props: CodePaneProps) {
  const readOnly = signal(true)

  const fileSize = () => props.preview?.metadata?.fileSize ?? props.preview?.content.length ?? 0
  const isTooLargeOrBinary = () =>
    props.preview?.kind === 'binary' || fileSize() > MAX_INLINE_EDITOR_BYTES

  return (
    <View class="flex-1 bg-background">
      <If when={isTooLargeOrBinary()}>
        <EmptyState
          icon="file"
          title={props.preview?.name ?? 'Binary or Large File'}
          description={`File size ${(fileSize() / 1024).toFixed(1)} KB exceeds inline editor limit or is binary. Open externally to inspect safely.`}
          actionLabel="Open Externally"
          onAction={() => {
            if (coreStatus().state === 'ready') {
              void createWorkspaceClient().openFile(props.filePath)
            }
          }}
        />
      </If>

      <If when={!isTooLargeOrBinary()}>
        <View class="flex-1">
          <View class="h-8 px-3 border-b border-border bg-card flex-row items-center justify-between">
            <Text class="text-xs text-muted-foreground truncate">
              {props.preview?.relativePath ?? props.filePath}
            </Text>
            <View class="flex-row items-center gap-1">
              <Button
                variant="ghost"
                size="sm"
                icon="message-square"
                label="Quote"
                onPress={() =>
                  quoteToComposer(
                    `File: \`${props.preview?.relativePath ?? props.filePath}\`\n\`\`\`${props.preview?.language ?? ''}\n${(props.preview?.content ?? '').slice(0, 600)}\n\`\`\``
                  )
                }
              />
              <Button
                variant="ghost"
                size="sm"
                label={readOnly() ? 'Read-only' : 'Editable'}
                onPress={() => readOnly.update((v) => !v)}
              />
            </View>
          </View>

          <Editor
            testID="workspace-code-editor"
            value={props.preview?.content ?? ''}
            language={props.preview?.language ?? props.preview?.name ?? 'text'}
            readOnly={readOnly()}
            lineNumbers
            class="flex-1"
          />
        </View>
      </If>
    </View>
  )
}
