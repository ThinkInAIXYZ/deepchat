import { cleanup, effect, Scroll, signal, Text, token, View } from 'nsh'
import { Button as BaseButton, Terminal, type TerminalRef } from 'nsh/base'
import type { AcpAuthChallenge, AcpAuthRunState } from '@shared/types/acp'
import type { AgentTransferImpact } from '@shared/types/agent-interface'
import {
  coreStatus,
  createAcpAuthClient,
  createConfigClient,
  createSessionClient
} from '../../../api'
import {
  clearAcpAuthChallengeForAgent,
  ensureAcpComposerState
} from '../../../stores/modelCatalogStore'
import {
  defaultChatWorkspacePath,
  defaultProjectPath,
  loadProjectsAndAgents,
  refreshAgents,
  selectedAgent as selectedComposerAgent,
  selectedProjectPath
} from '../../../stores/projectStore'
import { activeSession, activeSessionId } from '../../../stores/sessionStore'
import {
  Badge,
  Button,
  Checkbox,
  Dialog,
  Icon,
  InlineError,
  Input,
  pushToast,
  RadioGroup,
  Select,
  Spinner,
  Switch,
  TextArea,
  tr
} from '../../../ui'
import {
  markSettingsDirty,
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
  rawCommand: string
  args: string[]
  commandPreview: string
  envText: string
}

interface SelectableMcpServer {
  name: string
  type: string
  description: string
}

function formatEnvMap(env?: Record<string, string> | null): string {
  if (!env) return ''
  return Object.entries(env)
    .map(([k, v]) => `${k}=${v}`)
    .join('\n')
}

function parseEnvText(raw: string): Record<string, string> {
  const result: Record<string, string> = {}
  for (const line of raw.split(/\r?\n/)) {
    const trimmed = line.trim()
    if (!trimmed || trimmed.startsWith('#')) continue
    const eq = trimmed.indexOf('=')
    if (eq === -1) {
      result[trimmed] = ''
      continue
    }
    const key = trimmed.slice(0, eq).trim()
    const val = trimmed.slice(eq + 1)
    if (key) result[key] = val
  }
  return result
}

/**
 * Line-delimited manual ACP argument parser matching Electron `AcpSettings.vue`:
 * preserves internal spaces and non-ASCII characters verbatim on each non-empty line.
 */
function parseManualArgsText(raw: string): string[] {
  return raw
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter((line) => line.length > 0)
}

function sameStringSet(a: string[], b: string[]): boolean {
  if (a.length !== b.length) return false
  const sortedA = [...a].sort()
  const sortedB = [...b].sort()
  return sortedA.every((v, i) => v === sortedB[i])
}

type InspectAcpAuthChallenge = AcpAuthChallenge & {
  status?: 'ready' | 'auth_required' | 'unsupported'
  message?: string | null
}

interface AcpAuthModalProps {
  challenge: InspectAcpAuthChallenge
  onClose: () => void
  onSucceeded: () => void
}

