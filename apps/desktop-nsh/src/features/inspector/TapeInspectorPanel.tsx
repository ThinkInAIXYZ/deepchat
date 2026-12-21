import { List, Scroll, signal, Text, View } from 'nsh'
import { Button as BaseButton, ResizablePanel, ResizablePanelGroup } from 'nsh/base'
import { coreStatus, createSessionClient } from '../../api'
import { activeSessionId } from '../../stores/sessionStore'
import { Badge, Button, EmptyState, pushToast } from '../../ui'

interface TapeEntrySummary {
  entryId: number
  kind: string
  name: string
  createdAt: number
  preview: string
}

const DEMO_TAPE: TapeEntrySummary[] = [
  {
    entryId: 1,
    kind: 'message',
    name: 'user.prompt',
    createdAt: Date.now() - 4000,
    preview: 'Session initialized in NSH client'
  },
  {
    entryId: 2,
    kind: 'context',
    name: 'context.assembly',
    createdAt: Date.now() - 2500,
    preview: 'Selected 12 blocks within token budget'
  }
]

export function TapeInspectorPanel() {
  const entries = signal<TapeEntrySummary[]>(DEMO_TAPE)
  const tapeIncarnationId = signal<string | null>(null)
  const selectedEntryId = signal<number | null>(DEMO_TAPE[0]?.entryId ?? null)
  const detailJson = signal<string>(JSON.stringify(DEMO_TAPE[0], null, 2))

  const refresh = async () => {
    const sid = activeSessionId()
    if (!sid || coreStatus().state !== 'ready') return
    try {
      const page = await createSessionClient().listTapeInspectorPage({
        sessionId: sid,
        mode: 'tail',
        limit: 100
      })
      if (page.status !== 'ok') return
      tapeIncarnationId.set(page.tapeIncarnationId)
      const mapped = (page.records ?? []).map((e) => ({
        entryId: e.entryId,
        kind: e.kind,
        name: e.name ?? e.kind,
        createdAt: e.createdAt,
        preview: e.facts?.contentPreview ?? e.facts?.toolName ?? ''
      }))
      entries.set(mapped)
      if (mapped[0]) {
        void selectEntry(mapped[0])
      }
    } catch {
      // keep existing entries
    }
  }

  const selectEntry = async (entry: TapeEntrySummary) => {
    selectedEntryId.set(entry.entryId)
    const sid = activeSessionId()
    const incarnation = tapeIncarnationId()
    if (sid && incarnation && coreStatus().state === 'ready') {
      try {
        const detail = await createSessionClient().getTapeInspectorRecordDetail({
          sessionId: sid,
          expectedTapeIncarnationId: incarnation,
          entryId: entry.entryId
        })
        detailJson.set(JSON.stringify(detail, null, 2))
        return
      } catch {
        // fallback below
      }
    }
    detailJson.set(JSON.stringify(entry, null, 2))
  }

  if (coreStatus().state === 'ready') {
    void refresh()
  }

  return (
    <View testID="tape-inspector-panel" style={{ height: 500 }} class="gap-2">
      <View class="flex-row items-center justify-between">
        <Text class="text-xs text-muted-foreground">
          Session: {activeSessionId() ?? 'none'} · {entries().length} tape records
        </Text>
        <View class="flex-row gap-1.5">
          <Button
            variant="outline"
            size="sm"
            icon="refresh-cw"
            label="Refresh"
            onPress={() => void refresh()}
          />
          <Button
            variant="secondary"
            size="sm"
            icon="download"
            label="Export Trace"
            onPress={() => {
              const sid = activeSessionId()
              const incarnation = tapeIncarnationId()
              if (sid && incarnation && coreStatus().state === 'ready') {
                void createSessionClient()
                  .exportTapeInspectorSupportTrace({
                    sessionId: sid,
                    expectedTapeIncarnationId: incarnation
                  })
                  .then(() => pushToast({ title: 'Support trace exported', tone: 'success' }))
              }
            }}
          />
        </View>
      </View>

      <ResizablePanelGroup
        axis="horizontal"
        class="flex-1 rounded-lg border border-border overflow-hidden"
        handleClass="w-1 bg-border hover:bg-primary/40"
      >
        <ResizablePanel size={340} minSize={220}>
          <If when={entries().length === 0}>
            <EmptyState
              icon="activity"
              title="No tape entries"
              description="Send a message to inspect execution journal records."
            />
          </If>
          <If when={entries().length > 0}>
            <List
              each={entries()}
              keyExtractor={(item) => String(item.entryId)}
              class="flex-1 p-1.5"
            >
              {(item) => (
                <BaseButton
                  testID={`tape-entry-${item().entryId}`}
                  selected={selectedEntryId() === item().entryId}
                  onPress={() => void selectEntry(item())}
                  class="w-full p-2 rounded-md hover:bg-accent selected:bg-accent gap-1 mb-0.5"
                >
                  <View class="flex-row items-center justify-between gap-2">
                    <Text class="text-xs font-medium text-foreground truncate">
                      #{item().entryId} {item().name}
                    </Text>
                    <Badge label={item().kind} variant="outline" />
                  </View>
                  <If when={Boolean(item().preview)}>
                    <Text class="text-xs text-muted-foreground truncate">{item().preview}</Text>
                  </If>
                </BaseButton>
              )}
            </List>
          </If>
        </ResizablePanel>

        <ResizablePanel minSize={300}>
          <Scroll class="flex-1 bg-muted/30 p-3">
            <Text class="text-xs font-mono text-foreground">{detailJson()}</Text>
          </Scroll>
        </ResizablePanel>
      </ResizablePanelGroup>
    </View>
  )
}
