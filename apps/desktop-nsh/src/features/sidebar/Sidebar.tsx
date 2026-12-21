import { List, signal, Text, View } from 'nsh'
import { Button as BaseButton } from 'nsh/base'
import { t } from 'nsh/i18n'
import { coreStatus } from '../../api'
import { openSettingsSection } from '../../stores/app'
import {
  activeSessionId,
  createNewSession,
  deleteSession,
  filteredSessions,
  renameSession,
  selectSession,
  sessionSearchQuery,
  togglePinSession,
  type SessionSummary
} from '../../stores/sessionStore'
import { loadSessionMessages } from '../../stores/chatStreamStore'
import { pluginsHubOpen } from '../../stores/uiLayoutStore'
import { Button, ConfirmDialog, ContextMenu, Dialog, Icon, Input, StatusPill } from '../../ui'

export function Sidebar() {
  const renameTarget = signal<SessionSummary | null>(null)
  const renameDraft = signal('')
  const deleteTarget = signal<SessionSummary | null>(null)

  const handleSelect = (session: SessionSummary) => {
    selectSession(session.id)
    void loadSessionMessages(session.id)
  }

  return (
    <View class="flex-1 bg-sidebar border-r border-sidebar-border">
      <View class="p-3 gap-2 border-b border-sidebar-border">
        <Button
          testID="sidebar-new-chat-btn"
          variant="primary"
          size="md"
          icon="plus"
          label={t('common.newChat')}
          onPress={() => {
            void createNewSession()
          }}
        />
        <Input
          testID="sidebar-search-input"
          value={sessionSearchQuery()}
          placeholder="Search sessions..."
          onChange={(v) => sessionSearchQuery.set(v)}
        />
      </View>

      <View class="flex-1">
        <List each={filteredSessions()} keyExtractor={(item) => item.id} class="flex-1 px-2 py-2">
          {(item) => (
            <ContextMenu
              items={[
                {
                  id: 'pin',
                  label: item().isPinned ? 'Unpin' : 'Pin',
                  icon: 'pin',
                  onSelect: () => {
                    void togglePinSession(item().id)
                  }
                },
                {
                  id: 'rename',
                  label: 'Rename',
                  icon: 'edit-3',
                  onSelect: () => {
                    renameTarget.set(item())
                    renameDraft.set(item().title)
                  }
                },
                {
                  id: 'delete',
                  label: 'Delete',
                  icon: 'trash-2',
                  destructive: true,
                  separatorBefore: true,
                  onSelect: () => deleteTarget.set(item())
                }
              ]}
            >
              <BaseButton
                testID={`session-row-${item().id}`}
                selected={activeSessionId() === item().id}
                onPress={() => handleSelect(item())}
                class="w-full flex-row items-center justify-between gap-2 px-2.5 py-2 rounded-lg hover:bg-sidebar-accent selected:bg-sidebar-accent mb-0.5"
              >
                <View class="flex-row items-center gap-2 flex-1">
                  <Icon name={item().isPinned ? 'pin' : 'message-square'} size={14} />
                  <Text class="text-sm text-sidebar-foreground flex-1 truncate">
                    {item().title}
                  </Text>
                </View>
              </BaseButton>
            </ContextMenu>
          )}
        </List>
      </View>

      <View class="p-2.5 border-t border-sidebar-border gap-2">
        <StatusPill
          status={coreStatus().state === 'ready' ? 'connected' : 'idle'}
          label={coreStatus().state === 'ready' ? 'Core Connected' : `Core: ${coreStatus().state}`}
        />
        <View class="flex-row items-center justify-between gap-1">
          <Button
            testID="sidebar-plugins-btn"
            variant="ghost"
            size="sm"
            icon="puzzle"
            label="Plugins"
            onPress={() => pluginsHubOpen.set(true)}
          />
          <Button
            testID="sidebar-settings-btn"
            variant="ghost"
            size="sm"
            icon="settings"
            label={t('routes.settings')}
            onPress={() => openSettingsSection('common')}
          />
        </View>
      </View>

      <Dialog
        open={Boolean(renameTarget())}
        title="Rename Session"
        onClose={() => renameTarget.set(null)}
        footer={
          <>
            <Button variant="outline" label="Cancel" onPress={() => renameTarget.set(null)} />
            <Button
              variant="primary"
              label="Save"
              onPress={() => {
                const target = renameTarget()
                if (target) {
                  void renameSession(target.id, renameDraft())
                }
                renameTarget.set(null)
              }}
            />
          </>
        }
      >
        <Input label="Title" value={renameDraft()} autoFocus onChange={(v) => renameDraft.set(v)} />
      </Dialog>

      <ConfirmDialog
        open={Boolean(deleteTarget())}
        title="Delete session?"
        description={`Delete "${deleteTarget()?.title ?? ''}" permanently?`}
        confirmLabel="Delete"
        destructive
        onConfirm={() => {
          const target = deleteTarget()
          if (target) {
            void deleteSession(target.id)
          }
          deleteTarget.set(null)
        }}
        onCancel={() => deleteTarget.set(null)}
      />
    </View>
  )
}
