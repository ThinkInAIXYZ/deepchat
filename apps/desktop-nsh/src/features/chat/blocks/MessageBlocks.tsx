import {
  Animated,
  AnimatedValue,
  cleanup,
  Clipboard,
  effect,
  Image,
  openUrl,
  reduceMotion,
  signal,
  Text,
  token,
  View
} from 'nsh'
import { Button as BaseButton, Collapsible, TextView } from 'nsh/base'
import { MediaBridge } from '../../../api'
import {
  mermaidCustomRenderer,
  resolveApprovalDecision,
  type ChatMessageBlock,
  type ChatMessageItem
} from '../../../stores/chatStreamStore'
import { resolveModelDisplayName } from '../../../stores/modelCatalogStore'
import { quoteToComposer } from '../../../stores/uiLayoutStore'
import {
  Badge,
  Button,
  Icon,
  InlineError,
  ProviderIcon,
  pushToast,
  Spinner,
  tr,
  type IconName
} from '../../../ui'

function resolveSafeImageSrc(uri?: string): string | null {
  if (!uri) return null
  if (uri.startsWith('imgcache://') || uri.startsWith('deepcdn://')) {
    try {
      return `file://${MediaBridge.resolveImagePath(uri, null)}`
    } catch {
      return null
    }
  }
  if (
    uri.startsWith('http://') ||
    uri.startsWith('https://') ||
    uri.startsWith('file://') ||
    uri.startsWith('data:')
  ) {
    return uri
  }
  return `file://${uri}`
}

function formatMessageTime(ts: number): string {
  if (!ts) return ''
  try {
    return new Date(ts).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' })
  } catch {
    return ''
  }
}

function formatActivityDuration(durationMs: number): string {
  const totalSec = Math.max(1, Math.round(durationMs / 1000))
  if (totalSec < 60) {
    return `${totalSec} ${tr('chat.activityCollapse.duration.second')}`
  }
  const mins = Math.floor(totalSec / 60)
  const secs = totalSec % 60
  if (secs === 0) {
    return `${mins} ${tr('chat.activityCollapse.duration.minute')}`
  }
  return `${mins} ${tr('chat.activityCollapse.duration.minute')} ${secs} ${tr('chat.activityCollapse.duration.second')}`
}

function resolveToolIcon(toolName?: string): IconName {
  const name = (toolName ?? '').toLowerCase()
  if (name.includes('terminal') || name.includes('command') || name.includes('exec')) {
    return 'terminal'
  }
  if (name.includes('read') || name.includes('list') || name.includes('get')) {
    return 'book-open'
  }
  if (name.includes('write') || name.includes('edit') || name.includes('type')) {
    return 'pencil'
  }
  if (name.includes('search') || name.includes('find')) {
    return 'search'
  }
  return 'wrench'
}

function summarizeToolArgs(raw?: string): string {
  if (!raw) return ''
  const trimmed = raw.trim()
  if (!trimmed || trimmed === '{}') return ''
  try {
    const parsed = JSON.parse(trimmed) as Record<string, unknown>
    if (parsed && typeof parsed === 'object' && !Array.isArray(parsed)) {
      for (const key of [
        'path',
        'filePath',
        'appName',
        'app',
        'command',
        'query',
        'url',
        'title'
      ]) {
        const val = parsed[key]
        if (typeof val === 'string' && val.trim()) {
          return val.trim().slice(0, 48)
        }
      }
      const firstStr = Object.values(parsed).find(
        (v): v is string => typeof v === 'string' && v.trim().length > 0
      )
      if (firstStr) return firstStr.trim().slice(0, 48)
    }
  } catch {
    // Non-JSON args
  }
  return ''
}

function formatToolDisplayName(rawName?: string): string {
  if (!rawName) return tr('toolCall.title')
  return rawName.replace(/^deepchat_mcp_/, '')
}

