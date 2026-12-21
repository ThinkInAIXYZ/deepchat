import { effect, Scroll, signal, Text, token, View } from 'nsh'
import { Button as BaseButton, Terminal } from 'nsh/base'
import { coreStatus, createConfigClient } from '../../../api'
import { Badge, Button, Dialog, Icon, Input, pushToast, Switch, TextArea, tr } from '../../../ui'
import {
  SettingsFieldRow,
  SettingsPageShell,
  SettingsSectionCard
} from '../components/SettingsPrimitives'

interface AcpAgentItem {
  id: string
  name: string
  version: string
  description: string
  enabled: boolean
  installed: boolean
  installStatus: string
  source: 'registry' | 'manual'
  command: string
  envText: string
}

function formatEnvMap(env?: Record<string, string> | null): string {
  if (!env) return ''
  return Object.entries(env)
    .map(([k, v]) => `${k}=${v}`)
    .join('\n')
}

function parseEnvText(raw: string): Record<string, string> {
  const result: Record<string, string> = {}
  for (const line of raw.split('\n')) {
    const trimmed = line.trim()
    if (!trimmed || trimmed.startsWith('#')) continue
    const eq = trimmed.indexOf('=')
    if (eq <= 0) continue
    const key = trimmed.slice(0, eq).trim()
    const val = trimmed.slice(eq + 1).trim()
    if (key) result[key] = val
  }
  return result
}

/**
 * Dedicated ACP Agent settings page matching `AcpSettings.vue`:
 * global ACP switch, searchable registry & manual ACP agent list (installed / all filter),
 * and full agent detail panel with install/repair, env overrides, and terminal login.
 */
