import { cleanup, effect, platform, Scroll, signal, Text, View } from 'nsh'
import { FREEFALL_PLUGIN_ID } from '@shared/types/plugin'
import { coreStatus, createPluginClient, createSkillClient, offlinePreviewMode } from '../../api'
import { activeSessionId } from '../../stores/sessionStore'
import {
  Badge,
  Button,
  EmptyState,
  InlineError,
  pushToast,
  StatusPill,
  Switch,
  Tabs,
  tr
} from '../../ui'
import { openFreefallPermissionGuide } from '../computer-use/FreefallPermissionGuideDialog'
import { ImportExternalSkillsDialog } from './ImportExternalSkillsDialog'
import { PluginSettingsDialog } from './PluginSettingsDialog'
import { UserPluginInstallDialog } from './UserPluginInstallDialog'

interface PluginRow {
  id: string
  name: string
  kind: 'official' | 'user'
  enabled: boolean
  summary: string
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
  const sessionActiveSkills = signal<string[]>([])
  const sessionSkillsLoaded = signal(false)
  const hubLoading = signal(false)
  const hubError = signal<string | null>(null)

  const installDialogOpen = signal(false)
  const importSkillsOpen = signal(false)
  const settingsPlugin = signal<PluginRow | null>(null)

  let activeSkillsSeq = 0
  let offSessionSkills: (() => void) | null = null
  let offSkillCatalog: (() => void) | null = null

  cleanup(() => {
    offSessionSkills?.()
    offSessionSkills = null
    offSkillCatalog?.()
    offSkillCatalog = null
  })

  const visiblePlugins = () =>
    plugins().filter((p) => {
      if (p.platformGate === 'macos') return isMac
      if (p.platformGate === 'windows-linux') return !isMac
      return true
    })

  const applyActiveSkillList = (activeNames: string[]) => {
    const activeSet = new Set(activeNames)
    sessionActiveSkills.set(activeNames)
    skills.update((list) =>
      list.map((s) => ({
        ...s,
        activeInSession: activeSet.has(s.name)
      }))
    )
  }

  const refreshActiveSkillsForSession = async (sid: string | null) => {
    const seq = ++activeSkillsSeq
    if (!sid || coreStatus().state !== 'ready') {
      sessionSkillsLoaded.set(!sid)
      if (!sid) applyActiveSkillList([])
      return
    }
    try {
      const active = await createSkillClient().getActiveSkills(sid)
      if (seq !== activeSkillsSeq || activeSessionId() !== sid) return
      applyActiveSkillList(Array.isArray(active) ? active : [])
      sessionSkillsLoaded.set(true)
    } catch (err) {
      if (seq !== activeSkillsSeq) return
      sessionSkillsLoaded.set(false)
      hubError.set(err instanceof Error ? err.message : String(err))
    }
  }