function ActivitySweepBar() {
  const x = new AnimatedValue(0)
  const anim = Animated.loop(
    Animated.sequence([
      Animated.timing(x, { toValue: 28, duration: 950, easing: 'easeInOut' }),
      Animated.timing(x, { toValue: 0, duration: 950, easing: 'easeInOut' })
    ])
  )
  if (!reduceMotion()) {
    void anim.start()
  } else {
    x.set(14)
  }
  cleanup(() => anim.stop())

  return (
    <View testID="message-activity-indicator" class="h-4 justify-center self-start">
      <View class="h-1 w-10 rounded-full bg-muted overflow-hidden">
        <View
          class="h-1 w-3 rounded-full bg-muted-foreground"
          style={{ transform: [{ translateX: x }] }}
        />
      </View>
    </View>
  )
}

export function ThinkBlock(props: { block: ChatMessageBlock }) {
  const expanded = signal(false)
  const now = signal(Date.now())
  const isThinking = () => props.block.status === 'streaming'

  effect(() => {
    if (!isThinking()) return
    const timer = setInterval(() => now.set(Date.now()), 1000)
    return () => clearInterval(timer)
  })

  const seconds = () => {
    if (isThinking()) {
      const start = props.block.timestamp ?? now()
      const elapsed = Math.max(props.block.durationMs ?? 0, now() - start)
      return Math.max(0, Math.floor(elapsed / 1000))
    }
    return Math.max(0, Math.floor((props.block.durationMs ?? 0) / 1000))
  }

  const headerText = () => {
    const sec = seconds()
    if (isThinking()) {
      return sec === 0
        ? tr('chat.messages.thinking')
        : tr('chat.features.thoughtForSecondsLoading', { seconds: sec })
    }
    if (sec === 0) return tr('chat.features.thoughtForLessThanOneSecond')
    return tr('chat.features.thoughtForSeconds', { seconds: sec })
  }

  return (
    <View class="w-full items-start">
      <Collapsible
        open={expanded()}
        reveal
        class="w-full"
        content={
          <View class="w-full ml-2 pl-3 pt-1 pb-1.5 border-l border-border">
            <TextView
              markdown={props.block.content}
              options={{ streaming: isThinking(), math: true }}
              selectable
              class="text-xs text-muted-foreground"
            />
          </View>
        }
      >
        <BaseButton
          onPress={() => expanded.update((v) => !v)}
          class="h-7 flex-row items-center gap-2 px-1.5 rounded-md transition-colors duration-150 hover:bg-accent self-start"
        >
          <If when={isThinking()}>
            <Spinner size={13} color={token('muted-foreground')} />
          </If>
          <If when={!isThinking()}>
            <Icon name="brain" size={14} color={token('muted-foreground')} />
          </If>
          <Text class="text-xs text-muted-foreground">{headerText()}</Text>
          <Icon
            name={expanded() ? 'chevron-down' : 'chevron-right'}
            size={13}
            color={token('muted-foreground')}
          />
        </BaseButton>
      </Collapsible>
    </View>
  )
}

