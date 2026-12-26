import { cleanup, effect, Scroll, signal, Text, View } from 'nsh'
import { Window } from 'nsh/desktop'
import { coreStatus, createApprovalClient } from '../../api'
import { Badge, Button, Dialog, tr } from '../../ui'

const MAX_PENDING_CLI_APPROVALS = 32

interface CliApprovalRequest {
  requestId: string
  operation: string
  effect: string
  principal: string
  expiresAt: number
  displaySummary: string
}

function formatExpiryClock(expiresAt: number): string {
  if (!Number.isFinite(expiresAt) || expiresAt <= 0) return ''
  try {
    return new Date(expiresAt).toLocaleTimeString([], {
      hour: '2-digit',
      minute: '2-digit',
      second: '2-digit'
    })
  } catch {
    return ''
  }
}

/**
 * Dedicated local control-plane one-shot approval dialog for `deepchat` CLI invocations.
 * Owns the `approvals.requested` / `approvals.closed` global queue independently of chat sessions
 * and enforces fail-closed semantics: closing, overflowing, or timing out never approves.
 */
export function CliApprovalDialog() {
  const queue = signal<CliApprovalRequest[]>([])
  const submittingId = signal<string | null>(null)
  const resolvedIds = new Set<string>()

  const removeRequest = (requestId: string) => {
    queue.update((list) => list.filter((item) => item.requestId !== requestId))
    if (submittingId() === requestId) {
      submittingId.set(null)
    }
  }

  try {
    const client = createApprovalClient()
    const offReq = client.onRequested((req) => {
      if (queue().some((item) => item.requestId === req.requestId)) return
      if (queue().length >= MAX_PENDING_CLI_APPROVALS) {
        if (coreStatus().state === 'ready') {
          void client.resolve(req.requestId, 'denied').catch((error) => {
            console.warn('[CliApprovalDialog] Failed to deny overflow CLI approval:', error)
          })
        }
        return
      }
      resolvedIds.delete(req.requestId)
      queue.update((list) => [
        ...list,
        {
          requestId: req.requestId,
          operation: req.operation,
          effect: req.effect,
          principal: req.principal,
          expiresAt: req.expiresAt,
          displaySummary:
            req.displayData !== undefined ? JSON.stringify(req.displayData, null, 2) : ''
        }
      ])
    })
    const offClosed = client.onClosed((ev) => {
      resolvedIds.add(ev.requestId)
      removeRequest(ev.requestId)
    })
    cleanup(() => {
      offReq()
      offClosed()
    })
  } catch {
    // standalone preview/test mode
  }

  const current = () => queue()[0] ?? null

  let lastFocusedRequestId: string | null = null
  effect(() => {
    const req = current()
    if (!req) {
      lastFocusedRequestId = null
      return
    }
    if (req.requestId === lastFocusedRequestId) return
    lastFocusedRequestId = req.requestId
    try {
      Window.get('main')?.focus()
    } catch {
      // ignore in headless/test environments
    }
  })

  // Expire stale CLI approvals locally so timed-out dialogs close cleanly without approving.
  effect(() => {
    const req = current()
    if (!req || !Number.isFinite(req.expiresAt) || req.expiresAt <= 0) return
    const delayMs = req.expiresAt - Date.now()
    if (delayMs <= 0) {
      queueMicrotask(() => {
        resolvedIds.add(req.requestId)
        removeRequest(req.requestId)
      })
      return
    }
    const timer = setTimeout(
      () => {
        resolvedIds.add(req.requestId)
        removeRequest(req.requestId)
      },
      Math.min(delayMs, 2_147_483_647)
    )
    return () => clearTimeout(timer)
  })

  const respond = async (decision: 'approved' | 'denied') => {
    const req = current()
    if (!req || submittingId() === req.requestId || resolvedIds.has(req.requestId)) return
    resolvedIds.add(req.requestId)
    submittingId.set(req.requestId)
    try {
      if (coreStatus().state === 'ready') {
        await createApprovalClient().resolve(req.requestId, decision)
      }
    } catch (error) {
      console.warn('[CliApprovalDialog] Failed to resolve CLI approval:', error)
    } finally {
      removeRequest(req.requestId)
    }
  }

  return (
    <If when={current()}>
      {(req) => (
        <Dialog
          open
          testID="cli-approval-dialog"
          title={tr('components.messageBlockPermissionRequest.title')}
          description={tr('components.messageBlockPermissionRequest.description.write', {
            toolName: req().operation,
            serverName: 'DeepChat CLI'
          })}
          onClose={() => {
            if (submittingId() !== req().requestId) {
              void respond('denied')
            }
          }}
          footer={
            <>
              <Button
                testID="cli-approval-deny-btn"
                variant="destructive"
                label={tr('components.messageBlockPermissionRequest.deny')}
                disabled={submittingId() === req().requestId}
                onPress={() => void respond('denied')}
              />
              <Button
                testID="cli-approval-allow-btn"
                variant="primary"
                label={tr('components.messageBlockPermissionRequest.allowOnce')}
                loading={submittingId() === req().requestId}
                onPress={() => void respond('approved')}
              />
            </>
          }
        >
          <View class="gap-3">
            <View class="flex-row items-center flex-wrap gap-2">
              <Badge label="DeepChat CLI · Global" variant="info" />
              <Badge label={`Effect: ${req().effect}`} variant="warning" />
              <Badge label={`Principal: ${req().principal}`} variant="outline" />
              <If when={queue().length > 1}>
                <Badge label={`1 / ${queue().length}`} variant="secondary" />
              </If>
            </View>

            <View class="rounded-md border border-border bg-muted/40 p-3 gap-1">
              <Text class="text-xs font-mono font-medium text-foreground">{req().operation}</Text>
              <Text class="text-xs text-muted-foreground">
                {req().principal} · {req().effect}
                {formatExpiryClock(req().expiresAt)
                  ? ` · ${tr('chat.acpExtensions.expires', { time: formatExpiryClock(req().expiresAt) })}`
                  : ''}
              </Text>
            </View>

            <If when={Boolean(req().displaySummary)}>
              <Scroll style={{ maxHeight: 192 }}>
                <View class="rounded-md border border-border bg-background p-2.5">
                  <Text class="text-xs font-mono text-muted-foreground">
                    {req().displaySummary}
                  </Text>
                </View>
              </Scroll>
            </If>
          </View>
        </Dialog>
      )}
    </If>
  )
}
