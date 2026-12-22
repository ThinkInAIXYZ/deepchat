import { effect, List, Scroll, signal, Text, View } from 'nsh'
import { Button as BaseButton, ResizablePanel, ResizablePanelGroup } from 'nsh/base'
import type {
  TapeInspectorEntryCursor,
  TapeInspectorEntryKind,
  TapeInspectorFactFilters
} from '@shared/types/tape-inspector'
import { coreStatus, createSessionClient, offlinePreviewMode } from '../../api'
import { activeSessionId } from '../../stores/sessionStore'
import { Badge, Button, EmptyState, InlineError, pushToast } from '../../ui'
import { openMessageTraceDialog } from './TraceDialog'

interface TapeEntrySummary {
  entryId: number
  kind: string
  name: string
  createdAt: number
  preview: string
  messageId?: string
  isError?: boolean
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

const KIND_FILTERS: Array<{ id: 'all' | TapeInspectorEntryKind; label: string }> = [
  { id: 'all', label: 'All' },
  { id: 'message', label: 'Message' },
  { id: 'tool_call', label: 'Tool Call' },
  { id: 'tool_result', label: 'Tool Result' },
  { id: 'context', label: 'Context' },
  { id: 'event', label: 'Event' },
  { id: 'anchor', label: 'Anchor' }
]

export function TapeInspectorPanel() {
  const entries = signal<TapeEntrySummary[]>(offlinePreviewMode() ? DEMO_TAPE : [])
  const tapeIncarnationId = signal<string | null>(null)
  const nextOlderCursor = signal<TapeInspectorEntryCursor | null>(null)
  const activeKindFilter = signal<'all' | TapeInspectorEntryKind>('all')
  const errorsOnly = signal(false)
  const selectedEntryId = signal<number | null>(
    offlinePreviewMode() ? (DEMO_TAPE[0]?.entryId ?? null) : null
  )
  const selectedEntryMessageId = signal<string | null>(null)
  const detailJson = signal<string>(
    offlinePreviewMode() ? JSON.stringify(DEMO_TAPE[0], null, 2) : ''
  )
  const loadError = signal<string | null>(null)
  const loading = signal(false)
  const loadingOlder = signal(false)

  const buildFilters = (): TapeInspectorFactFilters | undefined => {
    const kind = activeKindFilter()
    const err = errorsOnly()
    if (kind === 'all' && !err) return undefined
    return {
      ...(kind !== 'all' ? { kinds: [kind] } : {}),
      ...(err ? { errorsOnly: true } : {})
    }
  }

  const mapRecords = (
    records: Array<{
      entryId: number
      kind: string
      name: string | null
      createdAt: number
      messageId?: string
      facts?: { contentPreview?: string; toolName?: string; isError?: boolean }
    }>
  ): TapeEntrySummary[] =>
    records.map((e) => ({
      entryId: e.entryId,
      kind: e.kind,
      name: e.name ?? e.kind,
      createdAt: e.createdAt,
      preview: e.facts?.contentPreview ?? e.facts?.toolName ?? '',
      messageId: e.messageId,
      isError: e.facts?.isError
    }))

  const refresh = async () => {
    const sid = activeSessionId()
    if (!sid) {
      if (!offlinePreviewMode()) {
        entries.set([])
        nextOlderCursor.set(null)
        selectedEntryId.set(null)
        selectedEntryMessageId.set(null)
        detailJson.set('')
        tapeIncarnationId.set(null)
        loadError.set(null)
      }
      return
    }
    if (coreStatus().state !== 'ready') {
      if (!offlinePreviewMode()) {
        entries.set([])
        nextOlderCursor.set(null)
        selectedEntryId.set(null)
        selectedEntryMessageId.set(null)
        detailJson.set('')
        loadError.set(coreStatus().error || 'Headless Core is unavailable.')
      }
      return
    }
    loading.set(true)
    loadError.set(null)
    try {
      const page = await createSessionClient().listTapeInspectorPage({
        sessionId: sid,
        mode: 'tail',
        limit: 100,
        filters: buildFilters()
      })
      if (page.status !== 'ok') {
        entries.set([])
        nextOlderCursor.set(null)
        selectedEntryId.set(null)
        selectedEntryMessageId.set(null)
        detailJson.set('')
        return
      }
      tapeIncarnationId.set(page.tapeIncarnationId)
      nextOlderCursor.set(page.nextCursor ?? null)
      const mapped = mapRecords(page.records ?? [])
      entries.set(mapped)
      if (mapped[0]) {
        void selectEntry(mapped[0])
      } else {
        selectedEntryId.set(null)
        selectedEntryMessageId.set(null)
        detailJson.set('')
      }
    } catch (err) {
      entries.set([])
      nextOlderCursor.set(null)
      selectedEntryId.set(null)
      selectedEntryMessageId.set(null)
      detailJson.set('')
      loadError.set(err instanceof Error ? err.message : String(err))
    } finally {
      loading.set(false)
    }
  }

  const loadOlder = async () => {
    const sid = activeSessionId()
    const incarnation = tapeIncarnationId()
    const cursor = nextOlderCursor()
    if (!sid || !incarnation || !cursor || loadingOlder() || coreStatus().state !== 'ready') return

    loadingOlder.set(true)
    try {
      const page = await createSessionClient().listTapeInspectorPage({
        sessionId: sid,
        expectedTapeIncarnationId: incarnation,
        mode: 'older',
        cursor,
        limit: 100,
        filters: buildFilters()
      })
      if (page.status === 'reset') {
        await refresh()
        return
      }
      nextOlderCursor.set(page.nextCursor ?? null)
      const incoming = mapRecords(page.records ?? [])
      if (incoming.length > 0) {
        entries.update((prev) => {
          const seen = new Set(prev.map((item) => item.entryId))
          const deduped = incoming.filter((item) => !seen.has(item.entryId))
          return [...deduped, ...prev]
        })
      }
    } catch (err) {
      loadError.set(err instanceof Error ? err.message : String(err))
    } finally {
      loadingOlder.set(false)
    }
  }

  const selectEntry = async (entry: TapeEntrySummary) => {
    selectedEntryId.set(entry.entryId)
    selectedEntryMessageId.set(entry.messageId ?? null)
    const sid = activeSessionId()
    const incarnation = tapeIncarnationId()
    if (sid && incarnation && coreStatus().state === 'ready') {
      try {
        const detail = await createSessionClient().getTapeInspectorRecordDetail({
          sessionId: sid,
          expectedTapeIncarnationId: incarnation,
          entryId: entry.entryId
        })
        const maybeMsgId = (detail as { record?: { messageId?: string } }).record?.messageId
        if (maybeMsgId) selectedEntryMessageId.set(maybeMsgId)
        detailJson.set(JSON.stringify(detail, null, 2))
        return
      } catch {
        // fallback below
      }
    }
    detailJson.set(JSON.stringify(entry, null, 2))
  }

  effect(() => {
    const sid = activeSessionId()
    const state = coreStatus().state
    const kind = activeKindFilter()
    const errOnly = errorsOnly()
    void sid
    void state
    void kind
    void errOnly
    queueMicrotask(() => void refresh())
  })

  return (
    <View testID="tape-inspector-panel" style={{ height: 520 }} class="gap-2">
      <View class="flex-row items-center justify-between gap-2">
        <Text class="text-xs text-muted-foreground">
          Session: {activeSessionId() ?? 'none'} · {entries().length} tape records
        </Text>
        <View class="flex-row gap-1.5">
          <If when={Boolean(nextOlderCursor())}>
            <Button
              testID="tape-load-earlier-btn"
              variant="outline"
              size="sm"
              icon="arrow-up"
              label="Load Earlier"
              loading={loadingOlder()}
              onPress={() => void loadOlder()}
            />
          </If>
          <Button
            variant="outline"
            size="sm"
            icon="refresh-cw"
            label="Refresh"
            loading={loading()}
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

      <View class="flex-row items-center gap-1 flex-wrap">
        <Each of={KIND_FILTERS}>
          {(item) => (
            <Button
              variant={activeKindFilter() === item().id ? 'primary' : 'outline'}
              size="sm"
              label={item().label}
              onPress={() => activeKindFilter.set(item().id)}
            />
          )}
        </Each>
        <Button
          variant={errorsOnly() ? 'destructive' : 'outline'}
          size="sm"
          label="Errors Only"
          onPress={() => errorsOnly.update((v) => !v)}
        />
      </View>

      <If when={loadError()}>{(err) => <InlineError message={err()} />}</If>

      <If when={!loadError() && entries().length === 0}>
        <EmptyState
          icon="scan-search"
          title={activeSessionId() ? 'No tape records' : 'No active session'}
          description={
            activeSessionId()
              ? 'No execution tape entries match the current filter for this session.'
              : 'Open a conversation to inspect its execution tape.'
          }
        />
      </If>

      <If when={entries().length > 0}>
        <ResizablePanelGroup
          axis="horizontal"
          class="flex-1 rounded-lg border border-border overflow-hidden"
          handleClass="w-1 bg-border hover:bg-primary/40"
        >
          <ResizablePanel size={340} minSize={220}>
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
                    <Badge
                      label={item().kind}
                      variant={item().isError ? 'destructive' : 'outline'}
                    />
                  </View>
                  <If when={Boolean(item().preview)}>
                    <Text class="text-xs text-muted-foreground truncate">{item().preview}</Text>
                  </If>
                </BaseButton>
              )}
            </List>
          </ResizablePanel>

          <ResizablePanel minSize={300}>
            <View class="flex-1 bg-muted/30">
              <If when={Boolean(selectedEntryMessageId())}>
                <View class="px-3 py-1.5 border-b border-border flex-row items-center justify-between">
                  <Text class="text-xs text-muted-foreground truncate">
                    Message: {selectedEntryMessageId()}
                  </Text>
                  <Button
                    testID="tape-open-message-trace-btn"
                    variant="outline"
                    size="sm"
                    icon="activity"
                    label="Message Trace"
                    onPress={() => {
                      const mid = selectedEntryMessageId()
                      if (mid) void openMessageTraceDialog(mid)
                    }}
                  />
                </View>
              </If>
              <Scroll class="flex-1 p-3">
                <Text class="text-xs font-mono text-foreground">{detailJson()}</Text>
              </Scroll>
            </View>
          </ResizablePanel>
        </ResizablePanelGroup>
      </If>
    </View>
  )
}