export function ToolCallBlock(props: { block: ChatMessageBlock }) {
  const expanded = signal(false)
  const isError = () => props.block.status === 'error'
  const isRunning = () => props.block.status === 'streaming' || props.block.status === 'pending'
  const summary = () => summarizeToolArgs(props.block.toolArgs)

  return (
    <View class="w-full items-start">
      <Collapsible
        open={expanded()}
        reveal
        class="w-full"
        content={
          <View class="w-full mt-1 mb-1 rounded-md border border-border bg-card p-2.5 gap-2">
            <If when={Boolean(props.block.toolArgs)}>
              <View class="gap-1">
                <Text class="text-xs font-medium text-muted-foreground">
                  {tr('toolCall.params')}
                </Text>
                <Text class="text-xs font-mono text-foreground">{props.block.toolArgs}</Text>
              </View>
            </If>
            <If when={Boolean(props.block.toolResponse)}>
              <View class="gap-1 pt-1.5 border-t border-border">
                <Text class="text-xs font-medium text-muted-foreground">
                  {tr('toolCall.responseData')}
                </Text>
                <Text class="text-xs font-mono text-muted-foreground">
                  {props.block.toolResponse}
                </Text>
              </View>
            </If>
          </View>
        }
      >
        <BaseButton
          testID={`tool-call-trigger-${props.block.id}`}
          onPress={() => expanded.update((v) => !v)}
          class="h-7 flex-row items-center gap-2 rounded-md border border-border bg-card px-2.5 transition-colors duration-150 hover:bg-accent self-start"
          style={{ maxWidth: 680 }}
        >
          <If when={!isError() && isRunning()}>
            <Spinner size={13} color={token('muted-foreground')} />
          </If>
          <If when={isError() || !isRunning()}>
            <Icon
              name={isError() ? 'circle-alert' : resolveToolIcon(props.block.toolName)}
              size={14}
              color={isError() ? token('destructive') : token('muted-foreground')}
            />
          </If>
          <Text class="text-xs font-medium text-card-foreground truncate" style={{ maxWidth: 280 }}>
            {formatToolDisplayName(props.block.toolName)}
          </Text>
          <If when={summary().length > 0}>
            <Text class="text-xs text-muted-foreground truncate" style={{ maxWidth: 200 }}>
              {summary()}
            </Text>
          </If>
          <If when={isError()}>
            <Text class="text-xs text-destructive">{tr('toolCall.failed')}</Text>
          </If>
          <If when={!isError() && isRunning()}>
            <Text class="text-xs text-muted-foreground animate-pulse">
              {tr('toolCall.response')}
            </Text>
          </If>
          <If when={!isError() && !isRunning()}>
            <Text class="text-xs text-muted-foreground">{tr('toolCall.end')}</Text>
          </If>
          <Icon
            name={expanded() ? 'chevron-down' : 'chevron-right'}
            size={13}
            color={token('muted-foreground')}
          />
        </BaseButton>
      </Collapsible>
    </View>
  )
}

interface ActivityGroupData {
  key: string
  blocks: ChatMessageBlock[]
  reasoningCount: number
  toolCallCount: number
  durationMs: number
}

function ActivityGroupDisclosure(props: { group: ActivityGroupData }) {
  const expanded = signal(false)
  const titleText = () => {
    const parts: string[] = []
    if (props.group.reasoningCount > 0) {
      parts.push(tr('chat.activityCollapse.reasoningCount', { count: props.group.reasoningCount }))
    }
    if (props.group.toolCallCount > 0) {
      parts.push(tr('chat.activityCollapse.toolCallCount', { count: props.group.toolCallCount }))
    }
    if (props.group.durationMs >= 1000) {
      parts.push(
        tr('chat.activityCollapse.workedFor', {
          duration: formatActivityDuration(props.group.durationMs)
        })
      )
    }
    return parts.join(' · ')
  }

  return (
    <View testID={`activity-group-${props.group.key}`} class="w-full items-start">
      <Collapsible
        open={expanded()}
        reveal
        class="w-full"
        content={
          <View class="w-full mt-1 mb-1 pl-2 border-l border-border gap-1">
            <Each of={props.group.blocks}>
              {(blk) => (
                <View class="w-full">
                  <If when={blk().type === 'reasoning'}>
                    <ThinkBlock block={blk()} />
                  </If>
                  <If when={blk().type === 'tool_call'}>
                    <ToolCallBlock block={blk()} />
                  </If>
                </View>
              )}
            </Each>
          </View>
        }
      >
        <BaseButton
          testID="activity-group-toggle"
          onPress={() => expanded.update((v) => !v)}
          class="h-7 flex-row items-center gap-2 px-1 rounded-md transition-colors duration-150 hover:bg-accent self-start"
        >
          <Icon name="activity" size={14} color={token('muted-foreground')} />
          <Text class="text-xs text-muted-foreground">{titleText()}</Text>
          <Icon
            name={expanded() ? 'chevron-down' : 'chevron-right'}
            size={13}
            color={token('muted-foreground')}
          />
        </BaseButton>
      </Collapsible>
    </View>
  )
}

type RenderSegment =
  | { kind: 'block'; key: string; block: ChatMessageBlock }
  | { kind: 'activity-group'; key: string; group: ActivityGroupData }

