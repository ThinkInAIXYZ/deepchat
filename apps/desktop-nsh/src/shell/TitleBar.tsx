import { platform, Text, View } from 'nsh'
import { titleBar } from 'nsh/desktop'
import { openSettingsSection } from '../stores/app'
import { activeSession } from '../stores/sessionStore'
import {
  chatSearchOpen,
  commandPaletteOpen,
  sidePanelOpen,
  tapeInspectorOpen,
  toggleSidebar,
  toggleSidePanel
} from '../stores/uiLayoutStore'
import { Button } from '../ui'

export function TitleBar() {
  const leadingInset = () => {
    try {
      return titleBar().left
    } catch {
      return platform.os === 'macos' ? 72 : 8
    }
  }
  const trailingInset = () => {
    try {
      return titleBar().right
    } catch {
      return platform.os === 'windows' ? 120 : 8
    }
  }

  return (
    <View
      class="h-11 flex-row items-center justify-between border-b border-border bg-sidebar px-2"
      style={{
        paddingLeft: Math.max(leadingInset(), 8),
        paddingRight: Math.max(trailingInset(), 8)
      }}
    >
      <View class="flex-row items-center gap-1.5">
        <Button
          testID="toggle-sidebar-btn"
          variant="ghost"
          size="icon"
          icon="panel-left"
          accessibilityLabel="Toggle sidebar"
          onPress={toggleSidebar}
        />
        <Text class="text-sm font-semibold text-sidebar-foreground truncate">
          {activeSession()?.title ?? 'DeepChat'}
        </Text>
      </View>

      <View class="flex-1 h-full" />

      <View class="flex-row items-center gap-1">
        <Button
          testID="titlebar-search-btn"
          variant="ghost"
          size="icon"
          icon="search"
          accessibilityLabel="Search messages"
          onPress={() => chatSearchOpen.update((v) => !v)}
        />
        <Button
          testID="titlebar-palette-btn"
          variant="ghost"
          size="icon"
          icon="command"
          accessibilityLabel="Command palette"
          onPress={() => commandPaletteOpen.set(true)}
        />
        <Button
          testID="titlebar-inspector-btn"
          variant="ghost"
          size="icon"
          icon="activity"
          accessibilityLabel="Tape Inspector"
          onPress={() => tapeInspectorOpen.update((v) => !v)}
        />
        <Button
          testID="titlebar-workspace-btn"
          variant={sidePanelOpen() ? 'secondary' : 'ghost'}
          size="icon"
          icon="panel-right"
          accessibilityLabel="Toggle workspace panel"
          onPress={() => toggleSidePanel('workspace')}
        />
        <Button
          testID="titlebar-settings-btn"
          variant="ghost"
          size="icon"
          icon="settings"
          accessibilityLabel="Open settings"
          onPress={() => openSettingsSection('common')}
        />
      </View>
    </View>
  )
}