function AcpAuthModal(props: AcpAuthModalProps) {
  const initialStatus = props.challenge.status
  const supported = props.challenge.methods.filter((m) => m.type !== 'unsupported')
  const selectedMethodId = signal(supported.length === 1 ? supported[0].id : '')
  const runState = signal<AcpAuthRunState>(initialStatus === 'ready' ? 'succeeded' : 'required')
  const runId = signal<string | null>(null)
  const activeMethodType = signal<'agent' | 'terminal' | null>(null)
  const errorMsg = signal<string | null>(null)

  let terminalRef: TerminalRef | null = null
  let pendingTerminalOutput = ''
  let pendingInputBuf = ''
  let inputTimer: ReturnType<typeof setTimeout> | null = null
  let attemptCounter = 0
  let latestVersion = -1
  let userStartedAuth = false
  let emittedSuccess = false

  const selectedMethod = () =>
    props.challenge.methods.find((m) => m.id === selectedMethodId()) ?? null
  const authPending = () => runState() === 'running' || runState() === 'reconnecting'
  const showStartAction = () =>
    !authPending() && supported.length > 0 && (!userStartedAuth || runState() !== 'succeeded')
  const showTerminalView = () => activeMethodType() === 'terminal' && Boolean(runId())

  const clearPendingInput = () => {
    if (inputTimer) {
      clearTimeout(inputTimer)
      inputTimer = null
    }
    pendingInputBuf = ''
  }

  const cancelRunQuietly = (activeRunId: string) => {
    if (coreStatus().state !== 'ready') return
    void createAcpAuthClient()
      .cancel(activeRunId)
      .catch(() => {})
  }

  const invalidateAttempt = () => {
    attemptCounter += 1
    const activeRun = authPending() ? runId() : null
    runId.set(null)
    activeMethodType.set(null)
    clearPendingInput()
    if (activeRun) {
      cancelRunQuietly(activeRun)
    }
  }

  const writeTerminal = (data: string) => {
    if (!data) return
    if (terminalRef) {
      terminalRef.write(data)
    } else {
      pendingTerminalOutput += data
    }
  }

  const notifySucceeded = () => {
    if (!userStartedAuth || runState() !== 'succeeded' || emittedSuccess) return
    emittedSuccess = true
    props.onSucceeded()
  }

  try {
    const client = createAcpAuthClient()
    const offOut = client.onOutput((payload) => {
      if (payload.challengeId !== props.challenge.id) return
      if (runId() && payload.runId !== runId()) return
      if (!runId()) runId.set(payload.runId)
      writeTerminal(payload.data)
    })
    const offState = client.onStateChanged((payload) => {
      if (payload.challengeId !== props.challenge.id) return
      if (runId() && payload.runId && payload.runId !== runId()) return
      if (payload.version < latestVersion) return
      if (payload.version === latestVersion && payload.state === runState()) return
      latestVersion = payload.version
      if (payload.runId) runId.set(payload.runId)
      runState.set(payload.state)
      errorMsg.set(payload.error ?? null)
      notifySucceeded()
    })
    cleanup(() => {
      invalidateAttempt()
      offOut()
      offState()
      terminalRef = null
    })
  } catch {
    cleanup(() => {
      invalidateAttempt()
      terminalRef = null
    })
  }

  const startAuthentication = async () => {
    const method = selectedMethod()
    if (!method || method.type === 'unsupported' || coreStatus().state !== 'ready') return
    const attempt = ++attemptCounter
    const versionAtStart = latestVersion
    userStartedAuth = true
    emittedSuccess = false
    runId.set(null)
    activeMethodType.set(method.type)
    errorMsg.set(null)
    pendingTerminalOutput = ''
    if (method.type === 'terminal') {
      terminalRef?.reset()
    }
    runState.set('running')
    try {
      const res = await createAcpAuthClient().start(props.challenge.id, method.id)
      if (attempt !== attemptCounter) {
        if (res.runId) cancelRunQuietly(res.runId)
        return
      }
      if (res.version < latestVersion) return
      if (res.version === latestVersion && res.state === runState()) return
      latestVersion = res.version
      runState.set(res.state)
      runId.set(res.runId ?? null)
      errorMsg.set(res.error ?? null)
      notifySucceeded()
    } catch (error) {
      if (attempt !== attemptCounter || latestVersion !== versionAtStart) return
      runState.set('failed')
      errorMsg.set(error instanceof Error ? error.message : String(error))
    }
  }

  const cancelAuthentication = async () => {
    const active = runId()
    if (!active || coreStatus().state !== 'ready') return
    try {
      await createAcpAuthClient().cancel(active)
    } catch (error) {
      errorMsg.set(error instanceof Error ? error.message : String(error))
    }
  }

  const handleTerminalData = (data: string) => {
    const active = runId()
    if (!active || !data || coreStatus().state !== 'ready') return
    pendingInputBuf += data
    if (inputTimer) return
    inputTimer = setTimeout(() => {
      inputTimer = null
      const chunkSource = pendingInputBuf
      pendingInputBuf = ''
      const currentRun = runId()
      if (!currentRun || !chunkSource) return
      const client = createAcpAuthClient()
      for (let offset = 0; offset < chunkSource.length; offset += 16_384) {
        void client
          .sendInput(currentRun, chunkSource.slice(offset, offset + 16_384))
          .catch(() => {})
      }
    }, 8)
  }

  const handleClose = () => {
    invalidateAttempt()
    props.onClose()
  }

  const startButtonLabel = () =>
    selectedMethod()?.type === 'terminal'
      ? tr('settings.acp.auth.openTerminal')
      : tr('settings.mcp.authenticate')

  return (
    <Dialog
      open
      width={700}
      testID="acp-auth-dialog"
      title={tr('settings.acp.auth.title', { name: props.challenge.agentName })}
      description={tr('settings.acp.auth.description')}
      onClose={handleClose}
      footer={
        <>
          <If when={authPending() && Boolean(runId())}>
            <Button
              testID="acp-auth-cancel-btn"
              variant="outline"
              label={tr('settings.acp.auth.cancelSignIn')}
              onPress={() => void cancelAuthentication()}
            />
          </If>
          <If when={!authPending() || !runId()}>
            <Button
              testID="acp-auth-close-btn"
              variant="outline"
              label={tr('common.close')}
              onPress={handleClose}
            />
          </If>
          <If when={showStartAction()}>
            <Button
              testID="acp-auth-start-btn"
              variant="primary"
              label={startButtonLabel()}
              disabled={!selectedMethod() || selectedMethod()?.type === 'unsupported'}
              onPress={() => void startAuthentication()}
            />
          </If>
        </>
      }
    >
      <View class="gap-3">
        <If when={props.challenge.methods.length === 0 && initialStatus !== 'ready'}>
          <View class="rounded-lg border border-border bg-muted/30 p-3">
            <Text class="text-xs text-muted-foreground">
              {props.challenge.message || tr('settings.acp.auth.noMethods')}
            </Text>
          </View>
        </If>

        <If when={props.challenge.methods.length > 0 && Boolean(props.challenge.message)}>
          <View class="rounded-lg border border-border bg-muted/30 p-3">
            <Text class="text-xs text-muted-foreground">{props.challenge.message}</Text>
          </View>
        </If>

        <If when={props.challenge.methods.length > 0}>
          <RadioGroup
            value={selectedMethodId()}
            accessibilityLabel={tr('settings.acp.auth.title', { name: props.challenge.agentName })}
            options={props.challenge.methods.map((method) => ({
              value: method.id,
              label: method.name,
              description: [
                method.description,
                method.type === 'unsupported' ? tr('settings.acp.auth.unsupported') : ''
              ]
                .filter(Boolean)
                .join(' · '),
              disabled: authPending() || method.type === 'unsupported'
            }))}
            onChange={(val) => {
              if (!authPending()) selectedMethodId.set(val)
            }}
          />
        </If>

        <If when={showTerminalView()}>
          <View class="rounded-lg border border-border bg-background overflow-hidden">
            <View class="px-3 py-1.5 border-b border-border bg-muted/40">
              <Text class="text-xs text-muted-foreground">
                {tr('settings.acp.auth.terminalHint')}
              </Text>
            </View>
            <View style={{ height: 280 }}>
              <Terminal
                testID="acp-auth-terminal"
                scrollback={1000}
                cursorBlink
                accessibilityLabel={tr('settings.acp.auth.terminalLabel')}
                class="flex-1 bg-background p-2"
                ref={(ref) => {
                  terminalRef = ref
                  if (ref) {
                    if (pendingTerminalOutput) {
                      const buffered = pendingTerminalOutput
                      pendingTerminalOutput = ''
                      ref.write(buffered)
                    }
                    ref.focus()
                  }
                }}
                onData={(ev) => handleTerminalData(ev.data)}
              />
            </View>
          </View>
        </If>

        <View class="flex-row items-center justify-between gap-2">
          <Badge
            label={tr(`settings.acp.auth.status.${runState()}`)}
            variant={
              runState() === 'succeeded'
                ? 'success'
                : runState() === 'failed'
                  ? 'destructive'
                  : authPending()
                    ? 'info'
                    : 'outline'
            }
          />
          <If when={authPending()}>
            <Spinner size={14} color={token('muted-foreground')} />
          </If>
        </View>

        <If when={Boolean(errorMsg())}>
          <InlineError message={errorMsg()!} />
        </If>
      </View>
    </Dialog>
  )
}

