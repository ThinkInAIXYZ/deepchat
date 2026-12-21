import { cleanup, signal, Text, View } from 'nsh'
import type { McpAppConsentRequestPayload } from '@shared/types/mcp'
import { coreStatus, createMcpClient } from '../../api'
import { Badge, Button, Dialog, Input } from '../../ui'

interface PendingElicitation {
  requestId: string
  serverName: string
  message: string
}

interface PendingSampling {
  requestId: string
  serverName: string
  promptPreview: string
}

export function McpOverlaysHost() {
  const consentQueue = signal<McpAppConsentRequestPayload[]>([])
  const elicitationQueue = signal<PendingElicitation[]>([])
  const elicitationValue = signal('')
  const samplingQueue = signal<PendingSampling[]>([])

  try {
    const client = createMcpClient()
    const offConsent = client.onAppConsentRequest((ev) => {
      consentQueue.update((list) => [...list, ev.request])
    })
    const offElicit = client.onElicitationRequest((ev) => {
      const req = ev.request as {
        requestId?: string
        serverName?: string
        message?: string
      }
      if (req?.requestId) {
        elicitationQueue.update((list) => [
          ...list,
          {
            requestId: req.requestId!,
            serverName: req.serverName ?? 'MCP Server',
            message: req.message ?? 'Input requested'
          }
        ])
      }
    })
    const offElicitCancel = client.onElicitationCancelled((ev) => {
      const reqId = (ev as { requestId?: string }).requestId
      if (reqId) {
        elicitationQueue.update((list) => list.filter((i) => i.requestId !== reqId))
      }
    })
    const offSampling = client.onSamplingRequest((ev) => {
      const req = ev.request as {
        requestId?: string
        serverName?: string
        promptPreview?: string
      }
      if (req?.requestId) {
        samplingQueue.update((list) => [
          ...list,
          {
            requestId: req.requestId!,
            serverName: req.serverName ?? 'MCP Server',
            promptPreview: req.promptPreview ?? 'Model sampling approval requested'
          }
        ])
      }
    })
    const offSamplingCancel = client.onSamplingCancelled((ev) => {
      const reqId = (ev as { requestId?: string }).requestId
      if (reqId) {
        samplingQueue.update((list) => list.filter((i) => i.requestId !== reqId))
      }
    })
    cleanup(() => {
      offConsent()
      offElicit()
      offElicitCancel()
      offSampling()
      offSamplingCancel()
    })
  } catch {
    // standalone test mode
  }

  const activeConsent = () => consentQueue()[0] ?? null
  const activeElicitation = () => elicitationQueue()[0] ?? null
  const activeSampling = () => samplingQueue()[0] ?? null

  const resolveConsent = (approved: boolean) => {
    const req = activeConsent()
    if (!req) return
    consentQueue.update((list) => list.slice(1))
    if (coreStatus().state === 'ready') {
      void createMcpClient()
        .submitAppConsent(req.requestId, approved)
        .catch(() => {})
    }
  }

  return (
    <View>
      <If when={activeConsent()}>
        {(req) => (
          <Dialog
            open
            title="MCP App Permission Request"
            description={`Server "${req().serverName}" requested ${req().kind} approval.`}
            onClose={() => resolveConsent(false)}
            footer={
              <>
                <Button variant="destructive" label="Deny" onPress={() => resolveConsent(false)} />
                <Button
                  variant="primary"
                  label="Approve Once"
                  onPress={() => resolveConsent(true)}
                />
              </>
            }
          >
            <View class="gap-2">
              <Badge label={req().kind} variant="warning" />
              <Text class="text-xs text-muted-foreground">{req().detail}</Text>
            </View>
          </Dialog>
        )}
      </If>

      <If when={activeElicitation()}>
        {(req) => (
          <Dialog
            open
            title={`MCP Input Request · ${req().serverName}`}
            description={req().message}
            onClose={() => {
              const current = req()
              elicitationQueue.update((list) => list.slice(1))
              if (coreStatus().state === 'ready') {
                void createMcpClient().cancelElicitationRequest(current.requestId, 'user_cancelled')
              }
            }}
            footer={
              <>
                <Button
                  variant="outline"
                  label="Decline"
                  onPress={() => {
                    const current = req()
                    elicitationQueue.update((list) => list.slice(1))
                    if (coreStatus().state === 'ready') {
                      void createMcpClient().submitElicitationDecision({
                        requestId: current.requestId,
                        action: 'decline'
                      })
                    }
                  }}
                />
                <Button
                  variant="primary"
                  label="Submit"
                  onPress={() => {
                    const current = req()
                    const answer = elicitationValue()
                    elicitationValue.set('')
                    elicitationQueue.update((list) => list.slice(1))
                    if (coreStatus().state === 'ready') {
                      void createMcpClient().submitElicitationDecision({
                        requestId: current.requestId,
                        action: 'accept',
                        content: { value: answer }
                      })
                    }
                  }}
                />
              </>
            }
          >
            <Input
              label="Response"
              value={elicitationValue()}
              onChange={(v) => elicitationValue.set(v)}
            />
          </Dialog>
        )}
      </If>

      <If when={activeSampling()}>
        {(req) => (
          <Dialog
            open
            title={`MCP Sampling Request · ${req().serverName}`}
            description="An MCP server requested a model completion on your behalf."
            onClose={() => {
              const current = req()
              samplingQueue.update((list) => list.slice(1))
              if (coreStatus().state === 'ready') {
                void createMcpClient().cancelSamplingRequest(current.requestId, 'user_cancelled')
              }
            }}
            footer={
              <>
                <Button
                  variant="destructive"
                  label="Reject"
                  onPress={() => {
                    const current = req()
                    samplingQueue.update((list) => list.slice(1))
                    if (coreStatus().state === 'ready') {
                      void createMcpClient().submitSamplingDecision({
                        requestId: current.requestId,
                        approved: false
                      })
                    }
                  }}
                />
                <Button
                  variant="primary"
                  label="Approve Sampling"
                  onPress={() => {
                    const current = req()
                    samplingQueue.update((list) => list.slice(1))
                    if (coreStatus().state === 'ready') {
                      void createMcpClient().submitSamplingDecision({
                        requestId: current.requestId,
                        approved: true
                      })
                    }
                  }}
                />
              </>
            }
          >
            <Text class="text-xs text-muted-foreground">{req().promptPreview}</Text>
          </Dialog>
        )}
      </If>
    </View>
  )
}
