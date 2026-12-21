import { Text, View } from 'nsh'
import {
  isActiveStreaming,
  pendingApprovals,
  pendingQueue,
  resolveApprovalDecision
} from '../../stores/chatStreamStore'
import { selectedModelInfo } from '../../stores/modelCatalogStore'
import { activeSession } from '../../stores/sessionStore'
import { openSidePanel } from '../../stores/uiLayoutStore'
import { Badge, Button, Icon } from '../../ui'
import { ChatComposer } from '../composer/ChatComposer'
import { MessageList } from './MessageList'
import { MessageSearchBar } from './MessageSearchBar'

export function ChatView() {
  return (
    <View class="flex-1 bg-background">
      <View class="h-9 flex-row items-center justify-between px-4 border-b border-border bg-background">
        <View class="flex-row items-center gap-2">
          <Text class="text-xs font-medium text-muted-foreground">
            {selectedModelInfo()?.name ?? 'No Model Selected'}
          </Text>
          <If when={activeSession()?.projectDir}>
            {(dir) => <Badge label={dir()} variant="outline" />}
          </If>
        </View>
        <View class="flex-row items-center gap-1">
          <Button
            variant="ghost"
            size="sm"
            icon="folder"
            label="Workspace"
            onPress={() => openSidePanel('workspace')}
          />
          <Button
            variant="ghost"
            size="sm"
            icon="terminal"
            label="Terminal"
            onPress={() => openSidePanel('terminal')}
          />
          <Button
            variant="ghost"
            size="sm"
            icon="layers"
            label="Delegation"
            onPress={() => openSidePanel('delegation')}
          />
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
                  <Icon name="shield" size={14} />
                  <Text class="text-xs font-medium text-foreground flex-1 truncate">
                    {req().toolName}: {req().summary}
                  </Text>
                </View>
                <View class="flex-row gap-1.5">
                  <Button
                    variant="primary"
                    size="sm"
                    label="Allow"
                    onPress={() => void resolveApprovalDecision(req().id, 'allow_once')}
                  />
                  <Button
                    variant="destructive"
                    size="sm"
                    label="Deny"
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
          <Badge label={`${pendingQueue().length} queued`} variant="secondary" />
          <Text class="text-xs text-muted-foreground truncate">{pendingQueue()[0]}</Text>
        </View>
      </If>

      <ChatComposer />

      <View class="h-6 px-4 border-t border-border bg-sidebar flex-row items-center justify-between">
        <Text class="text-xs text-muted-foreground">
          {isActiveStreaming() ? 'Generating response...' : 'Ready'}
        </Text>
        <Text class="text-xs text-muted-foreground">
          Enter to send · Shift+Enter newline · @ mention · / command
        </Text>
      </View>
    </View>
  )
}
