import { Text, token, View } from 'nsh'
import { Button as BaseButton } from 'nsh/base'
import {
  pendingApprovals,
  pendingQueue,
  resolveApprovalDecision
} from '../../stores/chatStreamStore'
import { basenameOfPath, defaultChatWorkspacePath } from '../../stores/projectStore'
import { activeSession, deleteSession, togglePinSession } from '../../stores/sessionStore'
import {
  chatSearchOpen,
  sidePanelOpen,
  tapeInspectorOpen,
  toggleSidePanel
} from '../../stores/uiLayoutStore'
import { Badge, Button, DropdownMenu, Icon, tr } from '../../ui'
import { ChatComposer } from '../composer/ChatComposer'
import { MessageList } from './MessageList'
import { MessageSearchBar } from './MessageSearchBar'

/**
 * Active conversation view matching DeepChat's ChatTopBar.vue + ChatPage:
 * quiet borderless top bar, centered virtualized message stream, and bottom-docked composer.
 */
export function ChatView() {
  const session = () => activeSession()
  const showProjectBreadcrumb = () => {
    const dir = session()?.projectDir?.trim()
    if (!dir) return false
    const defaultChat = defaultChatWorkspacePath()?.trim()
    if (defaultChat && dir === defaultChat) return false
    return true
  }

  return (
    <View testID="chat-view" class="flex-1 bg-background">
      <View class="h-12 flex-row items-center justify-between px-4 bg-background">
        <View class="flex-row items-center gap-1.5 flex-1">
          <If when={showProjectBreadcrumb()}>
            <View class="flex-row items-center gap-1">
              <Icon name="folder" size={14} color={token('muted-foreground')} />
              <Text class="text-xs text-muted-foreground truncate" style={{ maxWidth: 160 }}>
                {basenameOfPath(session()?.projectDir ?? '')}
              </Text>
              <Icon name="chevron-right" size={12} color={token('muted-foreground')} />
            </View>
          </If>
          <Text class="text-sm font-medium text-foreground flex-1 truncate">
            {session()?.title ?? tr('common.newChat')}
          </Text>
        </View>

        <View class="flex-row items-center gap-1">
          <BaseButton
            testID="chat-search-btn"
            accessibilityLabel={tr('chat.sidebar.searchCommand')}
            onPress={() => chatSearchOpen.update((v) => !v)}
            class="h-7 w-7 rounded-md items-center justify-center hover:bg-accent"
          >
            <Icon name="search" size={15} color={token('muted-foreground')} />
          </BaseButton>

          <BaseButton
            testID="chat-workspace-btn"
            accessibilityLabel={tr('chat.workspace.title')}
            onPress={() => toggleSidePanel('workspace')}
            class={
              sidePanelOpen()
                ? 'h-7 w-7 rounded-md items-center justify-center bg-accent'
                : 'h-7 w-7 rounded-md items-center justify-center hover:bg-accent'
            }
          >
            <Icon name="folder-tree" size={15} color={token('muted-foreground')} />
          </BaseButton>

          <BaseButton
            testID="chat-inspector-btn"
            accessibilityLabel={tr('tapeInspector.actions.openSession')}
            onPress={() => tapeInspectorOpen.update((v) => !v)}
            class="h-7 w-7 rounded-md items-center justify-center hover:bg-accent"
          >
            <Icon name="scan-search" size={15} color={token('muted-foreground')} />
          </BaseButton>

          <If when={Boolean(session())}>
            <DropdownMenu
              align="end"
              items={[
                {
                  id: 'pin',
                  label: session()?.isPinned
                    ? tr('thread.actions.unpin')
                    : tr('thread.actions.pin'),
                  icon: 'pin',
                  onSelect: () => {
                    const s = session()
                    if (s) void togglePinSession(s.id)
                  }
                },
                {
                  id: 'delete',
                  label: tr('thread.actions.delete'),
                  icon: 'trash-2',
                  destructive: true,
                  separatorBefore: true,
                  onSelect: () => {
                    const s = session()
                    if (s) void deleteSession(s.id)
                  }
                }
              ]}
              trigger={
                <View
                  testID="chat-more-btn"
                  accessibilityLabel={tr('chat.topbar.more')}
                  class="h-7 w-7 rounded-md items-center justify-center hover:bg-accent"
                >
                  <Icon name="more-horizontal" size={15} color={token('muted-foreground')} />
                </View>
              }
            />
          </If>
        </View>
      </View>

      <MessageSearchBar />

      <MessageList />

      <If when={pendingApprovals().length > 0}>
        <View class="px-6 py-2 border-t border-warning bg-warning-bg gap-2">
          <Each of={pendingApprovals()}>
            {(req) => (
              <View class="flex-row items-center justify-between gap-3">
                <View class="flex-row items-center gap-2 flex-1">
                  <Icon name="shield-alert" size={14} color={token('warning')} />
                  <Text class="text-xs font-medium text-foreground flex-1 truncate">
                    {req().toolName}: {req().summary}
                  </Text>
                </View>
                <View class="flex-row gap-1.5">
                  <Button
                    variant="primary"
                    size="sm"
                    label={tr('common.confirm')}
                    onPress={() => void resolveApprovalDecision(req().id, 'allow_once')}
                  />
                  <Button
                    variant="destructive"
                    size="sm"
                    label={tr('common.cancel')}
                    onPress={() => void resolveApprovalDecision(req().id, 'deny')}
                  />
                </View>
              </View>
            )}
          </Each>
        </View>
      </If>

      <If when={pendingQueue().length > 0}>
        <View class="px-6 py-1.5 border-t border-border bg-muted flex-row items-center gap-2">
          <Badge label={`${pendingQueue().length}`} variant="secondary" />
          <Text class="text-xs text-muted-foreground truncate">{pendingQueue()[0]}</Text>
        </View>
      </If>

      <ChatComposer maxWidth={780} />
    </View>
  )
}