function isCollapsibleActivityBlock(block: ChatMessageBlock): boolean {
  if (block.status === 'streaming' || block.status === 'pending') return false
  if (block.type === 'tool_call') return true
  if (block.type === 'reasoning' && block.content.trim().length > 0) return true
  return false
}

function buildRenderSegments(
  blocks: ChatMessageBlock[],
  messageUpdatedAt: number,
  isStreaming: boolean
): RenderSegment[] {
  if (isStreaming) {
    return blocks.map((block) => ({ kind: 'block', key: block.id, block }))
  }
  const segments: RenderSegment[] = []
  let buffer: ChatMessageBlock[] = []

  const flushBuffer = () => {
    if (buffer.length === 0) return
    if (buffer.length === 1) {
      segments.push({ kind: 'block', key: buffer[0].id, block: buffer[0] })
    } else {
      const firstTs = buffer[0].timestamp ?? messageUpdatedAt
      const lastTs = buffer[buffer.length - 1].timestamp ?? messageUpdatedAt
      const durationMs = Math.max(0, Math.max(lastTs, messageUpdatedAt) - firstTs)
      const reasoningCount = buffer.filter((b) => b.type === 'reasoning').length
      const toolCallCount = buffer.filter((b) => b.type === 'tool_call').length
      const key = `${buffer[0].id}-${buffer[buffer.length - 1].id}`
      segments.push({
        kind: 'activity-group',
        key,
        group: { key, blocks: [...buffer], reasoningCount, toolCallCount, durationMs }
      })
    }
    buffer = []
  }

  for (const blk of blocks) {
    if (isCollapsibleActivityBlock(blk)) {
      buffer.push(blk)
    } else {
      flushBuffer()
      segments.push({ kind: 'block', key: blk.id, block: blk })
    }
  }
  flushBuffer()
  return segments
}

export function ApprovalBlock(props: { block: ChatMessageBlock }) {
  const approvalId = () => props.block.approvalId ?? props.block.id
  return (
    <View
      testID={`approval-block-${approvalId()}`}
      class="w-full rounded-lg border border-warning bg-warning-bg p-3 gap-2"
    >
      <View class="flex-row items-center gap-2">
        <Icon name="shield-alert" size={16} color={token('warning')} />
        <Text class="text-sm font-semibold text-foreground">
          {tr('components.messageBlockPermissionRequest.title')}: {props.block.toolName ?? ''}
        </Text>
      </View>
      <Text class="text-xs text-muted-foreground">{props.block.content}</Text>
      <If when={props.block.status === 'pending' || !props.block.status}>
        <View class="flex-row gap-2 pt-1">
          <Button
            testID={`approve-once-${approvalId()}`}
            variant="primary"
            size="sm"
            icon="check"
            label={tr('common.confirm')}
            onPress={() => {
              void resolveApprovalDecision(approvalId(), 'allow_once')
            }}
          />
          <Button
            testID={`deny-${approvalId()}`}
            variant="destructive"
            size="sm"
            icon="x"
            label={tr('common.cancel')}
            onPress={() => {
              void resolveApprovalDecision(approvalId(), 'deny')
            }}
          />
        </View>
      </If>
      <If when={props.block.status === 'success'}>
        <Badge label={tr('toolCall.badge.allowed')} variant="success" />
      </If>
      <If when={props.block.status === 'rejected'}>
        <Badge label={tr('toolCall.badge.denied')} variant="destructive" />
      </If>
    </View>
  )
}