  const refreshHub = async () => {
    if (coreStatus().state !== 'ready') {
      if (!offlinePreviewMode()) {
        plugins.set([])
        skills.set([])
        sessionActiveSkills.set([])
        sessionSkillsLoaded.set(false)
        hubError.set(tr('settings.plugins.loadFailed'))
      }
      return
    }
    hubLoading.set(true)
    hubError.set(null)
    const sid = activeSessionId()
    const seq = ++activeSkillsSeq
    try {
      const skillClient = createSkillClient()
      const [pluginList, skillList, activeList] = await Promise.all([
        createPluginClient().listPlugins(),
        skillClient.getAllSkills(),
        sid ? skillClient.getActiveSkills(sid).catch(() => null) : Promise.resolve<string[]>([])
      ])
      plugins.set(
        Array.isArray(pluginList)
          ? pluginList.map((p) => ({
              id: p.id,
              name: p.name || p.id,
              kind: p.official ? 'official' : 'user',
              enabled: Boolean(p.enabled),
              summary:
                p.id === FREEFALL_PLUGIN_ID
                  ? tr('settings.pluginsHub.freefallDescription')
                  : `${p.publisher} · v${p.version}`,
              platformGate: 'all'
            }))
          : []
      )
      const resolvedActive = Array.isArray(activeList) ? activeList : sessionActiveSkills()
      const activeSet = new Set(resolvedActive)
      if (seq === activeSkillsSeq && activeSessionId() === sid) {
        sessionActiveSkills.set(resolvedActive)
        sessionSkillsLoaded.set(activeList !== null)
      }
      skills.set(
        Array.isArray(skillList)
          ? skillList.map((s) => ({
              name: s.name,
              description: s.description || '',
              installedGlobally: true,
              boundToAgent: !s.disabled,
              activeInSession: activeSet.has(s.name)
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
      queueMicrotask(() => {
        void refreshHub()
        if (!offSessionSkills) {
          try {
            const sc = createSkillClient()
            offSessionSkills = sc.onSessionChanged((ev) => {
              if (ev.conversationId === activeSessionId()) {
                applyActiveSkillList(ev.skills)
                sessionSkillsLoaded.set(true)
              }
            })
            offSkillCatalog = sc.onCatalogChanged(() => {
              void refreshHub()
            })
          } catch {
            // standalone mode
          }
        }
      })
    } else if (!ready) {
      hydrated = false
      if (!offlinePreviewMode()) {
        queueMicrotask(() => hubError.set(tr('settings.plugins.loadFailed')))
      }
    }
  })

  // Keep activeInSession synchronized whenever user switches conversations (F04)
  let lastSyncedSessionId: string | null = null
  effect(() => {
    const sid = activeSessionId()
    const ready = coreStatus().state === 'ready'
    if (!ready || sid === lastSyncedSessionId) return
    lastSyncedSessionId = sid
    queueMicrotask(() => void refreshActiveSkillsForSession(sid))
  })

  const togglePluginEnabled = async (row: PluginRow, nextEnabled: boolean) => {
    if (coreStatus().state !== 'ready') {
      if (offlinePreviewMode()) {
        plugins.update((list) =>
          list.map((p) => (p.id === row.id ? { ...p, enabled: nextEnabled } : p))
        )
        return
      }
      pushToast({ title: tr('settings.plugins.actionFailed'), tone: 'error' })
      return
    }
    const prev = row.enabled
    plugins.update((list) =>
      list.map((p) => (p.id === row.id ? { ...p, enabled: nextEnabled } : p))
    )
    try {
      const client = createPluginClient()
      const res = nextEnabled
        ? await client.enablePlugin(row.id)
        : await client.disablePlugin(row.id)
      if (!res.ok) {
        throw new Error(res.error || tr('settings.plugins.actionFailed'))
      }
    } catch (err) {
      plugins.update((list) => list.map((p) => (p.id === row.id ? { ...p, enabled: prev } : p)))
      pushToast({
        title: tr('settings.plugins.actionFailed'),
        description: err instanceof Error ? err.message : String(err),
        tone: 'error'
      })
    }
  }

  const toggleSkillAgentBinding = async (row: SkillLayerRow, nextBound: boolean) => {
    const prev = row.boundToAgent
    if (coreStatus().state !== 'ready') {
      if (offlinePreviewMode()) {
        skills.update((list) =>
          list.map((s) => (s.name === row.name ? { ...s, boundToAgent: nextBound } : s))
        )
        return
      }
      pushToast({ title: tr('settings.skills.detail.agentUpdateFailed'), tone: 'error' })
      return
    }
    skills.update((list) =>
      list.map((s) => (s.name === row.name ? { ...s, boundToAgent: nextBound } : s))
    )
    try {
      await createSkillClient().setSkillAssigned(row.name, nextBound)
    } catch (err) {
      skills.update((list) =>
        list.map((s) => (s.name === row.name ? { ...s, boundToAgent: prev } : s))
      )
      pushToast({
        title: tr('settings.skills.detail.agentUpdateFailed'),
        description: err instanceof Error ? err.message : String(err),
        tone: 'error'
      })
    }
  }

  const toggleSkillInSession = async (row: SkillLayerRow, nextActive: boolean) => {
    const sid = activeSessionId()
    if (!sid) return
    if (coreStatus().state !== 'ready') {
      if (offlinePreviewMode()) {
        const nextSet = new Set(sessionActiveSkills())
        if (nextActive) nextSet.add(row.name)
        else nextSet.delete(row.name)
        applyActiveSkillList(Array.from(nextSet))
        return
      }
      pushToast({ title: tr('common.error.operationFailed'), tone: 'error' })
      return
    }

    const prevActiveList = [...sessionActiveSkills()]
    try {
      const client = createSkillClient()
      // Always merge against current server state if not yet loaded, so prior active skills are never wiped (F04)
      const baseline = sessionSkillsLoaded() ? prevActiveList : await client.getActiveSkills(sid)
      const nextSet = new Set(baseline)
      if (nextActive) nextSet.add(row.name)
      else nextSet.delete(row.name)
      const desired = Array.from(nextSet)
      applyActiveSkillList(desired)

      const committed = nextActive
        ? await client.setActiveSkills(sid, desired)
        : await client.removeActiveSkill(sid, row.name)
      applyActiveSkillList(committed)
      sessionSkillsLoaded.set(true)
    } catch (err) {
      applyActiveSkillList(prevActiveList)
      pushToast({
        title: tr('common.error.operationFailed'),
        description: err instanceof Error ? err.message : String(err),
        tone: 'error'
      })
    }
  }

  const isFreefallRow = (id: string) => id === FREEFALL_PLUGIN_ID || id === 'official-freefall'

  return (
    <View testID="plugins-hub-view" class="gap-4" style={{ height: 520 }}>
      <View class="flex-row items-center justify-between gap-2">
        <Tabs
          value={tab()}
          onChange={(id) => tab.set(id as 'plugins' | 'skills')}
          items={[
            { id: 'plugins', label: tr('routes.plugins'), icon: 'puzzle' },
            { id: 'skills', label: tr('settings.skills.title'), icon: 'sparkles' }
          ]}
        />
        <View class="flex-row gap-1.5">
          <Button
            variant="ghost"
            size="sm"
            icon="refresh-cw"
            loading={hubLoading()}
            accessibilityLabel={tr('settings.environments.actions.refresh')}
            onPress={() => void refreshHub()}
          />
          <If when={tab() === 'plugins'}>
            <Button
              testID="plugins-install-user-btn"
              variant="primary"
              size="sm"
              icon="plus"
              label={tr('settings.userPlugins.install')}
              onPress={() => installDialogOpen.set(true)}
            />
          </If>
          <If when={tab() === 'skills'}>
            <Button
              testID="skills-import-external-btn"
              variant="outline"
              size="sm"
              icon="download"
              label={tr('settings.skills.agentImport.menuItem')}
              onPress={() => importSkillsOpen.set(true)}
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
              title={tr('settings.plugins.empty')}
              description={tr('settings.userPlugins.installDescription')}
            />
          </If>
          <View class="gap-2.5">
            <Each of={visiblePlugins()}>
              {(item) => (
                <View class="rounded-lg border border-border bg-card p-3 gap-2">
                  <View class="flex-row items-center justify-between gap-2">
                    <View class="flex-row items-center gap-2 flex-1 min-w-0">
                      <Text class="text-sm font-medium text-foreground truncate">
                        {item().name}
                      </Text>
                      <Badge
                        label={
                          item().kind === 'official'
                            ? tr('settings.pluginsHub.builtinCapability')
                            : tr('settings.userPlugins.userPlugin')
                        }
                        variant={item().kind === 'official' ? 'info' : 'outline'}
                      />
                      <StatusPill
                        status={item().enabled ? 'connected' : 'idle'}
                        label={item().enabled ? tr('common.enabled') : tr('common.disabled')}
                      />
                    </View>
                    <View class="flex-row items-center gap-1.5 shrink-0">
                      <If when={isMac && isFreefallRow(item().id)}>
                        <Button
                          testID="plugins-freefall-permissions-btn"
                          variant="outline"
                          size="sm"
                          icon="shield-check"
                          label={tr('settings.plugins.freefallPermissions.title')}
                          onPress={() => openFreefallPermissionGuide()}
                        />
                      </If>
                      <Button
                        testID={`plugin-settings-btn-${item().id}`}
                        variant="ghost"
                        size="icon"
                        icon="settings"
                        accessibilityLabel={`${tr('settings.pluginsHub.manage')} ${item().name}`}
                        onPress={() => settingsPlugin.set(item())}
                      />
                      <Switch
                        checked={item().enabled}
                        onChange={(v) => void togglePluginEnabled(item(), v)}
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
            <Text class="text-xs text-muted-foreground">{tr('settings.skills.description')}</Text>
            <If when={skills().length === 0 && !hubLoading()}>
              <EmptyState
                icon="sparkles"
                title={tr('settings.skills.agentImport.emptyPreview')}
                description={tr('settings.skills.agentImport.description')}
              />
            </If>
            <Each of={skills()}>
              {(sk) => (
                <View class="rounded-lg border border-border bg-card p-3 gap-2">
                  <View class="flex-row items-center justify-between gap-2">
                    <View class="gap-0.5 flex-1 min-w-0">
                      <Text class="text-sm font-medium text-foreground truncate">{sk().name}</Text>
                      <Text class="text-xs text-muted-foreground">
                        {sk().description || tr('settings.skills.detail.noDescription')}
                      </Text>
                    </View>
                    <Badge label={tr('settings.skills.title')} variant="outline" />
                  </View>
                  <View class="flex-row items-center gap-4 pt-1 border-t border-border/60 flex-wrap">
                    <View class="flex-row items-center gap-2">
                      <Text class="text-xs text-foreground">
                        {tr('settings.skills.detail.enabledAgents')}
                      </Text>
                      <Switch
                        checked={sk().boundToAgent}
                        onChange={(v) => void toggleSkillAgentBinding(sk(), v)}
                      />
                    </View>
                    <View class="flex-row items-center gap-2">
                      <Text class="text-xs text-foreground">
                        {tr('settings.skills.detail.enabled')}
                      </Text>
                      <Switch
                        checked={sk().activeInSession}
                        disabled={!sk().boundToAgent || !activeSessionId()}
                        onChange={(v) => void toggleSkillInSession(sk(), v)}
                      />
                    </View>
                  </View>
                </View>
              )}
            </Each>
          </View>
        </If>
      </Scroll>

      <UserPluginInstallDialog
        open={installDialogOpen()}
        onClose={() => installDialogOpen.set(false)}
        onInstalled={() => void refreshHub()}
      />

      <ImportExternalSkillsDialog
        open={importSkillsOpen()}
        onClose={() => importSkillsOpen.set(false)}
        onImported={() => void refreshHub()}
      />

      <PluginSettingsDialog
        open={Boolean(settingsPlugin())}
        pluginId={settingsPlugin()?.id ?? null}
        pluginName={settingsPlugin()?.name ?? ''}
        onClose={() => settingsPlugin.set(null)}
        onChanged={() => void refreshHub()}
      />
    </View>
  )
}
