import { cleanup, signal, Text, View } from 'nsh'
import { coreStatus, createOrchestrationClient } from '../../../api'
import { activeSessionId, selectSession } from '../../../stores/sessionStore'
import { Badge, Button, EmptyState, Icon } from '../../../ui'

interface DelegationSummary {
  id: string
  title: string
  status: string
  targetSessionId?: string
  summary?: string
}

export function LiveDelegationPanel() {
  const delegations = signal<DelegationSummary[]>([])
  const loading = signal(false)

  const refresh = async () => {
    const parentId = activeSessionId()
    if (!parentId || coreStatus().state !== 'ready') return
    loading.set(true)
    try {
      const list = await createOrchestrationClient().listLiveDelegations(parentId, 50)
      delegations.set(
        list.map((d) => ({
          id: d.id,
          title: d.title || d.slotId || d.id,
          status: d.status,
          targetSessionId: d.childSessionId ?? undefined,
          summary: d.errorPreview ?? undefined
        }))
      )
    } catch {
      // ignore when orchestration unavailable
    } finally {
      loading.set(false)
    }
  }

  try {
    const off = createOrchestrationClient().onLiveDelegationChanged((ev) => {
      if (ev.parentSessionId === activeSessionId()) {
        void refresh()
      }
    })
    cleanup(off)
  } catch {
    // standalone test mode
  }

  if (coreStatus().state === 'ready') {
    void refresh()
  }

  return (
    <View class="flex-1 bg-background p-3 gap-3">
      <View class="flex-row items-center justify-between">
        <View class="flex-row items-center gap-1.5">
          <Icon name="layers" size={15} />
          <Text class="text-sm font-semibold text-foreground">Live Delegations</Text>
        </View>
        <Button
          variant="ghost"
          size="icon"
          icon="refresh-cw"
          loading={loading()}
          accessibilityLabel="Refresh delegations"
          onPress={() => void refresh()}
        />
      </View>

      <If when={delegations().length === 0}>
        <EmptyState
          icon="layers"
          title="No active subagent delegations"
          description="When the agent spawns parallel workers or delegated tasks, their live status and logs appear here."
        />
      </If>

      <If when={delegations().length > 0}>
        <View class="gap-2">
          <Each of={delegations()}>
            {(item) => (
              <View class="rounded-lg border border-border bg-card p-3 gap-2">
                <View class="flex-row items-center justify-between gap-2">
                  <Text class="text-xs font-semibold text-foreground flex-1 truncate">
                    {item().title}
                  </Text>
                  <Badge
                    label={item().status}
                    variant={item().status === 'running' ? 'info' : 'secondary'}
                  />
                </View>
                <If when={Boolean(item().summary)}>
                  <Text class="text-xs text-muted-foreground">{item().summary}</Text>
                </If>
                <View class="flex-row items-center gap-1.5">
                  <If when={Boolean(item().targetSessionId)}>
                    <Button
                      variant="outline"
                      size="sm"
                      label="Inspect"
                      onPress={() => selectSession(item().targetSessionId!)}
                    />
                  </If>
                  <If when={item().status === 'running'}>
                    <Button
                      variant="destructive"
                      size="sm"
                      label="Interrupt"
                      onPress={() => {
                        const parentId = activeSessionId()
                        if (parentId && coreStatus().state === 'ready') {
                          void createOrchestrationClient().interruptLiveDelegation(
                            parentId,
                            item().id
                          )
                        }
                      }}
                    />
                  </If>
                </View>
              </View>
            )}
          </Each>
        </View>
      </If>
    </View>
  )
}