export function MessageBlockRenderer(props: { block: ChatMessageBlock; isStreaming?: boolean }) {
  const renderMermaidCustom = (code: string) => {
    const custom = mermaidCustomRenderer()
    if (custom) {
      return custom(code, props.block.id)
    }
    return (
      <View class="rounded-lg border border-border bg-muted p-3 gap-1.5 my-2">
        <View class="flex-row items-center gap-1.5">
          <Icon name="git-branch" size={14} color={token('muted-foreground')} />
          <Text class="text-xs font-medium text-muted-foreground">Mermaid</Text>
        </View>
        <Text class="text-xs font-mono text-foreground">{code}</Text>
      </View>
    )
  }

  return (
    <View class="w-full">
      <If when={props.block.type === 'content'}>
        <TextView
          markdown={props.block.content}
          options={{
            streaming: Boolean(props.isStreaming || props.block.status === 'streaming'),
            math: true,
            alerts: true
          }}
          extensions={[{ name: 'mermaid', language: 'mermaid' }]}
          renderCustom={(node) =>
            renderMermaidCustom(typeof node.content === 'string' ? node.content : '')
          }
          selectable
          onLinkPress={(ev) => {
            if (ev.url.startsWith('http://') || ev.url.startsWith('https://')) {
              void openUrl(ev.url)
            }
          }}
          class="text-sm text-foreground"
        />
      </If>

      <If when={props.block.type === 'reasoning'}>
        <ThinkBlock block={props.block} />
      </If>

      <If when={props.block.type === 'tool_call'}>
        <ToolCallBlock block={props.block} />
      </If>

      <If when={props.block.type === 'activity_group'}>
        <View class="w-full items-start gap-1">
          <Each of={props.block.activities ?? []}>
            {(act) => (
              <View class="flex-row items-center gap-1.5">
                <Icon name="check" size={12} color={token('muted-foreground')} />
                <Text class="text-xs text-muted-foreground">{act().label}</Text>
              </View>
            )}
          </Each>
        </View>
      </If>

      <If when={props.block.type === 'approval'}>
        <ApprovalBlock block={props.block} />
      </If>

      <If when={props.block.type === 'question'}>
        <View class="rounded-lg border border-border bg-info-bg p-3 gap-2">
          <Text class="text-sm font-medium text-foreground">{props.block.content}</Text>
          <View class="flex-row gap-2">
            <Each of={props.block.questionOptions ?? []}>
              {(opt) => (
                <Button
                  variant="secondary"
                  size="sm"
                  label={opt()}
                  onPress={() => quoteToComposer(opt())}
                />
              )}
            </Each>
          </View>
        </View>
      </If>

      <If when={props.block.type === 'image'}>
        <View class="rounded-lg overflow-hidden border border-border self-start my-1">
          <If when={resolveSafeImageSrc(props.block.mediaUri)}>
            {(src) => <Image src={src()} style={{ width: 280, height: 180 }} />}
          </If>
          <If when={!resolveSafeImageSrc(props.block.mediaUri)}>
            <View class="p-3 bg-muted flex-row items-center gap-2">
              <Icon name="image" size={16} color={token('muted-foreground')} />
              <Text class="text-xs text-muted-foreground">{props.block.content}</Text>
            </View>
          </If>
        </View>
      </If>

      <If when={props.block.type === 'audio' || props.block.type === 'video'}>
        <View class="rounded-lg border border-border bg-muted px-3 py-2 flex-row items-center gap-2 self-start">
          <Icon
            name={props.block.type === 'audio' ? 'mic' : 'play'}
            size={15}
            color={token('muted-foreground')}
          />
          <Text class="text-xs text-foreground">{props.block.content || props.block.mediaUri}</Text>
        </View>
      </If>

      <If when={props.block.type === 'error' || props.block.type === 'guard_stop'}>
        <InlineError message={props.block.content} />
      </If>
    </View>
  )
}

