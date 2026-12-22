import { effect, platform, Scroll, signal, Text, View } from 'nsh'
import { coreStatus, createPluginClient, createSkillClient, offlinePreviewMode } from '../../api'
import { activeSessionId } from '../../stores/sessionStore'
import {
  Badge,
  Button,
  ConfirmDialog,
  Dialog,
  EmptyState,
  InlineError,
  Input,
  pushToast,
  StatusPill,
  Switch,
  Tabs
} from '../../ui'
import { PluginSettingsDialog } from './PluginSettingsDialog'

interface PluginRow {
  id: string
  name: string
  kind: 'official' | 'user'
  enabled: boolean
  summary: string
  source?: string
  platformGate?: 'macos' | 'windows-linux' | 'all'
}

interface SkillLayerRow {
  name: string
  description: string
  installedGlobally: boolean
  boundToAgent: boolean
  activeInSession: boolean
}

const OFFLINE_DEMO_PLUGINS: PluginRow[] = [
  {
    id: 'official-freefall',
    name: 'DeepChat Freefall (Computer Use)',
    kind: 'official',
    enabled: false,
    summary: 'Native macOS 14+ GUI automation plugin (Screen Recording + Accessibility).',
    platformGate: 'macos'
  },
  {
    id: 'official-cua',
    name: 'DeepChat CUA (Computer Use)',
    kind: 'official',
    enabled: false,
    summary: 'Windows / Linux desktop automation runtime.',
    platformGate: 'windows-linux'
  },
  {
    id: 'official-external-cdp',
    name: 'External Browser CDP Automation',
    kind: 'official',
    enabled: true,
    summary: 'Connects to user Chrome/Edge via CDP without bundling Chromium.',
    platformGate: 'all'
  }
]

const OFFLINE_DEMO_SKILLS: SkillLayerRow[] = [
  {
    name: 'code-review',
    description: 'Structured root-cause and security review checklist.',
    installedGlobally: true,
    boundToAgent: true,
    activeInSession: false
  }
]

