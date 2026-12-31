import { effect, signal, Text, token, View } from 'nsh'
import { Button as BaseButton } from 'nsh/base'
import { nativeGlassPillStyle, nativeMaterialEnabled } from '../../stores/app'
import {
  activeInterruptedQuestion,
  activePendingInteraction,
  activePendingInteractions,
  dismissInterruptedQuestion,
  dismissPendingInteraction,
  isActiveStreaming,
  isHandlingPendingInteraction,
  markPendingInteractionStale,
  respondToPendingInteraction,
  retryAssistantMessage,
  stopActiveGeneration
} from '../../stores/chatStreamStore'
import { Badge, Icon, tr } from '../../ui'
import {
  formatToolDisplayName,
  NativeQuestionRequestCard,
  NativeToolPermissionCard
} from '../cli/ToolInteractionBlocks'

export interface ChatInteractionDockProps {
  maxWidth?: number
}

/**
 * Sticky interaction dock pinned above the composer (matching DeepChat's ChatInteractionDock.vue).
 * Auto-expands whenever a tool permission request or question request arrives (including from
 * subagents), keeps Deny / Allow / Allow for Session visible without scrolling the message list,
 * and allows collapsing to a compact chip or stopping the turn at any time.
 */
export function ChatInteractionDock(props: ChatInteractionDockProps = {}) {
  const expanded = signal(true)
  let lastInteractionKey: string | null = null

  effect(() => {
    const key = activePendingInteraction()?.key ?? null
    if (key === lastInteractionKey) return
    lastInteractionKey = key
    if (key) {
      queueMicrotask(() => expanded.set(true))
    }
  })

  const maxWidth = () => props.maxWidth ?? 780

  const headerTitle = () => {
    const item = activePendingInteraction()
    if (!item) return ''
    if (item.actionType === 'question_request') {
      return item.interaction.questionHeader || tr('components.messageBlockQuestionRequest.title')
    }
    const base = tr('components.messageBlockPermissionRequest.title')
    return item.toolName ? `${base}: ${formatToolDisplayName(item.toolName)}` : base
  }

  return (
    <>
      <If when={activePendingInteraction()}>
        {(interaction) => {
          const isPermission = () => interaction().actionType === 'tool_call_permission'
          const pendingCount = () => activePendingInteractions().length

          return (
            <View
              testID="chat-interaction-dock"
              class="w-full px-6 pb-3 pt-1 items-center"
              style={nativeMaterialEnabled() ? { pointerEvents: 'box-none' } : undefined}
            >
              <View class="w-full" style={{ maxWidth: maxWidth(), pointerEvents: 'auto' }}>
                <If when={!expanded()}>
                  <View
                    testID="chat-interaction-dock-chip"
                    class={
                      nativeMaterialEnabled()
                        ? 'h-10 w-full flex-row items-center justify-between gap-2 rounded-2xl px-2.5'
                        : 'h-10 w-full flex-row items-center justify-between gap-2 rounded-xl border border-border bg-card px-2.5'
                    }
                    style={
                      nativeMaterialEnabled()
                        ? nativeGlassPillStyle({ radius: 16, elevated: true })
                        : { borderCurve: 'continuous' as const }
                    }
                  >
                    <BaseButton
                      testID="chat-interaction-dock-expand-btn"
                      onPress={() => expanded.set(true)}
                      class="flex-1 flex-row items-center gap-2 min-w-0 h-7 px-1.5 rounded-md hover:bg-accent"
                    >
                      <Icon name="chevron-right" size={14} color={token('muted-foreground')} />
                      <Icon
                        name={isPermission() ? 'shield-alert' : 'help-circle'}
                        size={15}
                        color={isPermission() ? token('warning') : token('primary')}
                      />
                      <Text class="text-xs font-medium text-card-foreground flex-1 truncate">
                        {headerTitle()}
                      </Text>
                      <If when={pendingCount() > 1}>
                        <Badge label={`1 / ${pendingCount()}`} variant="secondary" />
                      </If>
                    </BaseButton>
                    <If when={isActiveStreaming()}>
                      <BaseButton
                        testID="chat-interaction-dock-stop-btn"
                        accessibilityLabel={tr('chat.input.stop')}
                        onPress={() => void stopActiveGeneration()}
                        class="h-7 w-7 rounded-md border border-border bg-background items-center justify-center hover:bg-accent shrink-0"
                      >
                        <Icon name="square" size={12} color={token('destructive')} />
                      </BaseButton>
                    </If>
                  </View>
                </If>

                <If when={expanded()}>
                  <View
                    testID="chat-interaction-dock-panel"
                    class={
                      nativeMaterialEnabled()
                        ? 'w-full rounded-2xl overflow-hidden'
                        : isPermission()
                          ? 'w-full rounded-xl border border-warning/60 bg-card overflow-hidden'
                          : 'w-full rounded-xl border border-border bg-card overflow-hidden'
                    }
                    style={
                      nativeMaterialEnabled()
                        ? nativeGlassPillStyle({
                            radius: 18,
                            elevated: true,
                            borderColor: isPermission() ? token('warning') : undefined
                          })
                        : { borderCurve: 'continuous' as const }
                    }
                  >
                    <View class="flex-row items-center justify-between gap-2 px-2.5 py-2 border-b border-border/60">
                      <BaseButton
                        testID="chat-interaction-dock-collapse-btn"
                        onPress={() => expanded.set(false)}
                        class="flex-1 flex-row items-center gap-2 min-w-0 h-7 px-1.5 rounded-md hover:bg-accent"
                      >
                        <Icon name="chevron-down" size={14} color={token('muted-foreground')} />
                        <Icon
                          name={isPermission() ? 'shield-alert' : 'help-circle'}
                          size={15}
                          color={isPermission() ? token('warning') : token('primary')}
                        />
                        <Text class="text-xs font-semibold text-card-foreground flex-1 truncate">
                          {headerTitle()}
                        </Text>
                        <If when={pendingCount() > 1}>
                          <Badge label={`1 / ${pendingCount()}`} variant="secondary" />
                        </If>
                      </BaseButton>
                      <If when={isActiveStreaming()}>
                        <BaseButton
                          testID="chat-interaction-dock-stop-btn"
                          accessibilityLabel={tr('chat.input.stop')}
                          onPress={() => void stopActiveGeneration()}
                          class="h-7 w-7 rounded-md border border-border bg-background items-center justify-center hover:bg-accent shrink-0"
                        >
                          <Icon name="square" size={12} color={token('destructive')} />
                        </BaseButton>
                      </If>
                    </View>

                    <If when={isPermission()}>
                      <NativeToolPermissionCard
                        embedded
                        sessionId={interaction().sessionId}
                        messageId={interaction().messageId}
                        toolCallId={interaction().toolCallId}
                        toolName={interaction().toolName}
                        toolArgs={interaction().toolArgs}
                        content={interaction().content}
                        status="pending"
                        needsUserAction={interaction().interaction.needsUserAction}
                        permissionRequestId={interaction().interaction.permissionRequestId}
                        permissionRequestRaw={interaction().interaction.permissionRequestRaw}
                        acpOptions={interaction().interaction.acpOptions}
                        canRememberCommand={interaction().interaction.canRememberCommand}
                        processing={isHandlingPendingInteraction()}
                        onRespond={async (response) => {
                          await respondToPendingInteraction(interaction(), response)
                        }}
                        onStale={() => markPendingInteractionStale(interaction())}
                      />
                    </If>

                    <If when={!isPermission()}>
                      <NativeQuestionRequestCard
                        embedded
                        sessionId={interaction().sessionId}
                        messageId={interaction().messageId}
                        toolCallId={interaction().toolCallId}
                        content={interaction().content}
                        status="pending"
                        needsUserAction={interaction().interaction.needsUserAction}
                        questionHeader={interaction().interaction.questionHeader}
                        questionText={interaction().interaction.questionText}
                        questionOptions={interaction().interaction.questionOptionsList}
                        questionMultiple={interaction().interaction.questionMultiple}
                        questionCustom={interaction().interaction.questionCustom}
                        isSkillDraft={interaction().interaction.isSkillDraft}
                        skillDraftPreview={interaction().interaction.skillDraftPreview}
                        dimQuestionsList={interaction().interaction.dimQuestionsList}
                        answerText={interaction().interaction.answerText}
                        processing={isHandlingPendingInteraction()}
                        onRespond={async (response) => {
                          await respondToPendingInteraction(interaction(), response)
                        }}
                        onDismiss={async () => {
                          await dismissPendingInteraction(interaction())
                        }}
                        onStale={() => markPendingInteractionStale(interaction())}
                      />
                    </If>
                  </View>
                </If>
              </View>
            </View>
          )
        }}
      </If>

      <If when={activePendingInteraction() ? null : activeInterruptedQuestion()}>
        {(interrupted) => (
          <View
            testID="chat-interaction-dock-interrupted"
            class="w-full px-6 pb-3 pt-1 items-center"
            style={nativeMaterialEnabled() ? { pointerEvents: 'box-none' } : undefined}
          >
            <View class="w-full" style={{ maxWidth: maxWidth(), pointerEvents: 'auto' }}>
              <View
                class={
                  nativeMaterialEnabled()
                    ? 'w-full rounded-2xl overflow-hidden'
                    : 'w-full rounded-xl border border-warning/60 bg-card overflow-hidden'
                }
                style={
                  nativeMaterialEnabled()
                    ? nativeGlassPillStyle({
                        radius: 18,
                        elevated: true,
                        borderColor: token('warning')
                      })
                    : { borderCurve: 'continuous' as const }
                }
              >
                <View class="flex-row items-center justify-between gap-2 px-3 py-2 border-b border-border/60">
                  <View class="flex-1 flex-row items-center gap-2 min-w-0">
                    <Icon name="circle-alert" size={15} color={token('warning')} />
                    <Text class="text-xs font-semibold text-card-foreground flex-1 truncate">
                      {interrupted().interaction.questionHeader ||
                        tr('components.messageBlockQuestionRequest.title')}
                    </Text>
                  </View>
                  <BaseButton
                    testID="chat-interaction-dock-interrupted-dismiss-btn"
                    accessibilityLabel={tr('common.close')}
                    onPress={() =>
                      dismissInterruptedQuestion(interrupted().key, interrupted().sessionId)
                    }
                    class="h-6 w-6 rounded-md items-center justify-center hover:bg-accent shrink-0"
                  >
                    <Icon name="x" size={13} color={token('muted-foreground')} />
                  </BaseButton>
                </View>

                <NativeQuestionRequestCard
                  embedded
                  sessionId={interrupted().sessionId}
                  messageId={interrupted().messageId}
                  toolCallId={interrupted().toolCallId}
                  content={interrupted().content}
                  status="interrupted"
                  needsUserAction={false}
                  interrupted
                  recoverable={interrupted().interaction.recoverable !== false}
                  interruptedReason={interrupted().interaction.interruptedReason}
                  questionResolution={interrupted().interaction.questionResolution}
                  interactionStatus={interrupted().interaction.interactionStatus}
                  questionHeader={interrupted().interaction.questionHeader}
                  questionText={interrupted().interaction.questionText}
                  questionOptions={interrupted().interaction.questionOptionsList}
                  questionMultiple={interrupted().interaction.questionMultiple}
                  questionCustom={interrupted().interaction.questionCustom}
                  isSkillDraft={interrupted().interaction.isSkillDraft}
                  skillDraftPreview={interrupted().interaction.skillDraftPreview}
                  dimQuestionsList={interrupted().interaction.dimQuestionsList}
                  onRetry={async () => {
                    await retryAssistantMessage(interrupted().sessionId, interrupted().messageId)
                  }}
                />
              </View>
            </View>
          </View>
        )}
      </If>
    </>
  )
}
