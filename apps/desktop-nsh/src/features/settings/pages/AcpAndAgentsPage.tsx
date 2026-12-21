import { signal, Text, View } from 'nsh'
import { Terminal } from 'nsh/base'
import { coreStatus, createConfigClient } from '../../../api'
import { Badge, Button, Dialog, Input, pushToast, Switch } from '../../../ui'
import {
  SettingsFieldRow,
  SettingsPageShell,
  SettingsSectionCard
} from '../components/SettingsPrimitives'

interface AgentRow {
  id: string
  name: string
  kind: 'deepchat' | 'acp'
  enabled: boolean
}

export function AcpAndAgentsPage() {
  const acpEnabled = signal(true)
  const agents = signal<AgentRow[]>([
    { id: 'deepchat', name: 'DeepChat Default Agent', kind: 'deepchat', enabled: true }
  ])
  const newAgentOpen = signal(false)
  const newAgentName = signal('')
  const authTerminalOpen = signal(false)
  const authTerminalAgent = signal<string>('')

  const refresh = async () => {
    if (coreStatus().state !== 'ready') return
    try {
      const cfg = createConfigClient()
      const [enabled, dcAgents, acpList] = await Promise.all([
        cfg.getAcpEnabled().catch(() => true),
        cfg.listAgents().catch(() => []),
        cfg.listAcpRegistryAgents().catch(() => [])
      ])
      acpEnabled.set(enabled)
      agents.set([
        ...dcAgents.map((a) => ({
          id: a.id,
          name: a.name,
          kind: 'deepchat' as const,
          enabled: a.enabled !== false
        })),
        ...acpList.map((a) => ({
          id: a.id,
          name: a.name,
          kind: 'acp' as const,
          enabled: Boolean(a.enabled)
        }))
      ])
    } catch {
      // ignore
    }
  }

  if (coreStatus().state === 'ready') {
    void refresh()
  }

  const createAgent = async () => {
    const name = newAgentName().trim()
    if (!name) return
    agents.update((list) => [
      ...list,
      { id: `agent-${Date.now()}`, name, kind: 'deepchat', enabled: true }
    ])
    if (coreStatus().state === 'ready') {
      await createConfigClient()
        .createDeepChatAgent({ name })
        .catch(() => {})
    }
    newAgentName.set('')
    newAgentOpen.set(false)
    pushToast({ title: `Created agent "${name}"`, tone: 'success', durationMs: 2000 })
  }

  return (
    <SettingsPageShell
      title="DeepChat Agents & External ACP"
      description="Configure built-in DeepChat Agents and external Agent Client Protocol (ACP) runtimes with interactive terminal login."
      action={
        <View class="flex-row gap-2">
          <Button
            variant="outline"
            size="sm"
            icon="refresh-cw"
            label="Refresh ACP Registry"
            onPress={() => {
              if (coreStatus().state === 'ready') {
                void createConfigClient()
                  .refreshAcpRegistry(true)
                  .finally(() => void refresh())
              }
            }}
          />
          <Button
            variant="primary"
            size="sm"
            icon="plus"
            label="New Agent"
            onPress={() => newAgentOpen.set(true)}
          />
        </View>
      }
    >
      <SettingsSectionCard title="ACP Runtime">
        <SettingsFieldRow
          label="Enable ACP External Agents"
          description="Allow launching registered ACP CLI agents in isolated sessions."
          control={
            <Switch
              checked={acpEnabled()}
              onChange={(v) => {
                acpEnabled.set(v)
                if (coreStatus().state === 'ready') {
                  void createConfigClient()
                    .setAcpEnabled(v)
                    .catch(() => {})
                }
              }}
            />
          }
        />
      </SettingsSectionCard>

      <SettingsSectionCard title={`Agents (${agents().length})`}>
        <Each of={agents()}>
          {(item) => (
            <View class="rounded-lg border border-border bg-background p-3 flex-row items-center justify-between gap-2">
              <View class="flex-row items-center gap-2 flex-1">
                <Text class="text-sm font-medium text-foreground">{item().name}</Text>
                <Badge
                  label={item().kind === 'acp' ? 'ACP' : 'DeepChat'}
                  variant={item().kind === 'acp' ? 'info' : 'secondary'}
                />
              </View>
              <View class="flex-row items-center gap-1.5">
                <If when={item().kind === 'acp'}>
                  <Button
                    variant="outline"
                    size="sm"
                    icon="terminal"
                    label="Terminal Login"
                    onPress={() => {
                      authTerminalAgent.set(item().name)
                      authTerminalOpen.set(true)
                    }}
                  />
                </If>
                <Switch
                  checked={item().enabled}
                  onChange={(v) => {
                    agents.update((list) =>
                      list.map((a) => (a.id === item().id ? { ...a, enabled: v } : a))
                    )
                    if (item().kind === 'acp' && coreStatus().state === 'ready') {
                      void createConfigClient()
                        .setAcpAgentEnabled(item().id, v)
                        .catch(() => {})
                    }
                  }}
                />
              </View>
            </View>
          )}
        </Each>
      </SettingsSectionCard>

      <Dialog
        open={newAgentOpen()}
        title="New DeepChat Agent"
        onClose={() => newAgentOpen.set(false)}
        footer={
          <>
            <Button variant="outline" label="Cancel" onPress={() => newAgentOpen.set(false)} />
            <Button variant="primary" label="Create" onPress={() => void createAgent()} />
          </>
        }
      >
        <Input
          label="Agent Name"
          value={newAgentName()}
          placeholder="Security Auditor"
          onChange={(v) => newAgentName.set(v)}
        />
      </Dialog>

      <Dialog
        open={authTerminalOpen()}
        title={`ACP Terminal Login · ${authTerminalAgent()}`}
        width={680}
        onClose={() => authTerminalOpen.set(false)}
      >
        <View style={{ height: 300 }}>
          <Terminal scrollback={1000} cursorBlink class="flex-1 bg-background rounded-md p-2" />
        </View>
      </Dialog>
    </SettingsPageShell>
  )
}
