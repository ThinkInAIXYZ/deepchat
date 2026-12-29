import { cleanup, effect, keymap, platform, Scroll, signal, Text, token, View } from 'nsh'
import { Button as BaseButton } from 'nsh/base'
import type { Agent } from '@shared/types/agent-interface'
import type { UnifiedSkillItem } from '@shared/types/skillManagement'
import {
  coreStatus,
  createConfigClient,
  createPluginClient,
  createSkillClient,
  offlinePreviewMode
} from '../../api'
import { activeSession, activeSessionId } from '../../stores/sessionStore'
import { commandPaletteOpen, pluginsHubOpen } from '../../stores/uiLayoutStore'
import {
  Badge,
  Button,
  ConfirmDialog,
  Dialog,
  EmptyState,
  Icon,
  InlineError,
  Input,
  pushToast,
  StatusPill,
  Switch,
  Tabs,
  tr
} from '../../ui'
import { ImportExternalSkillsDialog } from './ImportExternalSkillsDialog'
import {
  getPluginDisplayDescription,
  getPluginIconName,
  PluginDetailView
} from './PluginSettingsDialog'
import { UserPluginInstallDialog } from './UserPluginInstallDialog'

interface PluginRow {
  id: string
  name: string
  version: string
  publisher: string
  kind: 'official' | 'user'
  enabled: boolean
  summary: string
  platformGate?: 'macos' | 'windows-linux' | 'all'
}

interface SkillRow {
  name: string
  description: string
  path: string
  mutable: boolean
  disabled: boolean
  assignedAgentIds: string[]
  activeInSession: boolean
}

const OFFLINE_DEMO_PLUGINS: PluginRow[] = [
  {
    id: 'official-freefall',
    name: 'DeepChat Freefall (Computer Use)',
    version: '1.0.0',
    publisher: 'DeepChat',
    kind: 'official',
    enabled: false,
    summary: 'Native macOS 14+ GUI automation plugin (Screen Recording + Accessibility).',
    platformGate: 'macos'
  },
  {
    id: 'official-cua',
    name: 'DeepChat CUA (Computer Use)',
    version: '1.0.4',
    publisher: 'DeepChat',
    kind: 'official',
    enabled: false,
    summary: 'Windows / Linux desktop automation runtime.',
    platformGate: 'windows-linux'
  },
  {
    id: 'com.deepchat.plugins.feishu',
    name: 'Feishu/Lark Integration',
    version: '0.1.0',
    publisher: 'DeepChat',
    kind: 'official',
    enabled: false,
    summary: 'Connect Feishu / Lark workspace tools.',
    platformGate: 'all'
  },
  {
    id: 'com.deepchat.plugins.nowledge-mem',
    name: 'Nowledge Mem',
    version: '0.1.0',
    publisher: 'DeepChat',
    kind: 'official',
    enabled: false,
    summary: 'Carry conversations and decisions across AI tools.',
    platformGate: 'all'
  },
  {
    id: 'com.deepchat.plugins.memcode',
    name: 'Memcode',
    version: '0.1.0',
    publisher: 'DeepChat',
    kind: 'official',
    enabled: false,
    summary: 'Cross-conversation memory via Memcode HTTP MCP.',
    platformGate: 'all'
  }
]

const OFFLINE_DEMO_SKILLS: SkillRow[] = [
  {
    name: 'code-review',
    description: 'Structured root-cause and security review checklist.',
    path: 'skills/code-review/SKILL.md',
    mutable: true,
    disabled: false,
    assignedAgentIds: ['deepchat'],
    activeInSession: false
  }
]