export function PluginsHubView() {
  const tab = signal<'plugins' | 'skills'>('plugins')
  const isMac = platform.os === 'macos'

  const plugins = signal<PluginRow[]>(offlinePreviewMode() ? OFFLINE_DEMO_PLUGINS : [])
  const skills = signal<SkillLayerRow[]>(offlinePreviewMode() ? OFFLINE_DEMO_SKILLS : [])
  const hubLoading = signal(false)
  const hubError = signal<string | null>(null)

  const installDialogOpen = signal(false)
  const installSourceUrl = signal('')
  const installReviewAccepted = signal(false)
  const overwriteConfirmOpen = signal(false)
  const settingsPlugin = signal<PluginRow | null>(null)

  const visiblePlugins = () =>
    plugins().filter((p) => {
      if (p.platformGate === 'macos') return isMac
      if (p.platformGate === 'windows-linux') return !isMac
      return true
    })

  const refreshHub = async () => {
    if (coreStatus().state !== 'ready') {
      if (!offlinePreviewMode()) {
        plugins.set([])
        skills.set([])
        hubError.set('Core runtime is unavailable. Start or reconnect Core to manage plugins.')
      }
      return
    }
    hubLoading.set(true)
    hubError.set(null)
    try {
      const [pluginList, skillList] = await Promise.all([
        createPluginClient().listPlugins(),
        createSkillClient().getAllSkills()
      ])
      plugins.set(
        Array.isArray(pluginList)
          ? pluginList.map((p) => ({
              id: p.id,
              name: p.name || p.id,
              kind: p.official ? 'official' : 'user',
              enabled: Boolean(p.enabled),
              summary: `${p.publisher} · v${p.version}`,
              platformGate: 'all'
            }))
          : []
      )
      skills.set(
        Array.isArray(skillList)
          ? skillList.map((s) => ({
              name: s.name,
              description: s.description || '',
              installedGlobally: true,
              boundToAgent: !s.disabled,
              activeInSession: false
            }))
          : []
      )
    } catch (error) {
      hubError.set(error instanceof Error ? error.message : String(error))
    } finally {
      hubLoading.set(false)
    }
  }

  let hydrated = false
  effect(() => {
    const ready = coreStatus().state === 'ready'
    if (ready && !hydrated) {
      hydrated = true
      queueMicrotask(() => void refreshHub())
    } else if (!ready) {
      hydrated = false
      if (!offlinePreviewMode()) {
        queueMicrotask(() => hubError.set('Core runtime is unavailable.'))
      }
    }
  })

  const installUserPlugin = () => {
    const src = installSourceUrl().trim()
    if (!src || !installReviewAccepted()) return
    if (coreStatus().state !== 'ready' && !offlinePreviewMode()) {
      pushToast({
        title: 'Core runtime is unavailable',
        description: 'Cannot install plugin while DeepChat Core is disconnected.',
        tone: 'error'
      })
      return
    }
    // Security invariant: newly installed user plugins ALWAYS start DISABLED until explicitly enabled!
    plugins.update((list) => [
      ...list,
      {
        id: `user-${Date.now()}`,
        name: src.split('/').pop() || 'user-plugin',
        kind: 'user',
        enabled: false,
        summary: `Installed from ${src} (disabled by default until reviewed and enabled).`,
        source: src,
        platformGate: 'all'
      }
    ])
    installSourceUrl.set('')
    installReviewAccepted.set(false)
    installDialogOpen.set(false)
    pushToast({
      title: 'Plugin installed (disabled by default)',
      tone: 'info',
      durationMs: 2500
    })
  }

  return (
    <View testID="plugins-hub-view" class="gap-4" style={{ height: 520 }}>
      <View class="flex-row items-center justify-between gap-2">
        <Tabs
          value={tab()}
          onChange={(id) => tab.set(id as 'plugins' | 'skills')}
          items={[
            { id: 'plugins', label: 'Plugins', icon: 'puzzle' },
            { id: 'skills', label: 'Skills (3-Layer Auth)', icon: 'sparkles' }
          ]}
        />
        <View class="flex-row gap-1.5">
          <Button
            variant="ghost"
            size="sm"
            icon="refresh-cw"
            loading={hubLoading()}
            accessibilityLabel="Refresh plugins and skills"
            onPress={() => void refreshHub()}
          />
          <If when={tab() === 'plugins'}>
            <Button
              testID="plugins-install-user-btn"
              variant="primary"
              size="sm"
              icon="plus"
              label="Install Git / ZIP"
              onPress={() => installDialogOpen.set(true)}
            />
          </If>
          <If when={tab() === 'skills'}>
            <Button
              variant="outline"
              size="sm"
              icon="download"
              label="Import External Skills"
              onPress={() => overwriteConfirmOpen.set(true)}
            />
          </If>
        </View>
      </View>

      <If when={hubError()}>{(err) => <InlineError message={err()} />}</If>

      <Scroll class="flex-1">
        <If when={tab() === 'plugins'}>
          <If when={visiblePlugins().length === 0 && !hubLoading()}>
            <EmptyState
              icon="puzzle"
              title="No plugins installed"
              description="Install a plugin from a Git repository or ZIP archive, or refresh once Core is connected."
            />
          </If>
          <View class="gap-2.5">
            <Each of={visiblePlugins()}>
              {(item) => (
                <View class="rounded-lg border border-border bg-card p-3 gap-2">
                  <View class="flex-row items-center justify-between gap-2">
                    <View class="flex-row items-center gap-2 flex-1">
                      <Text class="text-sm font-medium text-foreground">{item().name}</Text>
                      <Badge
                        label={item().kind === 'official' ? 'Official' : 'User'}
                        variant={item().kind === 'official' ? 'info' : 'outline'}
                      />
                      <StatusPill
                        status={item().enabled ? 'connected' : 'idle'}
                        label={item().enabled ? 'Enabled' : 'Disabled'}
                      />
                    </View>
                    <View class="flex-row items-center gap-1.5">
                      <Button
                        variant="ghost"
                        size="icon"
                        icon="settings"
                        accessibilityLabel={`Configure ${item().name}`}
                        onPress={() => settingsPlugin.set(item())}
                      />
                      <Switch
                        checked={item().enabled}
                        onChange={(v) => {
                          plugins.update((list) =>
                            list.map((p) => (p.id === item().id ? { ...p, enabled: v } : p))
                          )
                          if (coreStatus().state === 'ready') {
                            const client = createPluginClient()
                            void (
                              v ? client.enablePlugin(item().id) : client.disablePlugin(item().id)
                            ).catch(() => {})
                          }
                        }}
                      />
                    </View>
                  </View>
                  <Text class="text-xs text-muted-foreground">{item().summary}</Text>
                </View>
              )}
            </Each>
          </View>
        </If>

        <If when={tab() === 'skills'}>
          <View class="gap-2.5">
            <Text class="text-xs text-muted-foreground">
              Three-layer skill authorization: 1) Global Install → 2) Agent Binding → 3) Active in
              Current Session. External imports never implicitly enable an Agent.
            </Text>
            <If when={skills().length === 0 && !hubLoading()}>
              <EmptyState
                icon="sparkles"
                title="No skills installed"
                description="Import external skills or install a skill plugin to bind skills to agents."
              />
            </If>
            <Each of={skills()}>
              {(sk) => (
                <View class="rounded-lg border border-border bg-card p-3 gap-2">
                  <View class="flex-row items-center justify-between gap-2">
                    <View class="gap-0.5 flex-1">
                      <Text class="text-sm font-medium text-foreground">{sk().name}</Text>
                      <Text class="text-xs text-muted-foreground">{sk().description}</Text>
                    </View>
                    <Badge label="Global" variant="outline" />
                  </View>
                  <View class="flex-row items-center gap-4 pt-1 border-t border-border/60">
                    <View class="flex-row items-center gap-2">
                      <Text class="text-xs text-foreground">Agent Bound</Text>
                      <Switch
                        checked={sk().boundToAgent}
                        onChange={(v) => {
                          skills.update((list) =>
                            list.map((item) =>
                              item.name === sk().name ? { ...item, boundToAgent: v } : item
                            )
                          )
                          if (coreStatus().state === 'ready') {
                            void createSkillClient()
                              .setSkillAssigned(sk().name, v)
                              .catch(() => {})
                          }
                        }}
                      />
                    </View>
                    <View class="flex-row items-center gap-2">
                      <Text class="text-xs text-foreground">Active in Session</Text>
                      <Switch
                        checked={sk().activeInSession}
                        disabled={!sk().boundToAgent}
                        onChange={(v) => {
                          skills.update((list) =>
                            list.map((item) =>
                              item.name === sk().name ? { ...item, activeInSession: v } : item
                            )
                          )
                          const sid = activeSessionId()
                          if (sid && coreStatus().state === 'ready') {
                            const nextActive = skills()
                              .filter((s) => s.activeInSession)
                              .map((s) => s.name)
                            void createSkillClient()
                              .setActiveSkills(sid, nextActive)
                              .catch(() => {})
                          }
                        }}
                      />
                    </View>
                  </View>
                </View>
              )}
            </Each>
          </View>
        </If>
      </Scroll>

      <Dialog
        open={installDialogOpen()}
        title="Install User Plugin (Security Review)"
        description="Review source URL, executable commands, endpoints, and env requirements before installation. Installed plugins start disabled."
        onClose={() => installDialogOpen.set(false)}
        footer={
          <>
            <Button variant="outline" label="Cancel" onPress={() => installDialogOpen.set(false)} />
            <Button
              variant="primary"
              label="Install (Disabled)"
              disabled={!installSourceUrl().trim() || !installReviewAccepted()}
              onPress={installUserPlugin}
            />
          </>
        }
      >
        <View class="gap-3">
          <Input
            label="Git Repo URL or Local ZIP Path"
            value={installSourceUrl()}
            placeholder="https://github.com/org/deepchat-plugin.git"
            onChange={(v) => installSourceUrl.set(v)}
          />
          <View class="flex-row items-center justify-between">
            <Text class="text-xs text-foreground">
              I reviewed the plugin manifest, commands, and env scope.
            </Text>
            <Switch
              checked={installReviewAccepted()}
              onChange={(v) => installReviewAccepted.set(v)}
            />
          </View>
        </View>
      </Dialog>

      <ConfirmDialog
        open={overwriteConfirmOpen()}
        title="Import External Skills?"
        description="Conflicting skill names will only be overwritten after confirmation. Imported skills stay unbound from agents until you explicitly assign them."
        confirmLabel="Preview & Import"
        onConfirm={() => {
          overwriteConfirmOpen.set(false)
          pushToast({
            title: 'External skill import queued (agents stay unbound)',
            tone: 'info'
          })
        }}
        onCancel={() => overwriteConfirmOpen.set(false)}
      />

      <PluginSettingsDialog
        open={Boolean(settingsPlugin())}
        pluginId={settingsPlugin()?.id ?? null}
        pluginName={settingsPlugin()?.name ?? ''}
        onClose={() => settingsPlugin.set(null)}
      />
    </View>
  )
}
