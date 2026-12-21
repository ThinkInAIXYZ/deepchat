import { cleanup, Text, View } from 'nsh'
import { Button as BaseButton, Terminal } from 'nsh/base'
import { Badge, Button, EmptyState, Icon } from '../../../ui'
import {
  activeTerminalTabId,
  closeTerminalTab,
  createTerminalTab,
  registerTerminalRef,
  resizeTerminalTab,
  sendTerminalData,
  subscribeTerminalEvents,
  terminalTabs
} from './useTerminalSession'

export function TerminalPanel() {
  const unsub = subscribeTerminalEvents()
  cleanup(unsub)

  const activeTab = () =>
    terminalTabs().find((t) => t.id === activeTerminalTabId()) ?? terminalTabs()[0] ?? null

  return (
    <View class="flex-1 bg-background">
      <View class="h-9 px-2 border-b border-border bg-sidebar flex-row items-center justify-between gap-2">
        <View class="flex-row items-center gap-1 flex-1">
          <Each of={terminalTabs()}>
            {(tab) => (
              <View
                class={`flex-row items-center gap-1 px-2 py-1 rounded-md ${
                  activeTerminalTabId() === tab().id
                    ? 'bg-background border border-border'
                    : 'hover:bg-accent'
                }`}
              >
                <BaseButton
                  testID={`terminal-tab-${tab().id}`}
                  onPress={() => activeTerminalTabId.set(tab().id)}
                  class="flex-row items-center gap-1"
                >
                  <Icon name="terminal" size={12} />
                  <Text class="text-xs text-foreground">{tab().title}</Text>
                </BaseButton>
                <If when={tab().exited}>
                  <Badge label="Exited" variant="outline" />
                </If>
                <BaseButton
                  accessibilityLabel={`Close ${tab().title}`}
                  onPress={() => void closeTerminalTab(tab().id)}
                  class="p-0.5 rounded hover:bg-muted"
                >
                  <Icon name="x" size={10} />
                </BaseButton>
              </View>
            )}
          </Each>
        </View>

        <Button
          testID="terminal-new-btn"
          variant="primary"
          size="sm"
          icon="plus"
          label="New"
          onPress={() => void createTerminalTab()}
        />
      </View>

      <If when={activeTab()}>
        {(tab) => (
          <View class="flex-1 bg-card p-1">
            <Terminal
              testID="native-terminal-view"
              scrollback={5000}
              cursorBlink
              accessibilityLabel={tab().title}
              class="flex-1 bg-background rounded-md p-2"
              ref={(ref) => registerTerminalRef(tab().id, ref)}
              onData={(ev) => void sendTerminalData(tab().id, ev.data)}
              onResize={(ev) => void resizeTerminalTab(tab().id, ev.cols, ev.rows)}
              onTitleChange={(ev) => {
                if (ev.title) {
                  terminalTabs.update((list) =>
                    list.map((item) => (item.id === tab().id ? { ...item, title: ev.title } : item))
                  )
                }
              }}
            />
          </View>
        )}
      </If>

      <If when={!activeTab()}>
        <EmptyState
          icon="terminal"
          title="No active terminal"
          description="Open a native terminal session scoped to this workspace."
          actionLabel="New Terminal"
          onAction={() => void createTerminalTab()}
        />
      </If>
    </View>
  )
}
