import { Clipboard, Image, openUrl, signal, Text, View } from 'nsh'
import { Button as BaseButton, TextView } from 'nsh/base'
import { MediaBridge } from '../../../api'
import {
  mermaidCustomRenderer,
  resolveApprovalDecision,
  type ChatMessageBlock,
  type ChatMessageItem
} from '../../../stores/chatStreamStore'
import { quoteToComposer } from '../../../stores/uiLayoutStore'
import { Badge, Button, Icon, InlineError, pushToast } from '../../../ui'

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

export function ThinkBlock(props: { block: ChatMessageBlock }) {
  const expanded = signal(false)
  return (
    <View class="rounded-lg border border-border bg-muted/50 px-3 py-2 gap-1.5">
      <BaseButton
        onPress={() => expanded.update((v) => !v)}
        class="flex-row items-center justify-between"
      >
        <View class="flex-row items-center gap-1.5">
          <Icon name="brain" size={14} />
          <Text class="text-xs font-medium text-muted-foreground">
            Reasoning{' '}
            {props.block.durationMs ? `(${Math.round(props.block.durationMs / 1000)}s)` : ''}
          </Text>
        </View>
        <Icon name={expanded() ? 'chevron-up' : 'chevron-down'} size={14} />
      </BaseButton>
      <If when={expanded()}>
        <TextView
          markdown={props.block.content}
          options={{ streaming: props.block.status === 'streaming', math: true }}
          selectable
          class="text-xs text-muted-foreground"
        />
      </If>
    </View>
  )
}

export function ToolCallBlock(props: { block: ChatMessageBlock }) {
  const expanded = signal(false)
  const badgeVariant = () => {
    if (props.block.status === 'error') return 'destructive' as const
    if (props.block.status === 'streaming' || props.block.status === 'pending')
      return 'info' as const
    return 'success' as const
  }
  return (
    <View class="rounded-lg border border-border bg-card px-3 py-2 gap-1.5">
      <BaseButton
        onPress={() => expanded.update((v) => !v)}
        class="flex-row items-center justify-between gap-2"
      >
        <View class="flex-row items-center gap-2">
          <Icon name="wrench" size={14} />
          <Text class="text-xs font-medium text-foreground">
            {props.block.toolName ?? 'Tool call'}
          </Text>
          <Badge label={props.block.status ?? 'done'} variant={badgeVariant()} />
        </View>
        <Icon name={expanded() ? 'chevron-up' : 'chevron-down'} size={14} />
      </BaseButton>
      <If when={expanded()}>
        <View class="gap-1.5 pt-1 border-t border-border">
          <If when={Boolean(props.block.toolArgs)}>
            <Text class="text-xs font-mono text-muted-foreground">{props.block.toolArgs}</Text>
          </If>
          <If when={Boolean(props.block.toolResponse)}>
            <Text class="text-xs font-mono text-foreground">{props.block.toolResponse}</Text>
          </If>
        </View>
      </If>
    </View>
  )
}

export function ApprovalBlock(props: { block: ChatMessageBlock }) {
  const approvalId = () => props.block.approvalId ?? props.block.id
  return (
    <View
      testID={`approval-block-${approvalId()}`}
      class="rounded-lg border border-warning bg-warning-bg p-3 gap-2"
    >
      <View class="flex-row items-center gap-2">
        <Icon name="shield" size={16} />
        <Text class="text-sm font-semibold text-foreground">
          Approval Required: {props.block.toolName ?? 'Action'}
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
            label="Allow Once"
            onPress={() => {
              void resolveApprovalDecision(approvalId(), 'allow_once')
            }}
          />
          <Button
            variant="secondary"
            size="sm"
            label="Allow Session"
            onPress={() => {
              void resolveApprovalDecision(approvalId(), 'allow_session')
            }}
          />
          <Button
            testID={`deny-${approvalId()}`}
            variant="destructive"
            size="sm"
            icon="x"
            label="Deny"
            onPress={() => {
              void resolveApprovalDecision(approvalId(), 'deny')
            }}
          />
        </View>
      </If>
      <If when={props.block.status === 'success'}>
        <Badge label="Approved" variant="success" />
      </If>
      <If when={props.block.status === 'rejected'}>
        <Badge label="Denied" variant="destructive" />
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
          <Icon name="git-branch" size={14} />
          <Text class="text-xs font-medium text-muted-foreground">Mermaid Diagram</Text>
        </View>
        <Text class="text-xs font-mono text-foreground">{code}</Text>
      </View>
    )
  }

  return (
    <View>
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
        <View class="rounded-lg border border-border bg-muted/40 px-3 py-2 gap-1">
          <Text class="text-xs font-medium text-muted-foreground">
            Activity ({props.block.activities?.length ?? 0} steps)
          </Text>
          <Each of={props.block.activities ?? []}>
            {(act) => (
              <View class="flex-row items-center gap-1.5">
                <Icon name="check" size={12} />
                <Text class="text-xs text-foreground">{act().label}</Text>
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
              <Icon name="image" size={16} />
              <Text class="text-xs text-muted-foreground">{props.block.content}</Text>
            </View>
          </If>
        </View>
      </If>

      <If when={props.block.type === 'audio' || props.block.type === 'video'}>
        <View class="rounded-lg border border-border bg-muted px-3 py-2 flex-row items-center gap-2">
          <Icon name={props.block.type === 'audio' ? 'mic' : 'play'} size={16} />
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

  return (
    <View
      testID={`message-${props.message.id}`}
      class={`w-full px-6 py-3 ${props.message.role === 'user' ? 'items-end' : 'items-start'}`}
    >
      <View
        class={`max-w-[780px] gap-2 ${
          props.message.role === 'user' ? 'rounded-2xl bg-secondary px-4 py-2.5' : 'w-full'
        }`}
      >
        <View class="flex-row items-center gap-2">
          <Icon name={props.message.role === 'user' ? 'user' : 'bot'} size={14} />
          <Text class="text-xs font-medium text-muted-foreground">
            {props.message.role === 'user' ? 'You' : (props.message.modelId ?? 'Assistant')}
          </Text>
          <If when={Boolean(props.message.isStreaming)}>
            <Badge label="Streaming" variant="info" />
          </If>
        </View>

        <View class="gap-2">
          <Each of={props.message.blocks}>
            {(blk) => (
              <MessageBlockRenderer block={blk()} isStreaming={props.message.isStreaming} />
            )}
          </Each>
        </View>

        <If when={!props.message.isStreaming && fullPlainText().length > 0}>
          <View class="flex-row items-center gap-1 pt-1">
            <Button
              variant="ghost"
              size="sm"
              icon="copy"
              label="Copy"
              onPress={() => {
                void Clipboard.writeText(fullPlainText())
                pushToast({ title: 'Copied to clipboard', tone: 'success', durationMs: 1800 })
              }}
            />
            <Button
              variant="ghost"
              size="sm"
              icon="arrow-right"
              label="Quote"
              onPress={() => quoteToComposer(`> ${fullPlainText().slice(0, 200)}\n\n`)}
            />
          </View>
        </If>
      </View>
    </View>
  )
}