export function AcpAndAgentsPage() {
  const acpEnabled = signal(true)
  const agents = signal<AcpAgentItem[]>([])
  const searchQuery = signal('')
  const filterTab = signal<'enabled' | 'all'>('enabled')
  const selectedAgentId = signal<string | null>(null)
  const envDraft = signal('')
  const busy = signal(false)
  const addManualOpen = signal(false)
  const manualName = signal('')
  const manualCommand = signal('')
  const manualArgs = signal('')
  const authTerminalOpen = signal(false)
  const authTerminalAgent = signal('')

  const selectedAgent = () => agents().find((a) => a.id === selectedAgentId()) ?? null

  const filteredAgents = () => {
    const q = searchQuery().trim().toLowerCase()
    const tab = filterTab()
    return agents().filter((a) => {
      if (tab === 'enabled' && !a.enabled && !a.installed && a.source !== 'manual') return false
      if (!q) return true
      return (
        a.name.toLowerCase().includes(q) ||
        a.id.toLowerCase().includes(q) ||
        a.description.toLowerCase().includes(q)
      )
    })
  }

  const refresh = async () => {
    if (coreStatus().state !== 'ready') return
    try {
      const cfg = createConfigClient()
      const [enabled, registryList, manualList] = await Promise.all([
        cfg.getAcpEnabled().catch(() => true),
        cfg.listAcpRegistryAgents().catch(() => []),
        cfg.listManualAcpAgents().catch(() => [])
      ])
      acpEnabled.set(enabled)

      const items: AcpAgentItem[] = [
        ...registryList.map((a) => {
          const raw = a as unknown as Record<string, unknown>
          const installState = raw.installState as { status?: string } | undefined
          const status = installState?.status ?? 'not_installed'
          const envOverride = raw.envOverride as Record<string, string> | undefined
          return {
            id: a.id,
            name: a.name || a.id,
            version: typeof raw.version === 'string' ? raw.version : '',
            description: typeof raw.description === 'string' ? raw.description : '',
            enabled: Boolean(a.enabled),
            installed: status === 'installed',
            installStatus: status,
            source: 'registry' as const,
            command: typeof raw.command === 'string' ? raw.command : a.id,
            envText: formatEnvMap(envOverride)
          }
        }),
        ...manualList.map((m) => ({
          id: m.id,
          name: m.name || m.id,
          version: 'manual',
          description: m.command,
          enabled: m.enabled !== false,
          installed: true,
          installStatus: 'installed',
          source: 'manual' as const,
          command: [m.command, ...(m.args ?? [])].join(' '),
          envText: formatEnvMap(m.env)
        }))
      ]
      agents.set(items)

      // Default to "all" tab if user has no enabled/installed ACP agents yet
      if (
        filterTab() === 'enabled' &&
        !items.some((a) => a.enabled || a.installed || a.source === 'manual')
      ) {
        filterTab.set('all')
      }
    } catch (error) {
      console.warn('[AcpSettingsPage] refresh failed:', error)
    }
  }

  effect(() => {
    if (coreStatus().state === 'ready') {
      void refresh()
    }
  })

  const openDetail = (agent: AcpAgentItem) => {
    selectedAgentId.set(agent.id)
    envDraft.set(agent.envText)
  }

  const handleToggleAgent = async (agent: AcpAgentItem, nextEnabled: boolean) => {
    agents.update((list) =>
      list.map((a) => (a.id === agent.id ? { ...a, enabled: nextEnabled } : a))
    )
    if (coreStatus().state === 'ready') {
      try {
        await createConfigClient().setAcpAgentEnabled(agent.id, nextEnabled)
      } catch (error) {
        pushToast({
          title: tr('settings.acp.saveFailed'),
          description: error instanceof Error ? error.message : String(error),
          tone: 'error'
        })
      }
    }
  }

  const handleSaveEnv = async (agent: AcpAgentItem) => {
    busy.set(true)
    try {
      const parsed = parseEnvText(envDraft())
      if (coreStatus().state === 'ready') {
        await createConfigClient().setAcpAgentEnvOverride(agent.id, parsed)
      }
      agents.update((list) =>
        list.map((a) => (a.id === agent.id ? { ...a, envText: envDraft() } : a))
      )
      pushToast({ title: tr('settings.acp.saveSuccess'), tone: 'success', durationMs: 1800 })
    } catch (error) {
      pushToast({
        title: tr('settings.acp.saveFailed'),
        description: error instanceof Error ? error.message : String(error),
        tone: 'error'
      })
    } finally {
      busy.set(false)
    }
  }

  const handleInstallOrRepair = async (agent: AcpAgentItem, repair: boolean) => {
    busy.set(true)
    try {
      if (coreStatus().state === 'ready') {
        const cfg = createConfigClient()
        if (repair) {
          await cfg.repairAcpAgent(agent.id)
        } else {
          await cfg.ensureAcpAgentInstalled(agent.id)
        }
        await refresh()
      }
      pushToast({ title: tr('settings.acp.saveSuccess'), tone: 'success', durationMs: 1800 })
    } catch (error) {
      pushToast({
        title: tr('common.error.operationFailed'),
        description: error instanceof Error ? error.message : String(error),
        tone: 'error'
      })
    } finally {
      busy.set(false)
    }
  }

  const handleAddManual = async () => {
    const name = manualName().trim()
    const command = manualCommand().trim()
    if (!name || !command) return
    const args = manualArgs().trim().split(/\s+/).filter(Boolean)
    try {
      if (coreStatus().state === 'ready') {
        await createConfigClient().addManualAcpAgent({
          name,
          command,
          args,
          enabled: true
        })
        await refresh()
      }
      manualName.set('')
      manualCommand.set('')
      manualArgs.set('')
      addManualOpen.set(false)
      pushToast({ title: tr('settings.acp.saveSuccess'), tone: 'success', durationMs: 1800 })
    } catch (error) {
      pushToast({
        title: tr('settings.acp.saveFailed'),
        description: error instanceof Error ? error.message : String(error),
        tone: 'error'
      })
    }
  }

  return (
    <SettingsPageShell
      title={selectedAgent()?.name ?? tr('routes.settings-acp')}
      description={selectedAgent()?.description || tr('settings.acp.enabledDescription')}
      action={
        <View class="flex-row items-center gap-2">
          <If when={Boolean(selectedAgent())}>
            <Button
              testID="acp-detail-back"
              variant="outline"
              size="sm"
              icon="arrow-left"
              label={tr('common.back')}
              onPress={() => selectedAgentId.set(null)}
            />
          </If>
          <If when={!selectedAgent()}>
            <Button
              variant="outline"
              size="sm"
              icon="refresh-cw"
              label={tr('settings.acp.registryRefresh')}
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
              label={tr('settings.acp.addCustomAgent')}
              onPress={() => addManualOpen.set(true)}
            />
          </If>
        </View>
      }
    >
      <If when={Boolean(selectedAgent())}>
        {() => {
          const agent = selectedAgent()!
          return (
            <View testID="acp-agent-details" class="gap-4">
              <SettingsSectionCard title={agent.name} description={agent.description}>
                <SettingsFieldRow
                  label={tr('settings.deepchatAgents.enabledLabel')}
                  description={`${agent.id}${agent.version ? ` · ${agent.version}` : ''}`}
                  control={
                    <Switch
                      checked={agent.enabled}
                      onChange={(v) => void handleToggleAgent(agent, v)}
                    />
                  }
                />
                <View class="flex-row items-center gap-2 pt-1">
                  <Badge
                    label={
                      agent.installed
                        ? tr('settings.acp.installState.installed')
                        : tr('settings.acp.installState.notInstalled')
                    }
                    variant={agent.installed ? 'success' : 'outline'}
                  />
                  <Text class="text-xs font-mono text-muted-foreground flex-1 truncate">
                    {agent.command}
                  </Text>
                </View>
                <View class="flex-row items-center gap-2 pt-1">
                  <If when={agent.source === 'registry'}>
                    <Button
                      variant="outline"
                      size="sm"
                      icon="download"
                      label={
                        agent.installed
                          ? tr('settings.acp.registryRepair')
                          : tr('settings.acp.registryInstallAction')
                      }
                      loading={busy()}
                      onPress={() => void handleInstallOrRepair(agent, agent.installed)}
                    />
                  </If>
                  <Button
                    variant="outline"
                    size="sm"
                    icon="terminal"
                    label={tr('settings.acp.auth.checkSignIn')}
                    onPress={() => {
                      authTerminalAgent.set(agent.name)
                      authTerminalOpen.set(true)
                    }}
                  />
                </View>
              </SettingsSectionCard>

              <SettingsSectionCard title={tr('settings.acp.envOverrideTitle')}>
                <TextArea
                  value={envDraft()}
                  placeholder={tr('settings.acp.envOverridePlaceholder')}
                  minHeight={96}
                  onChange={(v) => envDraft.set(v)}
                />
                <View class="flex-row items-center gap-2">
                  <Button
                    variant="primary"
                    size="sm"
                    icon="save"
                    label={tr('common.save')}
                    loading={busy()}
                    onPress={() => void handleSaveEnv(agent)}
                  />
                  <Button
                    variant="ghost"
                    size="sm"
                    label={tr('common.clear')}
                    onPress={() => envDraft.set('')}
                  />
                </View>
              </SettingsSectionCard>
            </View>
          )
        }}
      </If>

      <If when={!selectedAgent()}>
        <View class="gap-4">
          <SettingsSectionCard title={tr('settings.acp.enabledTitle')}>
            <SettingsFieldRow
              label={tr('settings.acp.enabledTitle')}
              description={tr('settings.acp.enabledDescription')}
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

          <If when={acpEnabled()}>
            <SettingsSectionCard
              title={`${tr('settings.acp.title')} (${filteredAgents().length})`}
              action={
                <View class="flex-row items-center gap-1">
                  <Button
                    variant={filterTab() === 'enabled' ? 'secondary' : 'ghost'}
                    size="sm"
                    label={tr('settings.acp.installedSectionTitle')}
                    onPress={() => filterTab.set('enabled')}
                  />
                  <Button
                    variant={filterTab() === 'all' ? 'secondary' : 'ghost'}
                    size="sm"
                    label={`${tr('settings.acp.filters.all')} (${agents().length})`}
                    onPress={() => filterTab.set('all')}
                  />
                </View>
              }
            >
              <Input
                value={searchQuery()}
                placeholder={tr('settings.acp.registrySearchPlaceholder')}
                onChange={(v) => searchQuery.set(v)}
              />

              <Scroll style={{ maxHeight: 420 }}>
                <View class="gap-2">
                  <Each of={filteredAgents()}>
                    {(item) => (
                      <View class="rounded-lg border border-border bg-background p-3 flex-row items-center justify-between gap-3">
                        <BaseButton
                          testID={`acp-agent-row-${item().id}`}
                          onPress={() => openDetail(item())}
                          class="flex-1 min-w-0 gap-0.5"
                        >
                          <View class="flex-row items-center gap-2">
                            <Text class="text-sm font-medium text-foreground truncate">
                              {item().name}
                            </Text>
                            <Badge label="ACP" variant="info" />
                            <If when={item().installed}>
                              <Badge
                                label={tr('settings.acp.installState.installed')}
                                variant="success"
                              />
                            </If>
                          </View>
                          <If when={Boolean(item().description)}>
                            <Text class="text-xs text-muted-foreground truncate">
                              {item().description}
                            </Text>
                          </If>
                        </BaseButton>

                        <View class="flex-row items-center gap-2 shrink-0">
                          <Switch
                            checked={item().enabled}
                            onChange={(v) => void handleToggleAgent(item(), v)}
                          />
                          <BaseButton
                            onPress={() => openDetail(item())}
                            class="h-7 w-7 rounded-md items-center justify-center hover:bg-accent"
                          >
                            <Icon
                              name="chevron-right"
                              size={14}
                              color={token('muted-foreground')}
                            />
                          </BaseButton>
                        </View>
                      </View>
                    )}
                  </Each>
                </View>
              </Scroll>
            </SettingsSectionCard>
          </If>
        </View>
      </If>

      <Dialog
        open={addManualOpen()}
        title={tr('settings.acp.addCustomAgent')}
        onClose={() => addManualOpen.set(false)}
        footer={
          <>
            <Button
              variant="outline"
              label={tr('common.cancel')}
              onPress={() => addManualOpen.set(false)}
            />
            <Button
              variant="primary"
              label={tr('common.save')}
              onPress={() => void handleAddManual()}
            />
          </>
        }
      >
        <View class="gap-3">
          <Input
            label={tr('settings.deepchatAgents.name')}
            value={manualName()}
            placeholder="My ACP Agent"
            onChange={(v) => manualName.set(v)}
          />
          <Input
            label={tr('settings.acp.command')}
            value={manualCommand()}
            placeholder={tr('settings.acp.commandPlaceholder')}
            onChange={(v) => manualCommand.set(v)}
          />
          <Input
            label={tr('settings.acp.args')}
            value={manualArgs()}
            placeholder={tr('settings.acp.argsPlaceholder')}
            onChange={(v) => manualArgs.set(v)}
          />
        </View>
      </Dialog>

      <Dialog
        open={authTerminalOpen()}
        title={`${tr('settings.acp.auth.checkSignIn')} · ${authTerminalAgent()}`}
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
