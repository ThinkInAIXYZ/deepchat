import { View } from 'nsh'
import {
  browserPanelSlot,
  sidePanelMode,
  sidePanelOpen,
  type SidePanelMode
} from '../../stores/uiLayoutStore'
import { Button, EmptyState, Tabs } from '../../ui'
import { LiveDelegationPanel } from './delegation/LiveDelegationPanel'
import { TerminalPanel } from './terminal/TerminalPanel'
import { WorkspacePanel } from './workspace/WorkspacePanel'

export function ChatSidePanel() {
  return (
    <View testID="chat-side-panel" class="flex-1 bg-background">
      <View class="h-10 px-2 border-b border-border bg-sidebar flex-row items-center justify-between gap-1">
        <Tabs
          value={sidePanelMode()}
          onChange={(val) => sidePanelMode.set(val as SidePanelMode)}
          items={[
            { id: 'workspace', label: 'Files', icon: 'folder' },
            { id: 'terminal', label: 'Terminal', icon: 'terminal' },
            { id: 'delegation', label: 'Agents', icon: 'layers' },
            { id: 'browser', label: 'Browser', icon: 'globe' }
          ]}
        />
        <Button
          testID="sidepanel-close-btn"
          variant="ghost"
          size="icon"
          icon="x"
          accessibilityLabel="Close side panel"
          onPress={() => sidePanelOpen.set(false)}
        />
      </View>

      <View class="flex-1">
        <If when={sidePanelMode() === 'workspace' || sidePanelMode() === 'preview'}>
          <WorkspacePanel />
        </If>
        <If when={sidePanelMode() === 'terminal'}>
          <TerminalPanel />
        </If>
        <If when={sidePanelMode() === 'delegation'}>
          <LiveDelegationPanel />
        </If>
        <If when={sidePanelMode() === 'browser'}>
          <If when={browserPanelSlot()}>{(render) => render()()}</If>
          <If when={!browserPanelSlot()}>
            <EmptyState
              icon="globe"
              title="External Browser Adapter"
              description="Connect an external Chrome/Edge CDP browser in M09 to preview and automate web pages."
            />
          </If>
        </If>
      </View>
    </View>
  )
}