export function MessageCard(props: { message: ChatMessageItem }) {
  const fullPlainText = () =>
    props.message.blocks
      .filter((b) => b.type === 'content')
      .map((b) => b.content)
      .join('\n')

  const assistantSegments = () =>
    buildRenderSegments(
      props.message.blocks,
      props.message.updatedAt ?? props.message.createdAt,
      Boolean(props.message.isStreaming)
    )

  const hasVisibleAssistantOutput = () =>
    props.message.blocks.some(
      (b) =>
        b.type === 'tool_call' ||
        b.type === 'activity_group' ||
        b.type === 'approval' ||
        b.type === 'question' ||
        b.type === 'image' ||
        b.type === 'audio' ||
        b.type === 'video' ||
        b.type === 'error' ||
        b.type === 'guard_stop' ||
        b.content.trim().length > 0
    )

  const resolvedAssistantName = () =>
    props.message.modelName ||
    resolveModelDisplayName(props.message.modelId, props.message.providerId) ||
    props.message.modelId ||
    'DeepChat'

  return (
    <View testID={`message-${props.message.id}`} class="w-full">
      <If when={props.message.role === 'user'}>
        <View
          testID={`message-user-${props.message.id}`}
          class="w-full flex-row-reverse items-start gap-2.5 pt-4 pb-1"
        >
          <View class="h-6 w-6 rounded-md bg-muted items-center justify-center shrink-0 mt-0.5">
            <Icon name="user" size={14} color={token('muted-foreground')} />
          </View>
          <View class="flex-1 items-end gap-1">
            <View class="flex-row items-center gap-2">
              <Text class="text-xs text-muted-foreground">
                {formatMessageTime(props.message.createdAt)}
              </Text>
            </View>
            <View class="rounded-xl bg-muted px-3.5 py-2.5 gap-1.5" style={{ maxWidth: 620 }}>
              <Each of={props.message.blocks}>
                {(blk) => <MessageBlockRenderer block={blk()} />}
              </Each>
            </View>
          </View>
        </View>
      </If>

      <If when={props.message.role !== 'user'}>
        <View
          testID={`message-assistant-${props.message.id}`}
          class="w-full flex-row items-start gap-2.5 pt-4 pb-2"
        >
          <ProviderIcon
            providerId={props.message.providerId}
            modelId={props.message.modelId}
            size={18}
            class="rounded-sm shrink-0 mt-0.5"
          />

          <View class="flex-1 gap-1.5">
            <View class="flex-row items-center gap-2">
              <Text class="text-xs font-semibold text-foreground">{resolvedAssistantName()}</Text>
              <Text class="text-xs text-muted-foreground">
                {formatMessageTime(props.message.createdAt)}
              </Text>
            </View>

            <View class="w-full gap-1.5">
              <Each of={assistantSegments()}>
                {(seg) => (
                  <View class="w-full">
                    <If when={seg().kind === 'activity-group'}>
                      <ActivityGroupDisclosure
                        group={
                          (seg() as { kind: 'activity-group'; group: ActivityGroupData }).group
                        }
                      />
                    </If>
                    <If when={seg().kind === 'block'}>
                      <MessageBlockRenderer
                        block={(seg() as { kind: 'block'; block: ChatMessageBlock }).block}
                        isStreaming={props.message.isStreaming}
                      />
                    </If>
                  </View>
                )}
              </Each>

              <If when={Boolean(props.message.isStreaming)}>
                <View testID="message-streaming-indicator" class="gap-1 py-0.5">
                  <If when={!hasVisibleAssistantOutput()}>
                    <View class="flex-row items-center gap-2">
                      <Spinner size={13} color={token('muted-foreground')} />
                      <Text class="text-xs text-muted-foreground">
                        {tr('chat.messages.thinking')}
                      </Text>
                    </View>
                  </If>
                  <ActivitySweepBar />
                </View>
              </If>
            </View>

            <If when={!props.message.isStreaming && fullPlainText().length > 0}>
              <View class="flex-row items-center gap-0.5 pt-0.5">
                <BaseButton
                  accessibilityLabel={tr('thread.toolbar.copy')}
                  onPress={() => {
                    void Clipboard.writeText(fullPlainText())
                    pushToast({
                      title: tr('common.copySuccess'),
                      tone: 'success',
                      durationMs: 1600
                    })
                  }}
                  class="h-6 w-6 rounded-md items-center justify-center transition-colors duration-150 hover:bg-accent"
                >
                  <Icon name="copy" size={13} color={token('muted-foreground')} />
                </BaseButton>
                <BaseButton
                  accessibilityLabel="Quote"
                  onPress={() => quoteToComposer(`> ${fullPlainText().slice(0, 200)}\n\n`)}
                  class="h-6 w-6 rounded-md items-center justify-center transition-colors duration-150 hover:bg-accent"
                >
                  <Icon name="corner-up-left" size={13} color={token('muted-foreground')} />
                </BaseButton>
              </View>
            </If>
          </View>
        </View>
      </If>
    </View>
  )
}
