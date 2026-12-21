import { Scroll, signal, Text } from 'nsh'
import { coreStatus, createSessionClient } from '../../api'
import { traceDialogOpen } from '../../stores/uiLayoutStore'
import { Button, Dialog } from '../../ui'

export const inspectedTraceMessageId = signal<string | null>(null)
const tracePayloadText = signal<string>('No trace loaded.')

export async function openMessageTraceDialog(messageId: string): Promise<void> {
  inspectedTraceMessageId.set(messageId)
  traceDialogOpen.set(true)
  if (coreStatus().state === 'ready') {
    try {
      const diag = await createSessionClient().listMessageTraceDiagnostics(messageId)
      tracePayloadText.set(JSON.stringify(diag, null, 2))
      return
    } catch (err) {
      tracePayloadText.set(err instanceof Error ? err.message : String(err))
      return
    }
  }
  tracePayloadText.set(JSON.stringify({ messageId, traces: [] }, null, 2))
}

export function TraceDialog() {
  return (
    <Dialog
      open={traceDialogOpen()}
      title={`Execution Trace · ${inspectedTraceMessageId() ?? ''}`}
      width={720}
      onClose={() => traceDialogOpen.set(false)}
      footer={<Button variant="primary" label="Close" onPress={() => traceDialogOpen.set(false)} />}
    >
      <Scroll style={{ height: 360 }} class="rounded-lg border border-border bg-muted/40 p-3">
        <Text class="text-xs font-mono text-foreground">{tracePayloadText()}</Text>
      </Scroll>
    </Dialog>
  )
}