export function PluginsHubView() {
  const tab = signal<'plugins' | 'skills'>('plugins')
  const isMac = platform.os === 'macos'

  const plugins = signal<PluginRow[]>(offlinePreviewMode() ? OFFLINE_DEMO_PLUGINS : [])
  const skills = signal<SkillRow[]>(offlinePreviewMode() ? OFFLINE_DEMO_SKILLS : [])
  const agents = signal<Agent[]>([])
  const sessionActiveSkills = signal<string[]>([])
  const sessionSkillsLoaded = signal(false)
  const hubLoading = signal(false)
  const hubError = signal<string | null>(null)

  // Skills controls
  const skillSearch = signal('')
  const draftSuggestionsEnabled = signal(false)
  const draftSuggestionsLoaded = signal(offlinePreviewMode())
  const selectedSkill = signal<SkillRow | null>(null)
  const skillMarkdown = signal('')
  const skillMarkdownLoading = signal(false)
  const skillOpPending = signal(false)
  const deleteSkillConfirmOpen = signal(false)

  // Sub-views & dialogs
  const selectedPlugin = signal<PluginRow | null>(null)
  const detailModalOpen = signal(false)
  const installDialogOpen = signal(false)
  const importSkillsOpen = signal(false)

  let activeSkillsSeq = 0
  let offSessionSkills: (() => void) | null = null
  let offSkillCatalog: (() => void) | null = null

  cleanup(() => {
    offSessionSkills?.()
    offSessionSkills = null
    offSkillCatalog?.()
    offSkillCatalog = null
  })

  // Handle Escape cleanly when PluginsHubView is rendered as a full main-stage subpage:
  // - inside Plugin Detail -> back to Plugins list
  // - at top-level Hub -> close Plugins Hub (`pluginsHubOpen.set(false)`)
  // Pause binding whenever a modal dialog or Command Palette is open so Escape closes it first.
  effect(() => {
    const blockedByOverlay =
      installDialogOpen() ||
      importSkillsOpen() ||
      Boolean(selectedSkill()) ||
      deleteSkillConfirmOpen() ||
      detailModalOpen() ||
      commandPaletteOpen()
    if (blockedByOverlay) return
    try {
      return keymap.bind(
        {
          escape: () => {
            if (selectedPlugin()) {
              selectedPlugin.set(null)
            } else {
              pluginsHubOpen.set(false)
            }
          }
        },
        { when: 'always', overFocused: true, scope: 'window' }
      )
    } catch {
      return undefined
    }
  })

  const visiblePlugins = () =>
    plugins().filter((p) => {
      if (p.platformGate === 'macos') return isMac
      if (p.platformGate === 'windows-linux') return !isMac
      return true
    })

  const filteredSkills = () => {
    const q = skillSearch().trim().toLowerCase()
    if (!q) return skills()
    return skills().filter(
      (s) => s.name.toLowerCase().includes(q) || s.description.toLowerCase().includes(q)
    )
  }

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

  const mapUnifiedSkill = (s: UnifiedSkillItem, activeSet: Set<string>): SkillRow => ({
    name: s.name,
    description: s.description || '',
    path: s.path || '',
    mutable: Boolean(s.mutable),
    disabled: Boolean(s.disabled),
    assignedAgentIds: Array.isArray(s.assignedAgentIds) ? s.assignedAgentIds : [],
    activeInSession: activeSet.has(s.name)
  })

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
      const configClient = createConfigClient()
      const [pluginList, skillList, activeList, agentList, draftEnabled] = await Promise.all([
        createPluginClient().listPlugins(),
        skillClient.getAllSkills(),
        sid ? skillClient.getActiveSkills(sid).catch(() => null) : Promise.resolve<string[]>([]),
        configClient.listAgents({ agentType: 'deepchat' }).catch(() => []),
        configClient.getSkillDraftSuggestionsEnabled().catch(() => false)
      ])
      plugins.set(
        Array.isArray(pluginList)
          ? pluginList.map((p) => ({
              id: p.id,
              name: p.name || p.id,
              version: p.version || '0.1.0',
              publisher: p.publisher || 'DeepChat',
              kind: p.official ? 'official' : 'user',
              enabled: Boolean(p.enabled),
              summary: getPluginDisplayDescription(
                p.id,
                p.publisher,
                p.version,
                p.userPlugin?.package.description
              ),
              platformGate: 'all'
            }))
          : []
      )
      agents.set(Array.isArray(agentList) ? agentList : [])
      draftSuggestionsEnabled.set(Boolean(draftEnabled))
      draftSuggestionsLoaded.set(true)

      const resolvedActive = Array.isArray(activeList) ? activeList : sessionActiveSkills()
      const activeSet = new Set(resolvedActive)
      if (seq === activeSkillsSeq && activeSessionId() === sid) {
        sessionActiveSkills.set(resolvedActive)
        sessionSkillsLoaded.set(activeList !== null)
      }
      const mappedSkills = Array.isArray(skillList)
        ? skillList.map((s) => mapUnifiedSkill(s, activeSet))
        : []
      skills.set(mappedSkills)
      if (selectedSkill()) {
        const refreshed = mappedSkills.find((s) => s.name === selectedSkill()!.name) ?? null
        selectedSkill.set(refreshed)
      }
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

  let lastSyncedSessionId: string | null = null
  let lastSyncedProject: string | null = null
  effect(() => {
    const sid = activeSessionId()
    const project = activeSession()?.projectDir ?? null
    const ready = coreStatus().state === 'ready'
    if (!ready || (sid === lastSyncedSessionId && project === lastSyncedProject)) return
    lastSyncedSessionId = sid
    lastSyncedProject = project
    queueMicrotask(() => {
      sessionSkillsLoaded.set(false)
      void refreshActiveSkillsForSession(sid)
    })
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
      if (!res.ok) throw new Error(res.error || tr('settings.plugins.actionFailed'))
    } catch (err) {
      plugins.update((list) => list.map((p) => (p.id === row.id ? { ...p, enabled: prev } : p)))
      pushToast({
        title: tr('settings.plugins.actionFailed'),
        description: err instanceof Error ? err.message : String(err),
        tone: 'error'
      })
    }
  }

  const toggleDraftSuggestions = async (next: boolean) => {
    const prev = draftSuggestionsEnabled()
    draftSuggestionsEnabled.set(next)
    if (coreStatus().state !== 'ready') return
    try {
      const updated = await createConfigClient().setSkillDraftSuggestionsEnabled(next)
      draftSuggestionsEnabled.set(Boolean(updated))
    } catch {
      draftSuggestionsEnabled.set(prev)
    }
  }

  const toggleSkillEnabled = async (row: SkillRow, nextEnabled: boolean) => {
    const prevDisabled = row.disabled
    skills.update((list) =>
      list.map((s) => (s.name === row.name ? { ...s, disabled: !nextEnabled } : s))
    )
    if (selectedSkill()?.name === row.name) {
      selectedSkill.update((cur) => (cur ? { ...cur, disabled: !nextEnabled } : null))
    }
    if (coreStatus().state !== 'ready') return
    try {
      await createSkillClient().setSkillDisabled(row.name, !nextEnabled)
    } catch (err) {
      skills.update((list) =>
        list.map((s) => (s.name === row.name ? { ...s, disabled: prevDisabled } : s))
      )
      pushToast({
        title: tr('settings.skills.detail.agentUpdateFailed'),
        description: err instanceof Error ? err.message : String(err),
        tone: 'error'
      })
    }
  }

  const toggleSkillForAgent = async (row: SkillRow, agentId: string, enabled: boolean) => {
    if (skillOpPending()) return
    const nextAgents = enabled
      ? Array.from(new Set([...row.assignedAgentIds, agentId]))
      : row.assignedAgentIds.filter((id) => id !== agentId)

    skills.update((list) =>
      list.map((s) => (s.name === row.name ? { ...s, assignedAgentIds: nextAgents } : s))
    )
    if (selectedSkill()?.name === row.name) {
      selectedSkill.set({ ...row, assignedAgentIds: nextAgents })
    }
    if (coreStatus().state !== 'ready') return

    skillOpPending.set(true)
    try {
      const allForAgent = skills()
        .filter((s) => s.assignedAgentIds.includes(agentId))
        .map((s) => s.name)
      await createSkillClient().setSkillAssignments(agentId, allForAgent)
    } catch (err) {
      skills.update((list) =>
        list.map((s) =>
          s.name === row.name ? { ...s, assignedAgentIds: row.assignedAgentIds } : s
        )
      )
      if (selectedSkill()?.name === row.name) selectedSkill.set(row)
      pushToast({
        title: tr('settings.skills.detail.agentUpdateFailed'),
        description: err instanceof Error ? err.message : String(err),
        tone: 'error'
      })
    } finally {
      skillOpPending.set(false)
    }
  }

  const toggleSkillInSession = async (row: SkillRow, nextActive: boolean) => {
    const sid = activeSessionId()
    if (!sid) return
    const project = activeSession()?.projectDir ?? null
    const isCurrent = () =>
      activeSessionId() === sid && (activeSession()?.projectDir ?? null) === project
    if (coreStatus().state !== 'ready') {
      if (offlinePreviewMode()) {
        const nextSet = new Set(sessionActiveSkills())
        if (nextActive) nextSet.add(row.name)
        else nextSet.delete(row.name)
        applyActiveSkillList(Array.from(nextSet))
      }
      return
    }
    const prevActiveList = [...sessionActiveSkills()]
    try {
      const client = createSkillClient()
      const baseline = sessionSkillsLoaded() ? prevActiveList : await client.getActiveSkills(sid)
      if (!isCurrent()) return
      const nextSet = new Set(baseline)
      if (nextActive) nextSet.add(row.name)
      else nextSet.delete(row.name)
      const desired = Array.from(nextSet)
      applyActiveSkillList(desired)

      const committed = nextActive
        ? await client.setActiveSkills(sid, desired, project)
        : await client.removeActiveSkill(sid, row.name, project)
      if (!isCurrent()) return
      applyActiveSkillList(committed)
      sessionSkillsLoaded.set(true)
      if (selectedSkill()?.name === row.name) {
        selectedSkill.update((cur) =>
          cur ? { ...cur, activeInSession: committed.includes(row.name) } : null
        )
      }
    } catch (err) {
      if (!isCurrent()) return
      applyActiveSkillList(prevActiveList)
      pushToast({
        title: tr('common.error.operationFailed'),
        description: err instanceof Error ? err.message : String(err),
        tone: 'error'
      })
    }
  }

  const openSkillDetail = async (row: SkillRow) => {
    selectedSkill.set(row)
    skillMarkdown.set('')
    if (coreStatus().state !== 'ready') {
      skillMarkdown.set(`# ${row.name}\n\n${row.description}`)
      return
    }
    skillMarkdownLoading.set(true)
    try {
      const content = await createSkillClient().readSkillFile(row.name)
      if (selectedSkill()?.name === row.name) {
        skillMarkdown.set(content || '')
      }
    } catch (err) {
      pushToast({
        title: tr('settings.skills.detail.failed'),
        description: err instanceof Error ? err.message : String(err),
        tone: 'error'
      })
    } finally {
      skillMarkdownLoading.set(false)
    }
  }

  const confirmDeleteSkill = async () => {
    const sk = selectedSkill()
    if (!sk || skillOpPending()) return
    deleteSkillConfirmOpen.set(false)
    if (coreStatus().state !== 'ready') {
      skills.update((list) => list.filter((s) => s.name !== sk.name))
      selectedSkill.set(null)
      return
    }
    skillOpPending.set(true)
    try {
      const res = await createSkillClient().deleteSkill(sk.name, sk.assignedAgentIds)
      if (!res.success) throw new Error(res.error || tr('settings.skills.delete.failed'))
      selectedSkill.set(null)
      pushToast({ title: tr('settings.skills.delete.success'), tone: 'success', durationMs: 2000 })
      await refreshHub()
    } catch (err) {
      pushToast({
        title: tr('settings.skills.delete.failed'),
        description: err instanceof Error ? err.message : String(err),
        tone: 'error'
      })
    } finally {
      skillOpPending.set(false)
    }
  }

  return (
    <View testID="plugins-hub-view" class="flex-1 min-h-0 w-full bg-background">
      {/* Inline full-page Plugin Detail View */}
      <If when={selectedPlugin()}>
        {(plugin) => (
          <PluginDetailView
            pluginId={plugin().id}
            pluginName={plugin().name}
            initialEnabled={plugin().enabled}
            onBack={() => selectedPlugin.set(null)}
            onChanged={() => void refreshHub()}
            onModalOpenChange={(open) => detailModalOpen.set(open)}
          />
        )}
      </If>

      {/* Main Plugins & Skills Hub Subpage */}
      <If when={!selectedPlugin()}>
        <View class="flex-1 min-h-0 w-full">
          {/* Header bar */}
          <View class="px-6 py-3.5 border-b border-border bg-card flex-row items-center justify-between gap-3">
            <Tabs
              value={tab()}
              onChange={(id) => tab.set(id as 'plugins' | 'skills')}
              items={[
                { id: 'plugins', label: tr('routes.plugins'), icon: 'puzzle' },
                { id: 'skills', label: tr('settings.skills.title'), icon: 'sparkles' }
              ]}
            />
            <View class="flex-row items-center gap-2">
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
                  variant="primary"
                  size="sm"
                  icon="download"
                  label={tr('settings.skills.agentImport.menuItem')}
                  onPress={() => importSkillsOpen.set(true)}
                />
              </If>
            </View>
          </View>

          <If when={hubError()}>
            {(err) => (
              <View class="px-6 pt-3">
                <InlineError message={err()} />
              </View>
            )}
          </If>

          <Scroll class="flex-1">
            <View class="mx-auto w-full max-w-5xl px-6 py-6 gap-5">
              {/* Plugins Tab */}
              <If when={tab() === 'plugins'}>
                <View class="gap-4">
                  <Text class="text-xs text-muted-foreground">
                    {tr('settings.pluginsHub.scopeGlobalPlugins')}
                  </Text>

                  <If when={visiblePlugins().length === 0 && !hubLoading()}>
                    <EmptyState
                      icon="puzzle"
                      title={tr('settings.plugins.empty')}
                      description={tr('settings.userPlugins.installDescription')}
                    />
                  </If>

                  <View class="flex-row flex-wrap gap-3">
                    <Each of={visiblePlugins()}>
                      {(item) => (
                        <View
                          testID={`plugin-card-${item().id}`}
                          class="rounded-xl border border-border bg-card p-4 gap-3 justify-between"
                          style={{ width: '48.5%', minWidth: 290 }}
                        >
                          <View class="flex-row items-start justify-between gap-2.5">
                            <View class="flex-row items-start gap-3 flex-1 min-w-0">
                              <View class="h-10 w-10 rounded-xl border border-border bg-muted/50 items-center justify-center shrink-0">
                                <Icon
                                  name={getPluginIconName(item().id)}
                                  size={18}
                                  color={token('foreground')}
                                />
                              </View>
                              <View class="flex-1 min-w-0 gap-1">
                                <Text class="text-sm font-semibold text-foreground truncate">
                                  {item().name}
                                </Text>
                                <View class="flex-row items-center gap-1.5 flex-wrap">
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
                                    label={
                                      item().enabled ? tr('common.enabled') : tr('common.disabled')
                                    }
                                  />
                                </View>
                              </View>
                            </View>
                            <Switch
                              testID={`plugin-toggle-${item().id}`}
                              checked={item().enabled}
                              onChange={(v) => void togglePluginEnabled(item(), v)}
                            />
                          </View>

                          <Text class="text-xs text-muted-foreground">{item().summary}</Text>

                          <View class="flex-row items-center justify-between pt-2 border-t border-border/60">
                            <Text class="text-xs text-muted-foreground">
                              {`${item().publisher} · v${item().version}`}
                            </Text>
                            <Button
                              testID={`plugin-settings-btn-${item().id}`}
                              variant="outline"
                              size="sm"
                              icon="settings"
                              label={tr('settings.pluginsHub.manage')}
                              onPress={() => selectedPlugin.set(item())}
                            />
                          </View>
                        </View>
                      )}
                    </Each>
                  </View>
                </View>
              </If>

              {/* Skills Tab */}
              <If when={tab() === 'skills'}>
                <View class="gap-4">
                  <View class="gap-3">
                    <Text class="text-xs text-muted-foreground">
                      {tr('settings.skills.description')}
                    </Text>

                    {/* Draft Suggestions toggle */}
                    <View
                      testID="skills-draft-suggestions"
                      class="rounded-xl border border-border bg-card px-4 py-3 flex-row items-center justify-between gap-4"
                    >
                      <View class="flex-1 min-w-0 gap-0.5">
                        <Text class="text-xs font-semibold text-foreground">
                          {tr('settings.skills.draftSuggestions.title')}
                        </Text>
                        <Text class="text-xs text-muted-foreground">
                          {tr('settings.skills.draftSuggestions.description')}
                        </Text>
                      </View>
                      <Switch
                        checked={draftSuggestionsEnabled()}
                        disabled={!draftSuggestionsLoaded()}
                        onChange={(v) => void toggleDraftSuggestions(v)}
                      />
                    </View>

                    {/* Search filter */}
                    <View class="flex-row items-center gap-2">
                      <Input
                        testID="skills-search-input"
                        class="flex-1"
                        value={skillSearch()}
                        placeholder={tr('settings.skills.search')}
                        onChange={(v) => skillSearch.set(v)}
                      />
                    </View>
                  </View>

                  <If when={filteredSkills().length === 0 && !hubLoading()}>
                    <EmptyState
                      icon="sparkles"
                      title={
                        skillSearch().trim()
                          ? tr('settings.skills.noResults')
                          : tr('settings.skills.empty')
                      }
                      description={skillSearch().trim() ? '' : tr('settings.skills.emptyHint')}
                    />
                  </If>

                  {/* 2-column Skill cards (NO redundant "Skills" badge on every row) */}
                  <View class="flex-row flex-wrap gap-3">
                    <Each of={filteredSkills()}>
                      {(sk) => (
                        <View
                          testID={`skill-card-${sk().name}`}
                          class="rounded-xl border border-border bg-card p-4 gap-3 justify-between"
                          style={{ width: '48.5%', minWidth: 290 }}
                        >
                          <View class="flex-row items-start justify-between gap-2.5">
                            <BaseButton
                              onPress={() => void openSkillDetail(sk())}
                              class="flex-1 min-w-0 gap-1"
                            >
                              <Text class="text-sm font-semibold text-foreground truncate">
                                {sk().name}
                              </Text>
                              <Text class="text-xs text-muted-foreground">
                                {sk().description || tr('settings.skills.detail.noDescription')}
                              </Text>
                            </BaseButton>
                            <Switch
                              testID={`skill-toggle-${sk().name}`}
                              checked={!sk().disabled}
                              onChange={(v) => void toggleSkillEnabled(sk(), v)}
                            />
                          </View>

                          <View class="flex-row items-center justify-between gap-2 pt-2 border-t border-border/60">
                            <View class="flex-row items-center gap-1.5 flex-wrap">
                              <Badge
                                label={`${tr('settings.skills.detail.enabledAgents')}: ${sk().assignedAgentIds.length}`}
                                variant={sk().assignedAgentIds.length > 0 ? 'info' : 'outline'}
                              />
                              <If when={sk().activeInSession}>
                                <StatusPill
                                  status="connected"
                                  label={tr('settings.skills.detail.enabled')}
                                />
                              </If>
                            </View>
                            <Button
                              variant="ghost"
                              size="sm"
                              icon="book-open"
                              label={tr('settings.skills.card.viewDetails')}
                              onPress={() => void openSkillDetail(sk())}
                            />
                          </View>
                        </View>
                      )}
                    </Each>
                  </View>
                </View>
              </If>
            </View>
          </Scroll>
        </View>
      </If>

      {/* Skill Preview & Management Dialog */}
      <Dialog
        open={Boolean(selectedSkill())}
        testID="skill-detail-dialog"
        title={selectedSkill()?.name ?? ''}
        description={selectedSkill()?.description || tr('settings.skills.detail.noDescription')}
        width={680}
        onClose={() => {
          if (!skillOpPending()) selectedSkill.set(null)
        }}
        footer={
          <>
            <If when={Boolean(selectedSkill()?.mutable)}>
              <Button
                testID="skill-delete-btn"
                variant="destructive"
                size="sm"
                icon="trash-2"
                disabled={skillOpPending()}
                label={tr('settings.skills.detail.delete')}
                onPress={() => deleteSkillConfirmOpen.set(true)}
              />
            </If>
            <Button
              variant="primary"
              size="sm"
              label={tr('common.close')}
              onPress={() => selectedSkill.set(null)}
            />
          </>
        }
      >
        <If when={selectedSkill()}>
          {(sk) => (
            <View class="gap-3">
              {/* Enabled Agents toggles */}
              <View class="rounded-lg border border-border bg-background p-3 gap-2">
                <Text class="text-xs font-semibold text-foreground">
                  {tr('settings.skills.detail.enabledAgents')}
                </Text>
                <Text class="text-xs text-muted-foreground">
                  {tr('settings.skills.detail.enabledAgentsHint')}
                </Text>
                <If when={agents().length === 0}>
                  <Text class="text-xs text-muted-foreground">
                    {tr('settings.skills.detail.noEnabledAgents')}
                  </Text>
                </If>
                <Each of={agents()}>
                  {(agent) => (
                    <View class="flex-row items-center justify-between gap-2 pt-1.5 border-t border-border/50">
                      <Text class="text-xs font-medium text-foreground truncate">
                        {agent().name || agent().id}
                      </Text>
                      <Switch
                        checked={sk().assignedAgentIds.includes(agent().id)}
                        disabled={skillOpPending()}
                        onChange={(v) => void toggleSkillForAgent(sk(), agent().id, v)}
                      />
                    </View>
                  )}
                </Each>
                <If when={Boolean(activeSessionId())}>
                  <View class="flex-row items-center justify-between gap-2 pt-1.5 border-t border-border/50">
                    <Text class="text-xs font-medium text-foreground">
                      {tr('settings.skills.detail.enabled')}
                    </Text>
                    <Switch
                      checked={sk().activeInSession}
                      disabled={sk().disabled || skillOpPending()}
                      onChange={(v) => void toggleSkillInSession(sk(), v)}
                    />
                  </View>
                </If>
              </View>

              {/* Markdown preview */}
              <View class="gap-1.5">
                <Text class="text-xs font-semibold text-foreground">
                  {tr('settings.skills.detail.preview')}
                </Text>
                <Scroll
                  class="rounded-lg border border-border bg-muted/30 p-3"
                  style={{ maxHeight: 260 }}
                >
                  <If when={skillMarkdownLoading()}>
                    <Text class="text-xs text-muted-foreground">{tr('common.loading')}</Text>
                  </If>
                  <If when={!skillMarkdownLoading()}>
                    <Text class="text-xs font-mono text-foreground">
                      {skillMarkdown() || tr('settings.skills.detail.empty')}
                    </Text>
                  </If>
                </Scroll>
              </View>
            </View>
          )}
        </If>
      </Dialog>

      <ConfirmDialog
        open={deleteSkillConfirmOpen()}
        title={tr('settings.skills.detail.confirmDeleteTitle')}
        description={tr('settings.skills.detail.confirmDeleteDescription', {
          name: selectedSkill()?.name ?? ''
        })}
        confirmLabel={tr('settings.skills.detail.delete')}
        cancelLabel={tr('common.cancel')}
        destructive
        loading={skillOpPending()}
        onConfirm={() => void confirmDeleteSkill()}
        onCancel={() => deleteSkillConfirmOpen.set(false)}
      />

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
    </View>
  )
}
