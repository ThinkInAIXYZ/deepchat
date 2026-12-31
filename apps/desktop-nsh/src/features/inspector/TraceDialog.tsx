import { Scroll, signal, Text, View } from 'nsh'
import { coreStatus, createSessionClient } from '../../api'
import { traceDialogOpen } from '../../stores/uiLayoutStore'
import { Button, Dialog, EmptyState, InlineError, Spinner } from '../../ui'

export const inspectedTraceMessageId = signal<string | null>(null)
const traceLoading = signal(false)
const traceError = signal<string | null>(null)
const traceIsEmpty = signal(false)
const tracePayloadText = signal<string>('')

export async function openMessageTraceDialog(messageId: string): Promise<void> {
  inspectedTraceMessageId.set(messageId)
  traceDialogOpen.set(true)
  traceError.set(null)
  traceIsEmpty.set(false)
  tracePayloadText.set('')

  if (coreStatus().state !== 'ready') {
    traceError.set(coreStatus().error || 'Headless Core is unavailable.')
    return
  }

  traceLoading.set(true)
  try {
    const diag = await createSessionClient().listMessageTraceDiagnostics(messageId)
    const count =
      (diag.traces?.length ?? 0) +
      (diag.manifests?.length ?? 0) +
      (diag.nestedExecutions?.operations?.length ?? 0)
    if (count === 0) {
      traceIsEmpty.set(true)
      tracePayloadText.set('')
    } else {
      tracePayloadText.set(JSON.stringify(diag, null, 2))
    }
  } catch (err) {
    traceError.set(err instanceof Error ? err.message : String(err))
  } finally {
    traceLoading.set(false)
  }
}

export function TraceDialog() {
  return (
    <Dialog
      open={traceDialogOpen()}
      testID="message-trace-dialog"
      title={`Execution Trace · ${inspectedTraceMessageId() ?? ''}`}
      width={720}
      onClose={() => traceDialogOpen.set(false)}
      footer={
        <>
          <If when={Boolean(inspectedTraceMessageId())}>
            <Button
              variant="outline"
              icon="refresh-cw"
              label="Refresh"
              loading={traceLoading()}
              onPress={() => {
                const mid = inspectedTraceMessageId()
                if (mid) void openMessageTraceDialog(mid)
              }}
            />
          </If>
          <Button variant="primary" label="Close" onPress={() => traceDialogOpen.set(false)} />
        </>
      }
    >
      <View style={{ height: 360 }} class="gap-2">
        <If when={traceLoading()}>
          <View class="flex-1 items-center justify-center gap-2">
            <Spinner size={18} />
            <Text class="text-xs text-muted-foreground">Loading message trace diagnostics...</Text>
          </View>
        </If>
        <If when={!traceLoading() && Boolean(traceError())}>
          <InlineError message={traceError()!} />
        </If>
        <If when={!traceLoading() && !traceError() && traceIsEmpty()}>
          <EmptyState
            icon="scan-search"
            title="No trace records for this message"
            description="Enable Trace Debug in General Settings before sending requests to record diagnostic traces."
          />
        </If>
        <If
          when={!traceLoading() && !traceError() && !traceIsEmpty() && Boolean(tracePayloadText())}
        >
          <Scroll class="flex-1 rounded-lg border border-border bg-muted/40 p-3">
            <Text class="text-xs font-mono text-foreground">{tracePayloadText()}</Text>
          </Scroll>
        </If>
      </View>
    </Dialog>
  )
}
