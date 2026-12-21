import { cleanup, signal, Text, View } from 'nsh'
import { coreStatus, createApprovalClient } from '../../api'
import { Badge, Button, Dialog } from '../../ui'

interface CliApprovalRequest {
  requestId: string
  operation: string
  effect: string
  principal: string
  expiresAt: number
  displaySummary: string
}

/**
 * Local control-plane one-shot approval dialog for `deepchat` CLI invocations.
 * Enforces fail-closed semantics: closing or ignoring never approves the operation.
 */
export function CliApprovalDialog() {
  const queue = signal<CliApprovalRequest[]>([])

  try {
    const client = createApprovalClient()
    const offReq = client.onRequested((req) => {
      queue.update((list) => [
        ...list.filter((item) => item.requestId !== req.requestId),
        {
          requestId: req.requestId,
          operation: req.operation,
          effect: req.effect,
          principal: req.principal,
          expiresAt: req.expiresAt,
          displaySummary: req.displayData ? JSON.stringify(req.displayData, null, 2) : ''
        }
      ])
    })
    const offClosed = client.onClosed((ev) => {
      queue.update((list) => list.filter((item) => item.requestId !== ev.requestId))
    })
    cleanup(() => {
      offReq()
      offClosed()
    })
  } catch {
    // standalone mode
  }

  const current = () => queue()[0] ?? null

  const respond = (decision: 'approved' | 'denied') => {
    const req = current()
    if (!req) return
    queue.update((list) => list.filter((item) => item.requestId !== req.requestId))
    if (coreStatus().state === 'ready') {
      void createApprovalClient()
        .resolve(req.requestId, decision)
        .catch(() => {})
    }
  }

  return (
    <If when={current()}>
      {(req) => (
        <Dialog
          open
          testID="cli-approval-dialog"
          title="CLI Control-Plane Approval Required"
          description={`Principal "${req().principal}" requested "${req().operation}".`}
          onClose={() => respond('denied')}
          footer={
            <>
              <Button
                testID="cli-approval-deny-btn"
                variant="destructive"
                label="Deny"
                onPress={() => respond('denied')}
              />
              <Button
                testID="cli-approval-allow-btn"
                variant="primary"
                label="Approve Once"
                onPress={() => respond('approved')}
              />
            </>
          }
        >
          <View class="gap-2">
            <View class="flex-row items-center gap-2">
              <Badge label={`Effect: ${req().effect}`} variant="warning" />
              <Badge label={`Principal: ${req().principal}`} variant="outline" />
            </View>
            <If when={Boolean(req().displaySummary)}>
              <Text class="text-xs font-mono text-muted-foreground">{req().displaySummary}</Text>
            </If>
          </View>
        </Dialog>
      )}
    </If>
  )
}