/**
 * Dedicated ACP Agent settings page matching `AcpSettings.vue`:
 * global ACP switch, searchable registry & manual ACP agent list, shared MCP authorization,
 * full manual agent CRUD (line-delimited args preserving spaces), interactive ACP auth, and live sync.
 */
export function AcpAndAgentsPage() {
  const acpEnabled = signal(true)
  const agents = signal<AcpAgentItem[]>([])
  const searchQuery = signal('')
  const filterTab = signal<'enabled' | 'all'>('enabled')
  const selectedAgentId = signal<string | null>(null)
  const envDraft = signal('')
  const busy = signal(false)

  // E04: Manual ACP agent Add/Edit dialog state
  const manualDialogOpen = signal(false)
  const editingManualId = signal<string | null>(null)
  const manualName = signal('')
  const manualCommand = signal('')
  const manualArgsText = signal('')
  const manualEnvText = signal('')
  const manualEnabled = signal(true)
  const manualFormError = signal<string | null>(null)

  // E03: Real ACP auth inspect/challenge dialog
  const authInspectingId = signal<string | null>(null)
  const activeAuthChallenge = signal<InspectAcpAuthChallenge | null>(null)

  // E05: Manual agent delete / registry agent uninstall dialog with session transfer check
  const pendingDeleteAgent = signal<AcpAgentItem | null>(null)
  const deleteImpact = signal<AgentTransferImpact | null>(null)
  const deleteLoading = signal(false)
  const deleteBusy = signal(false)
  const deleteError = signal<string | null>(null)
  const transferTargets = signal<Array<{ id: string; name: string }>>([])
  const selectedTransferTargetId = signal<string>('deepchat')

  // E06: ACP Shared MCP Authorization state
  const sharedMcpOpen = signal(false)
  const sharedMcpLoading = signal(false)
  const sharedMcpSaving = signal(false)
  const sharedMcpError = signal<string | null>(null)
  const selectableMcpServers = signal<SelectableMcpServer[]>([])
  const sharedMcpSaved = signal<string[]>([])
  const sharedMcpDraft = signal<string[]>([])

  let hydratedCoreReady = false

  const selectedAgent = () => agents().find((a) => a.id === selectedAgentId()) ?? null
  const isSharedMcpDirty = () => !sameStringSet(sharedMcpSaved(), sharedMcpDraft())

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

  const loadSharedMcp = async () => {
    if (coreStatus().state !== 'ready') return
    sharedMcpLoading.set(true)
    sharedMcpError.set(null)
    try {
      const cfg = createConfigClient()
      const [serverMap, currentSelections] = await Promise.all([
        cfg.getMcpServers(),
        cfg.getAcpSharedMcpSelections()
      ])
      const visible: SelectableMcpServer[] = Object.entries(serverMap ?? {})
        .filter(([, rawConf]) => {
          if (!rawConf || typeof rawConf !== 'object') return false
          const conf = rawConf as Record<string, unknown>
          if (conf.type === 'inmemory') return false
          if (conf.ownerPluginId || conf.source === 'plugin') return false
          return true
        })
        .map(([name, rawConf]) => {
          const conf = rawConf as Record<string, unknown>
          return {
            name,
            type: typeof conf.type === 'string' && conf.type ? conf.type : 'stdio',
            description: typeof conf.descriptions === 'string' ? conf.descriptions : ''
          }
        })
        .sort((a, b) => a.name.localeCompare(b.name))

      const visibleNames = new Set(visible.map((s) => s.name))
      const filteredSelections = Array.isArray(currentSelections)
        ? currentSelections.filter((name) => visibleNames.has(name))
        : []

      selectableMcpServers.set(visible)
      sharedMcpSaved.set(filteredSelections)
      sharedMcpDraft.set([...filteredSelections])
      markSettingsDirty(false)
    } catch (error) {
      sharedMcpError.set(error instanceof Error ? error.message : tr('common.error.requestFailed'))
    } finally {
      sharedMcpLoading.set(false)
    }
  }

  const refresh = async () => {
    if (coreStatus().state !== 'ready') return
    try {
      const cfg = createConfigClient()
      const [enabled, registryList, manualList, sharedList] = await Promise.all([
        cfg.getAcpEnabled().catch(() => true),
        cfg.listAcpRegistryAgents().catch(() => []),
        cfg.listManualAcpAgents().catch(() => []),
        cfg.getAcpSharedMcpSelections().catch(() => [] as string[])
      ])
      acpEnabled.set(enabled)
      if (!sharedMcpOpen()) {
        sharedMcpSaved.set(Array.isArray(sharedList) ? sharedList : [])
        sharedMcpDraft.set(Array.isArray(sharedList) ? [...sharedList] : [])
      }

      const items: AcpAgentItem[] = [
        ...registryList.map((a) => {
          const raw = a as unknown as Record<string, unknown>
          const installState = raw.installState as { status?: string } | undefined
          const status = installState?.status ?? 'not_installed'
          const envOverride = raw.envOverride as Record<string, string> | undefined
          const cmd = typeof raw.command === 'string' ? raw.command : a.id
          return {
            id: a.id,
            name: a.name || a.id,
            version: typeof raw.version === 'string' ? raw.version : '',
            description: typeof raw.description === 'string' ? raw.description : '',
            enabled: Boolean(a.enabled),
            installed: status === 'installed',
            installStatus: status,
            source: 'registry' as const,
            rawCommand: cmd,
            args: [],
            commandPreview: cmd,
            envText: formatEnvMap(envOverride)
          }
        }),
        ...manualList.map((m) => {
          const args = Array.isArray(m.args) ? [...m.args] : []
          return {
            id: m.id,
            name: m.name || m.id,
            version: 'manual',
            description: m.command,
            enabled: m.enabled !== false,
            installed: true,
            installStatus: 'installed',
            source: 'manual' as const,
            rawCommand: m.command,
            args,
            commandPreview: [m.command, ...args].filter(Boolean).join(' '),
            envText: formatEnvMap(m.env)
          }
        })
      ]
      agents.set(items)

      // Keep selected agent's env draft in sync if not editing
      const currentSelected = items.find((a) => a.id === selectedAgentId())
      if (selectedAgentId() && !currentSelected) {
        selectedAgentId.set(null)
      }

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
    const ready = coreStatus().state === 'ready'
    if (ready && !hydratedCoreReady) {
      hydratedCoreReady = true
      queueMicrotask(() => void refresh())
    } else if (!ready) {
      hydratedCoreReady = false
    }
  })

  try {
    const configClient = createConfigClient()
    if (typeof configClient.onAgentsChanged === 'function') {
      const offAgents = configClient.onAgentsChanged(() => {
        if (coreStatus().state === 'ready') {
          void refresh()
        }
      })
      cleanup(offAgents)
    }
  } catch {
    // standalone preview/test mode
  }

  const openDetail = (agent: AcpAgentItem) => {
    sharedMcpOpen.set(false)
    selectedAgentId.set(agent.id)
    envDraft.set(agent.envText)
    markSettingsDirty(false)
  }

  const openSharedMcp = () => {
    selectedAgentId.set(null)
    sharedMcpOpen.set(true)
    void loadSharedMcp()
  }

  const handleCancelSharedMcp = () => {
    sharedMcpDraft.set([...sharedMcpSaved()])
    markSettingsDirty(false)
    sharedMcpOpen.set(false)
  }

  const handleSaveSharedMcp = async () => {
    if (sharedMcpSaving() || coreStatus().state !== 'ready') return
    sharedMcpSaving.set(true)
    sharedMcpError.set(null)
    try {
      const cfg = createConfigClient()
      await cfg.setAcpSharedMcpSelections([...sharedMcpDraft()])
      // Re-read persisted selections to verify round-trip
      const reloaded = await cfg.getAcpSharedMcpSelections()
      const visibleNames = new Set(selectableMcpServers().map((s) => s.name))
      const verified = Array.isArray(reloaded)
        ? reloaded.filter((name) => visibleNames.has(name))
        : []
      sharedMcpSaved.set(verified)
      sharedMcpDraft.set([...verified])
      markSettingsDirty(false)
      pushToast({ title: tr('common.saved'), tone: 'success', durationMs: 1800 })
    } catch (error) {
      sharedMcpError.set(
        error instanceof Error ? error.message : tr('common.error.operationFailed')
      )
      pushToast({
        title: tr('common.error.operationFailed'),
        description: error instanceof Error ? error.message : String(error),
        tone: 'error'
      })
    } finally {
      sharedMcpSaving.set(false)
    }
  }

  const handleToggleGlobalAcp = async (enabled: boolean) => {
    acpEnabled.set(enabled)
    if (coreStatus().state === 'ready') {
      try {
        await createConfigClient().setAcpEnabled(enabled)
        await refresh()
        void refreshAgents()
        void loadProjectsAndAgents()
      } catch (error) {
        acpEnabled.set(!enabled)
        pushToast({
          title: tr('common.error.operationFailed'),
          description: error instanceof Error ? error.message : String(error),
          tone: 'error'
        })
      }
    }
  }

  const handleToggleAgent = async (agent: AcpAgentItem, nextEnabled: boolean) => {
    agents.update((list) =>
      list.map((a) => (a.id === agent.id ? { ...a, enabled: nextEnabled } : a))
    )
    if (coreStatus().state === 'ready') {
      try {
        const cfg = createConfigClient()
        if (agent.source === 'manual') {
          const updated = await cfg.updateManualAcpAgent(agent.id, { enabled: nextEnabled })
          if (!updated) {
            throw new Error(`ACP agent "${agent.id}" no longer exists`)
          }
        } else {
          await cfg.setAcpAgentEnabled(agent.id, nextEnabled)
        }
        void refreshAgents()
        void loadProjectsAndAgents()
      } catch (error) {
        agents.update((list) =>
          list.map((a) => (a.id === agent.id ? { ...a, enabled: !nextEnabled } : a))
        )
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
        const cfg = createConfigClient()
        if (agent.source === 'manual') {
          await cfg.updateManualAcpAgent(agent.id, { env: parsed })
        } else {
          await cfg.setAcpAgentEnvOverride(agent.id, parsed)
        }
        void refreshAgents()
        void loadProjectsAndAgents()
      }
      const normalizedText = formatEnvMap(parsed)
      envDraft.set(normalizedText)
      agents.update((list) =>
        list.map((a) => (a.id === agent.id ? { ...a, envText: normalizedText } : a))
      )
      markSettingsDirty(false)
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
        void refreshAgents()
        void loadProjectsAndAgents()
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

  const handleInspectAuth = async (agent: AcpAgentItem) => {
    if (authInspectingId() || coreStatus().state !== 'ready') return
    authInspectingId.set(agent.id)
    try {
      const result = (await createAcpAuthClient().inspect(agent.id)) as {
        challenge: InspectAcpAuthChallenge
        status?: 'ready' | 'auth_required' | 'unsupported'
      }
      const challengeStatus = result.status ?? result.challenge.status
      activeAuthChallenge.set({
        ...result.challenge,
        ...(challengeStatus ? { status: challengeStatus } : {})
      })
    } catch (error) {
      pushToast({
        title: tr('common.error.operationFailed'),
        description: error instanceof Error ? error.message : tr('common.error.requestFailed'),
        tone: 'error'
      })
    } finally {
      authInspectingId.set(null)
    }
  }

  const openAddManualDialog = () => {
    editingManualId.set(null)
    manualName.set('')
    manualCommand.set('')
    manualArgsText.set('')
    manualEnvText.set('')
    manualEnabled.set(true)
    manualFormError.set(null)
    manualDialogOpen.set(true)
  }

  const openEditManualDialog = (agent: AcpAgentItem) => {
    editingManualId.set(agent.id)
    manualName.set(agent.name)
    manualCommand.set(agent.rawCommand)
    manualArgsText.set(agent.args.join('\n'))
    manualEnvText.set(agent.envText)
    manualEnabled.set(agent.enabled)
    manualFormError.set(null)
    manualDialogOpen.set(true)
  }

  const handleSaveManual = async () => {
    const name = manualName().trim()
    const command = manualCommand().trim()
    if (!name || !command) {
      manualFormError.set(tr('settings.acp.missingFieldsTitle'))
      return
    }
    const args = parseManualArgsText(manualArgsText())
    const env = parseEnvText(manualEnvText())
    const payload = {
      name,
      command,
      args: args.length > 0 ? args : [],
      env,
      enabled: manualEnabled()
    }

    busy.set(true)
    manualFormError.set(null)
    try {
      if (coreStatus().state === 'ready') {
        const cfg = createConfigClient()
        const targetId = editingManualId()
        if (targetId) {
          const updated = await cfg.updateManualAcpAgent(targetId, payload)
          if (!updated) {
            throw new Error(`ACP agent "${targetId}" no longer exists`)
          }
        } else {
          await cfg.addManualAcpAgent(payload)
        }
        await refresh()
        if (targetId && selectedAgentId() === targetId) {
          envDraft.set(formatEnvMap(env))
        }
        void refreshAgents()
        void loadProjectsAndAgents()
      }
      manualDialogOpen.set(false)
      editingManualId.set(null)
      pushToast({ title: tr('settings.acp.saveSuccess'), tone: 'success', durationMs: 1800 })
    } catch (error) {
      manualFormError.set(error instanceof Error ? error.message : tr('settings.acp.saveFailed'))
    } finally {
      busy.set(false)
    }
  }

  const openDeleteConfirm = async (agent: AcpAgentItem) => {
    pendingDeleteAgent.set(agent)
    deleteImpact.set(null)
    deleteError.set(null)
    if (coreStatus().state !== 'ready') return
    deleteLoading.set(true)
    try {
      const [impact, allAgents] = await Promise.all([
        createSessionClient().getAgentTransferImpact(agent.id),
        createConfigClient().listAgents({ agentType: 'deepchat' })
      ])
      if (pendingDeleteAgent()?.id !== agent.id) return
      deleteImpact.set(impact)
      const targets = allAgents
        .filter((a) => (a.agentType ?? a.type) === 'deepchat')
        .map((a) => ({ id: a.id, name: a.name || a.id }))
      transferTargets.set(targets)
      selectedTransferTargetId.set(targets[0]?.id ?? 'deepchat')
    } catch (error) {
      if (pendingDeleteAgent()?.id !== agent.id) return
      deleteError.set(error instanceof Error ? error.message : tr('common.error.requestFailed'))
    } finally {
      deleteLoading.set(false)
    }
  }

  const executeDeleteAgent = async (mode: 'direct' | 'move' | 'delete-sessions') => {
    const agent = pendingDeleteAgent()
    if (!agent || deleteBusy()) return
    deleteBusy.set(true)
    deleteError.set(null)
    try {
      if (coreStatus().state === 'ready') {
        const sessionClient = createSessionClient()
        const cfg = createConfigClient()
        if (mode === 'move') {
          await sessionClient.moveAgentSessions(agent.id, selectedTransferTargetId())
        } else if (mode === 'delete-sessions') {
          await sessionClient.deleteAgentSessions(agent.id)
        }
        if (agent.source === 'manual') {
          const removed = await cfg.removeManualAcpAgent(agent.id)
          if (!removed) {
            throw new Error(tr('dialog.agentTransfer.agentDeleteBlocked'))
          }
        } else {
          await cfg.uninstallAcpRegistryAgent(agent.id)
        }
        if (selectedAgentId() === agent.id) {
          selectedAgentId.set(null)
        }
        await refresh()
        void refreshAgents()
        void loadProjectsAndAgents()
      }
      pendingDeleteAgent.set(null)
      pushToast({ title: tr('common.saved'), tone: 'success', durationMs: 1800 })
    } catch (error) {
      deleteError.set(error instanceof Error ? error.message : tr('common.error.operationFailed'))
    } finally {
      deleteBusy.set(false)
    }
  }

  const pageTitle = () =>
    selectedAgent()?.name ??
    (sharedMcpOpen() ? tr('settings.acp.sharedMcpTitle') : tr('routes.settings-acp'))

  const pageDescription = () =>
    selectedAgent()?.description ||
    (sharedMcpOpen()
      ? tr('settings.acp.sharedMcpDescription')
      : tr('settings.acp.enabledDescription'))

  const totalImpactSessions = () => deleteImpact()?.totalSessions ?? 0

  return (
    <SettingsPageShell
      title={pageTitle()}
      description={pageDescription()}
      action={
        <View class="flex-row items-center gap-2">
          <If when={Boolean(selectedAgent()) || sharedMcpOpen()}>
            <Button
              testID="acp-detail-back"
              variant="outline"
              size="sm"
              icon="arrow-left"
              label={tr('common.back')}
              onPress={() => {
                if (sharedMcpOpen()) {
                  handleCancelSharedMcp()
                } else {
                  selectedAgentId.set(null)
                  markSettingsDirty(false)
                }
              }}
            />
          </If>
          <If when={!selectedAgent() && !sharedMcpOpen()}>
            <Button
              variant="outline"
              size="sm"
              icon="refresh-cw"
              label={tr('settings.acp.registryRefresh')}
              onPress={() => {
                if (coreStatus().state === 'ready') {
                  void createConfigClient()
                    .refreshAcpRegistry(true)
                    .finally(() => {
                      void refresh()
                      void refreshAgents()
                    })
                }
              }}
            />
            <Button
              testID="acp-add-manual-btn"
              variant="primary"
              size="sm"
              icon="plus"
              label={tr('settings.acp.addCustomAgent')}
              onPress={openAddManualDialog}
            />
          </If>
        </View>
      }
    >
      <If when={sharedMcpOpen()}>
        <View testID="acp-shared-mcp-details" class="gap-4">
          <SettingsSectionCard
            title={tr('settings.acp.mcpAccessTitle')}
            description={tr('settings.acp.sharedMcpDescription')}
            action={
              <Button
                variant="outline"
                size="sm"
                icon="refresh-cw"
                label={tr('mcp.tools.refresh')}
                loading={sharedMcpLoading()}
                onPress={() => void loadSharedMcp()}
              />
            }
          >
            <If when={Boolean(sharedMcpError())}>
              <InlineError message={sharedMcpError()!} />
            </If>

            <If when={sharedMcpLoading() && selectableMcpServers().length === 0}>
              <View class="py-4 flex-row items-center gap-2">
                <Spinner size={14} color={token('muted-foreground')} />
                <Text class="text-xs text-muted-foreground">{tr('settings.acp.loading')}</Text>
              </View>
            </If>

            <If when={!sharedMcpLoading() && selectableMcpServers().length === 0}>
              <Text class="text-xs text-muted-foreground">{tr('settings.acp.mcpAccessEmpty')}</Text>
            </If>

            <If when={selectableMcpServers().length > 0}>
              <View class="gap-2">
                <Each of={selectableMcpServers()}>
                  {(server) => {
                    const checked = () => sharedMcpDraft().includes(server().name)
                    return (
                      <View class="flex-row items-center justify-between gap-3 rounded-lg border border-border bg-background px-3 py-2">
                        <Checkbox
                          testID={`acp-shared-mcp-check-${server().name}`}
                          checked={checked()}
                          disabled={sharedMcpSaving()}
                          label={server().name}
                          onChange={(on) => {
                            sharedMcpDraft.update((prev) =>
                              on
                                ? Array.from(new Set([...prev, server().name]))
                                : prev.filter((name) => name !== server().name)
                            )
                            markSettingsDirty(isSharedMcpDirty())
                          }}
                        />
                        <Badge label={server().type} variant="outline" />
                      </View>
                    )
                  }}
                </Each>
              </View>
            </If>

            <View class="flex-row items-center justify-end gap-2 pt-2 border-t border-border">
              <Button
                testID="acp-shared-mcp-cancel-btn"
                variant="outline"
                size="sm"
                label={tr('common.cancel')}
                disabled={sharedMcpSaving()}
                onPress={handleCancelSharedMcp}
              />
              <Button
                testID="acp-shared-mcp-save-btn"
                variant="primary"
                size="sm"
                icon="save"
                label={tr('common.save')}
                loading={sharedMcpSaving()}
                disabled={!isSharedMcpDirty() || coreStatus().state !== 'ready'}
                onPress={() => void handleSaveSharedMcp()}
              />
            </View>
          </SettingsSectionCard>
        </View>
      </If>

      <If when={!sharedMcpOpen() && Boolean(selectedAgent())}>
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
                    {agent.commandPreview}
                  </Text>
                </View>

                <If when={agent.source === 'manual' && agent.args.length > 0}>
                  <View class="rounded-md border border-border bg-muted/30 p-2.5 gap-1">
                    <Text class="text-xs font-medium text-muted-foreground">
                      {tr('settings.acp.args')} ({agent.args.length})
                    </Text>
                    <Each of={agent.args}>
                      {(arg) => <Text class="text-xs font-mono text-foreground">{arg()}</Text>}
                    </Each>
                  </View>
                </If>

                <View class="flex-row items-center flex-wrap gap-2 pt-1">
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
                  <If when={agent.source === 'manual'}>
                    <Button
                      testID="acp-manual-edit-btn"
                      variant="outline"
                      size="sm"
                      icon="pencil"
                      label={tr('common.edit')}
                      disabled={busy()}
                      onPress={() => openEditManualDialog(agent)}
                    />
                  </If>
                  <Button
                    testID="acp-check-signin-btn"
                    variant="outline"
                    size="sm"
                    icon="terminal"
                    label={tr('settings.acp.auth.checkSignIn')}
                    loading={authInspectingId() === agent.id}
                    disabled={Boolean(authInspectingId()) || coreStatus().state !== 'ready'}
                    onPress={() => void handleInspectAuth(agent)}
                  />
                  <If when={agent.source === 'manual' || agent.installed}>
                    <Button
                      testID="acp-manual-delete-btn"
                      variant="destructive"
                      size="sm"
                      icon="trash-2"
                      label={
                        agent.source === 'manual'
                          ? tr('common.delete')
                          : tr('settings.acp.registryUninstallAction')
                      }
                      disabled={busy()}
                      onPress={() => void openDeleteConfirm(agent)}
                    />
                  </If>
                </View>
              </SettingsSectionCard>

              <SettingsSectionCard title={tr('settings.acp.envOverrideTitle')}>
                <TextArea
                  value={envDraft()}
                  placeholder={tr('settings.acp.envOverridePlaceholder')}
                  minHeight={96}
                  onChange={(v) => {
                    envDraft.set(v)
                    markSettingsDirty(true)
                  }}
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
                    onPress={() => {
                      envDraft.set('')
                      markSettingsDirty(true)
                    }}
                  />
                </View>
              </SettingsSectionCard>
            </View>
          )
        }}
      </If>

      <If when={!sharedMcpOpen() && !selectedAgent()}>
        <View class="gap-4">
          <SettingsSectionCard title={tr('settings.acp.enabledTitle')}>
            <SettingsFieldRow
              label={tr('settings.acp.enabledTitle')}
              description={tr('settings.acp.enabledDescription')}
              control={
                <Switch checked={acpEnabled()} onChange={(v) => void handleToggleGlobalAcp(v)} />
              }
            />
            <If when={acpEnabled()}>
              <View class="pt-2 border-t border-border flex-row items-center justify-between gap-3">
                <View class="flex-1 min-w-0 gap-0.5">
                  <Text class="text-sm font-medium text-foreground">
                    {tr('settings.acp.sharedMcpTitle')}
                  </Text>
                  <Text class="text-xs text-muted-foreground">
                    {tr('settings.acp.sharedMcpDescription')}
                  </Text>
                </View>
                <Button
                  testID="acp-shared-mcp-settings"
                  variant="outline"
                  size="sm"
                  icon="server"
                  label={`${tr('settings.acp.sharedMcpTitle')} (${sharedMcpSaved().length})`}
                  onPress={openSharedMcp}
                />
              </View>
            </If>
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
                            <Badge
                              label={item().source === 'manual' ? 'Manual ACP' : 'ACP'}
                              variant="info"
                            />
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
        open={manualDialogOpen()}
        width={540}
        testID="acp-manual-dialog"
        title={
          editingManualId()
            ? tr('settings.acp.profileDialog.editCustomTitle')
            : tr('settings.acp.profileDialog.addCustomTitle')
        }
        description={tr('settings.acp.profileDialog.customHint')}
        onClose={() => {
          if (!busy()) manualDialogOpen.set(false)
        }}
        footer={
          <>
            <Button
              variant="outline"
              label={tr('common.cancel')}
              disabled={busy()}
              onPress={() => manualDialogOpen.set(false)}
            />
            <Button
              testID="acp-manual-save-btn"
              variant="primary"
              label={tr('common.save')}
              loading={busy()}
              onPress={() => void handleSaveManual()}
            />
          </>
        }
      >
        <View class="gap-3">
          <Input
            testID="acp-manual-name-input"
            label={tr('settings.acp.profileDialog.agentName')}
            value={manualName()}
            placeholder={tr('settings.acp.profileDialog.agentNamePlaceholder')}
            onChange={(v) => {
              manualName.set(v)
              manualFormError.set(null)
            }}
          />
          <Input
            testID="acp-manual-command-input"
            label={tr('settings.acp.command')}
            value={manualCommand()}
            placeholder={tr('settings.acp.commandPlaceholder')}
            onChange={(v) => {
              manualCommand.set(v)
              manualFormError.set(null)
            }}
          />
          <TextArea
            testID="acp-manual-args-input"
            label={tr('settings.acp.args')}
            value={manualArgsText()}
            placeholder={tr('settings.mcp.serverForm.argsPlaceholder')}
            minHeight={88}
            onChange={(v) => manualArgsText.set(v)}
          />
          <TextArea
            testID="acp-manual-env-input"
            label={tr('settings.acp.env')}
            value={manualEnvText()}
            placeholder={tr('settings.acp.envOverridePlaceholder')}
            minHeight={88}
            onChange={(v) => manualEnvText.set(v)}
          />
          <SettingsFieldRow
            label={tr('common.enabled')}
            control={<Switch checked={manualEnabled()} onChange={(v) => manualEnabled.set(v)} />}
          />
          <If when={Boolean(manualFormError())}>
            <InlineError message={manualFormError()!} />
          </If>
        </View>
      </Dialog>

      <If when={activeAuthChallenge()}>
        {(challenge) => (
          <AcpAuthModal
            challenge={challenge()}
            onClose={() => activeAuthChallenge.set(null)}
            onSucceeded={() => {
              const authenticatedAgentId = challenge().agentId
              activeAuthChallenge.set(null)
              clearAcpAuthChallengeForAgent(authenticatedAgentId)
              void refresh()
              void refreshAgents()
              void loadProjectsAndAgents()
              const currentSid = activeSessionId()
              const currentSess = activeSession()
              if (currentSid && currentSess?.agentId === authenticatedAgentId) {
                void ensureAcpComposerState({
                  agentId: authenticatedAgentId,
                  projectDir: currentSess.projectDir ?? null,
                  sessionId: currentSid
                })
              } else if (!currentSid && selectedComposerAgent().id === authenticatedAgentId) {
                void ensureAcpComposerState({
                  agentId: authenticatedAgentId,
                  projectDir:
                    selectedProjectPath() ||
                    defaultChatWorkspacePath() ||
                    defaultProjectPath() ||
                    null,
                  sessionId: null
                })
              }
              pushToast({
                title: tr('settings.acp.auth.status.succeeded'),
                tone: 'success',
                durationMs: 2200
              })
            }}
          />
        )}
      </If>

      <If when={pendingDeleteAgent()}>
        {(agent) => (
          <Dialog
            open
            width={480}
            testID="acp-delete-confirm-dialog"
            title={
              agent().source === 'manual'
                ? `${tr('common.delete')} · ${agent().name}`
                : `${tr('settings.acp.registryUninstallAction')} · ${agent().name}`
            }
            description={
              totalImpactSessions() > 0
                ? `${agent().name} has ${totalImpactSessions()} existing conversation(s). Move them to another agent or delete them together.`
                : `Remove "${agent().name}" from ACP settings?`
            }
            onClose={() => {
              if (!deleteBusy()) pendingDeleteAgent.set(null)
            }}
            footer={
              <View class="flex-row items-center gap-2 flex-wrap">
                <Button
                  testID="acp-delete-cancel-btn"
                  variant="outline"
                  label={tr('common.cancel')}
                  disabled={deleteBusy()}
                  onPress={() => pendingDeleteAgent.set(null)}
                />
                <If
                  when={
                    !deleteLoading() && totalImpactSessions() > 0 && transferTargets().length > 0
                  }
                >
                  <Button
                    testID="acp-delete-move-btn"
                    variant="secondary"
                    label={tr('thread.actions.moveConversation')}
                    loading={deleteBusy()}
                    onPress={() => void executeDeleteAgent('move')}
                  />
                </If>
                <Button
                  testID="acp-delete-confirm-btn"
                  variant="destructive"
                  label={
                    agent().source === 'manual'
                      ? tr('common.delete')
                      : tr('settings.acp.registryUninstallAction')
                  }
                  loading={deleteBusy()}
                  disabled={deleteLoading()}
                  onPress={() =>
                    void executeDeleteAgent(
                      totalImpactSessions() > 0 ? 'delete-sessions' : 'direct'
                    )
                  }
                />
              </View>
            }
          >
            <View class="gap-3">
              <If when={deleteLoading()}>
                <View class="flex-row items-center gap-2">
                  <Spinner size={14} color={token('muted-foreground')} />
                  <Text class="text-xs text-muted-foreground">{tr('common.loading')}</Text>
                </View>
              </If>
              <If
                when={!deleteLoading() && totalImpactSessions() > 0 && transferTargets().length > 0}
              >
                <Select
                  label={tr('dialog.agentTransfer.selectTarget')}
                  value={selectedTransferTargetId()}
                  items={transferTargets().map((t) => ({ value: t.id, title: t.name }))}
                  onChange={(val) => {
                    if (val) selectedTransferTargetId.set(val)
                  }}
                />
              </If>
              <If when={Boolean(deleteError())}>
                <InlineError message={deleteError()!} />
              </If>
            </View>
          </Dialog>
        )}
      </If>
    </SettingsPageShell>
  )
}
