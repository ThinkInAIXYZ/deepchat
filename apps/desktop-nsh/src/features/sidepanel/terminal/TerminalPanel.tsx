import { cleanup, Text, View } from 'nsh'
import { Button as BaseButton, Terminal, type TerminalRef } from 'nsh/base'
import { Badge, Button, EmptyState, Icon, tr } from '../../../ui'
import {
  activeTerminalTabId,
  closeTerminalTab,
  createTerminalTab,
  registerTerminalRef,
  resizeTerminalTab,
  restartTerminalTab,
  selectTerminalTab,
  sendTerminalData,
  subscribeTerminalEvents,
  terminalTabs,
  updateTerminalTabTitle,
  type TerminalTabItem
} from './useTerminalSession'

function TerminalInstancePane(props: { tab: () => TerminalTabItem }) {
  const tabId = props.tab().id
  let mountedRef: TerminalRef | null = null

  cleanup(() => {
    registerTerminalRef(tabId, null, mountedRef)
    mountedRef = null
  })

  return (
    <View class="flex-1 bg-card p-1 gap-1">
      <Terminal
        testID="native-terminal-view"
        scrollback={5000}
        cursorBlink
        readOnly={props.tab().exited}
        accessibilityLabel={props.tab().title}
        class="flex-1 bg-background rounded-md p-2"
        ref={(ref) => {
          mountedRef = ref
          registerTerminalRef(tabId, ref)
        }}
        onData={(ev) => void sendTerminalData(tabId, ev.data)}
        onResize={(ev) => void resizeTerminalTab(tabId, ev.cols, ev.rows)}
        onTitleChange={(ev) => {
          if (ev.title) {
            updateTerminalTabTitle(tabId, ev.title)
          }
        }}
      />
      <View class="h-7 px-2 flex-row items-center justify-between gap-2 border-t border-border">
        <Text class="text-xs text-muted-foreground flex-1 truncate">
          {props.tab().exited
            ? tr('chat.workspace.terminal.exitedWithCode', {
                code: props.tab().exitCode ?? '?'
              })
            : props.tab().cwd || props.tab().title}
        </Text>
        <If when={props.tab().exited && Boolean(props.tab().sessionId)}>
          <Button
            testID="terminal-restart-btn"
            variant="ghost"
            size="sm"
            icon="refresh-cw"
            label={tr('chat.workspace.terminal.restart')}
            onPress={() => void restartTerminalTab(tabId)}
          />
        </If>
      </View>
    </View>
  )
}

export function TerminalPanel() {
  const unsub = subscribeTerminalEvents()
  cleanup(unsub)

  const activeTab = () =>
    terminalTabs().find((t) => t.id === activeTerminalTabId()) ?? terminalTabs()[0] ?? null

  const activeTabList = () => {
    const current = activeTab()
    return current ? [current] : []
  }

  return (
    <View class="flex-1 bg-background">
      <View class="h-9 px-2 border-b border-border bg-sidebar flex-row items-center justify-between gap-2">
        <View class="flex-row items-center gap-1 flex-1 min-w-0 overflow-hidden">
          <Each of={terminalTabs()} key={(tab) => tab.id}>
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
                  onPress={() => selectTerminalTab(tab().id)}
                  class="flex-row items-center gap-1"
                >
                  <Icon name="terminal" size={12} />
                  <Text class="text-xs text-foreground">{tab().title}</Text>
                </BaseButton>
                <If when={tab().exited}>
                  <Badge label={tr('chat.workspace.terminal.exited')} variant="outline" />
                </If>
                <BaseButton
                  accessibilityLabel={`${tr('common.close')} ${tab().title}`}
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
          label={tr('chat.workspace.terminal.new')}
          onPress={() => void createTerminalTab()}
        />
      </View>

      <Each of={activeTabList()} key={(tab) => tab.id}>
        {(tab) => <TerminalInstancePane tab={tab} />}
      </Each>

      <If when={!activeTab()}>
        <EmptyState
          icon="terminal"
          title={tr('chat.workspace.terminal.noActiveTitle')}
          description={tr('chat.workspace.terminal.noActiveDescription')}
          actionLabel={tr('chat.workspace.terminal.newTerminal')}
          onAction={() => void createTerminalTab()}
        />
      </If>
    </View>
  )
}
