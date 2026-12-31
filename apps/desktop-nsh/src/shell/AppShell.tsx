import { cleanup, effect, reduceMotion, signal, Text, token, View, type ViewRef } from 'nsh'
import { ResizablePanel, ResizablePanelGroup } from 'nsh/base'
import { Window } from 'nsh/desktop'
import type { HistorySearchHit } from '@shared/contracts/routes/sessions.routes'
import {
  bootstrapNshCore,
  coreStatus,
  createBrowserClient,
  createSessionClient,
  installNshApiBridge,
  offlinePreviewMode,
  onHostRequest
} from '../api'
import {
  hydrateAppearanceFromCore,
  hydrateNativeMaterialPreference,
  nativeFloatingCanvasStyle,
  nativeMaterialEnabled,
  nativeWindowShellMacos,
  nativeWindowShellStyle,
  openSettingsSection,
  settingsWindowOpen,
  traceDebugEnabled,
  unlockWindowOpen
} from '../stores/app'
import { loadSessionMessages, subscribeChatStreamEvents } from '../stores/chatStreamStore'
import { loadModelCatalog, onboardingRequired } from '../stores/modelCatalogStore'
import { loadProjectsAndAgents } from '../stores/projectStore'
import {
  activeSessionId,
  flushPersistedNewThreadDrafts,
  hydrateComposerDrafts,
  hydrateSidebarGroupMode,
  loadSessions,
  selectSession,
  sessions,
  startNewThread
} from '../stores/sessionStore'
import {
  cliApprovalSlot,
  commandPaletteOpen,
  freefallGuideSlot,
  mcpOverlaysSlot,
  openSidePanel,
  pluginsHubOpen,
  pluginsHubSlot,
  registerSidebarAnimator,
  settingsWindowSlot,
  sidebarOpen,
  sidePanelOpen,
  sidePanelSlot,
  sidePanelWidth,
  startupUpdateCheckSlot,
  tapeInspectorOpen,
  tapeInspectorSlot,
  toggleSidebar,
  toggleSidePanel,
  toolchainMissingBannerSlot,
  traceDialogSlot
} from '../stores/uiLayoutStore'
import {
  Button,
  CommandPalette,
  Dialog,
  dismissToastsForWindow,
  Icon,
  registerToastWindowOpenState,
  setActiveToastWindow,
  ToastViewport,
  tr,
  type CommandItem
} from '../ui'
import { ChatView } from '../features/chat/ChatView'
import { NewThreadView } from '../features/chat/NewThreadView'
import { WelcomeView } from '../features/onboarding/WelcomeView'
import {
  hasUnsavedSettingsChanges,
  requestCloseSettingsWindow
} from '../features/settings/SettingsWindow'
import { MessageMemoryImpactDialog } from '../features/settings/components/MessageMemoryImpactDialog'
import { Sidebar } from '../features/sidebar/Sidebar'
import { sidePanelFullscreen } from '../features/sidepanel/ChatSidePanel'
import { DatabaseUnlockDialog, pendingUnlockRequest } from './DatabaseUnlockDialog'
import { DeepLinkConfirmationDialog, handleIncomingDeepLink } from './DeepLinkHandler'
import { installDesktopIntegration } from './DesktopIntegration'
import { disposeAppShortcuts, loadAndApplyShortcuts } from './shortcutManager'
import { TitleBar } from './TitleBar'

export interface AppShellProps {
  autoConnectDesktop?: boolean
  autoStartCore?: boolean
}

function hydrateAllFromCore(): void {
  void hydrateAppearanceFromCore()
  void hydrateSidebarGroupMode()
  void hydrateComposerDrafts()
  void loadSessions()
  void loadModelCatalog()
  void loadProjectsAndAgents()
  void loadAndApplyShortcuts()
  startupUpdateCheckSlot()?.()
}

export function AppShell(props: AppShellProps) {
  installNshApiBridge()
  registerToastWindowOpenState('settings', () => settingsWindowOpen())
  registerToastWindowOpenState('unlock', () => unlockWindowOpen())

  let prevSettingsOpen = settingsWindowOpen()
  effect(() => {
    const open = settingsWindowOpen()
    if (open === prevSettingsOpen) return
    prevSettingsOpen = open
    queueMicrotask(() => {
      if (open) {
        setActiveToastWindow('settings')
      } else {
        dismissToastsForWindow('settings')
        setActiveToastWindow('main')
      }
    })
  })

  let prevUnlockOpen = unlockWindowOpen()
  effect(() => {
    const open = unlockWindowOpen()
    if (open === prevUnlockOpen) return
    prevUnlockOpen = open
    queueMicrotask(() => {
      if (open) {
        setActiveToastWindow('unlock')
      } else {
        dismissToastsForWindow('unlock')
        setActiveToastWindow('main')
      }
    })
  })

  const paletteQuery = signal('')
  const paletteHistoryHits = signal<HistorySearchHit[]>([])
  const paletteSearching = signal(false)
  const coreRetrying = signal(false)
  let paletteSearchTimer: ReturnType<typeof setTimeout> | null = null
  let paletteSearchSeq = 0
  let sidebarContainerRef: ViewRef | null = null

  registerSidebarAnimator(() => {
    if (!reduceMotion()) {
      sidebarContainerRef?.animateLayout({ type: 'spring', stiffness: 360, damping: 32 })
    }
  })

  const stopStream = subscribeChatStreamEvents()
  let stopBrowserOpen = () => {}
  try {
    stopBrowserOpen = createBrowserClient().onOpenRequested((ev) => {
      if (ev.source === 'agent' && ev.sessionId && ev.sessionId === activeSessionId()) {
        openSidePanel('browser')
      }
    })
  } catch {
    // standalone offline test mode
  }
  const stopHostReq = onHostRequest((req) => {
    if (req.method === 'database.requestUnlock' || req.method === 'database.requestRecovery') {
      pendingUnlockRequest.set(req)
      unlockWindowOpen.set(true)
    }
  })
  const stopDesktop =
    props.autoConnectDesktop === false
      ? () => {}
      : installDesktopIntegration({
          onDeepLink: handleIncomingDeepLink
        })

  void hydrateNativeMaterialPreference()
  void hydrateSidebarGroupMode()
  void hydrateComposerDrafts()
  void loadAndApplyShortcuts()

  cleanup(() => {
    void flushPersistedNewThreadDrafts()
    registerSidebarAnimator(null)
    if (paletteSearchTimer) clearTimeout(paletteSearchTimer)
    disposeAppShortcuts()
    stopStream()
    stopBrowserOpen()
    stopHostReq()
    stopDesktop()
  })

  const retryCoreBootstrap = async () => {
    if (coreRetrying()) return
    coreRetrying.set(true)
    try {
      await bootstrapNshCore()
      hydrateAllFromCore()
    } catch (error) {
      console.warn('[AppShell] Headless Core retry failed:', error)
    } finally {
      coreRetrying.set(false)
    }
  }

  if (coreStatus().state === 'ready') {
    hydrateAllFromCore()
  } else if (props.autoStartCore && coreStatus().state === 'stopped') {
    void bootstrapNshCore()
      .then(() => {
        hydrateAllFromCore()
      })
      .catch((error) => {
        console.warn('[AppShell] Headless Core auto-bootstrap failed:', error)
      })
  }

  const handlePaletteQueryChange = (q: string) => {
    paletteQuery.set(q)
    if (paletteSearchTimer) {
      clearTimeout(paletteSearchTimer)
      paletteSearchTimer = null
    }
    const trimmed = q.trim()
    if (!trimmed || coreStatus().state !== 'ready') {
      paletteHistoryHits.set([])
      paletteSearching.set(false)
      return
    }
    const seq = ++paletteSearchSeq
    paletteSearching.set(true)
    paletteSearchTimer = setTimeout(() => {
      void createSessionClient()
        .searchHistory(trimmed, { limit: 40 })
        .then((hits) => {
          if (seq === paletteSearchSeq) {
            paletteHistoryHits.set(Array.isArray(hits) ? hits : [])
          }
        })
        .catch(() => {
          if (seq === paletteSearchSeq) paletteHistoryHits.set([])
        })
        .finally(() => {
          if (seq === paletteSearchSeq) paletteSearching.set(false)
        })
    }, 150)
  }

  const staticActionItems = (): CommandItem[] => [
    {
      id: 'new-chat',
      label: tr('common.newChat'),
      group: tr('chat.spotlight.kind.action'),
      shortcut: 'mod+n'
    },
    {
      id: 'toggle-sidebar',
      label: tr('chat.sidebar.collapseSidebar'),
      group: tr('chat.spotlight.kind.action'),
      shortcut: 'mod+b'
    },
    {
      id: 'toggle-workspace',
      label: tr('chat.workspace.title'),
      group: tr('chat.spotlight.kind.action'),
      shortcut: 'mod+\\'
    },
    ...(traceDebugEnabled() || offlinePreviewMode()
      ? [
          {
            id: 'open-inspector',
            label: tr('tapeInspector.title'),
            group: tr('chat.spotlight.kind.action')
          }
        ]
      : []),
    {
      id: 'open-plugins',
      label: tr('routes.plugins'),
      group: tr('chat.spotlight.kind.setting')
    },
    {
      id: 'open-settings',
      label: tr('routes.settings'),
      group: tr('chat.spotlight.kind.setting'),
      shortcut: 'mod+,'
    }
  ]

  const isRemotePaletteSearch = () =>
    paletteQuery().trim().length > 0 && coreStatus().state === 'ready'

  const commandItems = (): CommandItem[] => {
    const q = paletteQuery().trim().toLowerCase()
    const actions = staticActionItems()

    if (isRemotePaletteSearch()) {
      const seenSessionIds = new Set<string>()
      const remoteItems: CommandItem[] = []

      for (const hit of paletteHistoryHits()) {
        if (hit.kind === 'session') {
          if (seenSessionIds.has(hit.sessionId)) continue
          seenSessionIds.add(hit.sessionId)
          remoteItems.push({
            id: `session::${hit.sessionId}`,
            label: hit.title || tr('common.newChat'),
            group: tr('chat.spotlight.kind.session'),
            keywords: [q]
          })
        } else {
          const snippet = hit.snippet.replace(/\s+/g, ' ').trim().slice(0, 96)
          remoteItems.push({
            id: `session::${hit.sessionId}::${hit.messageId}`,
            label: `${hit.title || tr('common.newChat')} — ${snippet}`,
            group: tr('chat.spotlight.kind.message'),
            keywords: [q]
          })
        }
      }

      for (const s of sessions()) {
        if (seenSessionIds.has(s.id)) continue
        if (
          s.title.toLowerCase().includes(q) ||
          (s.projectDir && s.projectDir.toLowerCase().includes(q))
        ) {
          seenSessionIds.add(s.id)
          remoteItems.push({
            id: `session::${s.id}`,
            label: s.title,
            group: tr('chat.spotlight.kind.session'),
            keywords: [q]
          })
        }
      }

      const matchingActions = actions.filter((a) => a.label.toLowerCase().includes(q))
      return [...remoteItems, ...matchingActions]
    }

    return [
      ...sessions().map((s) => ({
        id: `session::${s.id}`,
        label: s.title,
        group: tr('chat.spotlight.kind.session')
      })),
      ...actions
    ]
  }

  const showCoreUnavailableBanner = () => {
    if (offlinePreviewMode()) return false
    const st = coreStatus().state
    return st === 'failed' || (st === 'stopped' && Boolean(props.autoStartCore))
  }

  const renderMainStage = () => (
    <View class="flex-1 bg-background">
      <If when={showCoreUnavailableBanner()}>
        <View
          testID="core-unavailable-banner"
          class="px-4 py-2 border-b border-destructive/30 bg-destructive/10 flex-row items-center justify-between gap-3"
        >
          <View class="flex-row items-center gap-2 flex-1 min-w-0">
            <Icon name="circle-alert" size={15} color={token('destructive')} />
            <Text class="text-xs text-foreground flex-1 truncate">
              {coreStatus().error
                ? `DeepChat Core unavailable: ${coreStatus().error}`
                : 'DeepChat Core is disconnected. Reconnect to resume chatting.'}
            </Text>
          </View>
          <Button
            testID="core-retry-btn"
            variant="outline"
            size="sm"
            icon="refresh-cw"
            label="Retry"
            loading={coreRetrying()}
            onPress={() => void retryCoreBootstrap()}
          />
        </View>
      </If>

      <If when={toolchainMissingBannerSlot()}>{(render) => render()()}</If>

      <If when={pluginsHubOpen() ? pluginsHubSlot() : null}>
        {(render) => <View class="flex-1 min-h-0 min-w-0 bg-background">{render()()}</View>}
      </If>
      <If when={!pluginsHubOpen() && onboardingRequired()}>
        <WelcomeView />
      </If>
      <If when={!pluginsHubOpen() && !onboardingRequired() && !activeSessionId()}>
        <NewThreadView />
      </If>
      <If when={!pluginsHubOpen() && !onboardingRequired() && Boolean(activeSessionId())}>
        <ChatView />
      </If>
    </View>
  )

  return (
    <>
      <Window
        id="main"
        title="DeepChat"
        defaultSize={{ width: 1200, height: 800 }}
        minSize={{ width: 880, height: 600 }}
        titleBar={{ style: 'hidden' }}
        backdrop={nativeMaterialEnabled() ? 'sidebar' : 'none'}
        transparent={nativeMaterialEnabled()}
        onFocusChange={(e) => {
          if (e.focused) setActiveToastWindow('main')
        }}
      >
        <View
          class={nativeMaterialEnabled() ? 'flex-1' : 'flex-1 bg-sidebar'}
          macos={nativeWindowShellMacos()}
          style={nativeWindowShellStyle()}
        >
          <TitleBar />
          <View class="flex-1 flex-row pb-2 pr-2">
            <View
              ref={(node) => {
                sidebarContainerRef = node
              }}
              style={{ width: sidebarOpen() ? 260 : 48 }}
            >
              <Sidebar />
            </View>

            <View
              class="flex-1 rounded-xl border border-border bg-background overflow-hidden flex-row"
              style={nativeFloatingCanvasStyle()}
            >
              <If when={!sidePanelOpen()}>{renderMainStage()}</If>

              <If when={sidePanelOpen()}>
                <ResizablePanelGroup
                  axis="horizontal"
                  class="flex-1"
                  handleClass="w-px bg-border hover:bg-primary/40"
                >
                  <ResizablePanel visible={!sidePanelFullscreen()} minSize={320}>
                    {renderMainStage()}
                  </ResizablePanel>

                  <ResizablePanel
                    size={sidePanelFullscreen() ? null : sidePanelWidth()}
                    minSize={260}
                    maxSize={sidePanelFullscreen() ? null : 680}
                  >
                    <View class="flex-1 border-l border-border bg-card">
                      <If when={sidePanelSlot()}>{(render) => render()()}</If>
                      <If when={!sidePanelSlot()}>
                        <View class="flex-1 items-center justify-center p-6">
                          <Text class="text-xs text-muted-foreground">{tr('common.loading')}</Text>
                        </View>
                      </If>
                    </View>
                  </ResizablePanel>
                </ResizablePanelGroup>
              </If>
            </View>
          </View>

          <CommandPalette
            open={commandPaletteOpen()}
            testID="global-command-palette"
            placeholder={tr('chat.spotlight.placeholder')}
            query={paletteQuery()}
            filterable={!isRemotePaletteSearch()}
            loading={paletteSearching()}
            items={commandItems()}
            onQueryChange={handlePaletteQueryChange}
            onSelect={(id) => {
              if (id === 'new-chat') startNewThread()
              else if (id === 'toggle-sidebar') toggleSidebar()
              else if (id === 'toggle-workspace') toggleSidePanel('workspace')
              else if (id === 'open-inspector') tapeInspectorOpen.update((v) => !v)
              else if (id === 'open-plugins') pluginsHubOpen.set(true)
              else if (id === 'open-settings') openSettingsSection('overview')
              else if (id.startsWith('session::')) {
                const rest = id.slice('session::'.length)
                const sid = rest.split('::')[0]
                if (sid) {
                  selectSession(sid)
                  void loadSessionMessages(sid)
                }
              }
            }}
            onClose={() => {
              commandPaletteOpen.set(false)
              handlePaletteQueryChange('')
            }}
          />

          <DeepLinkConfirmationDialog />

          <If when={tapeInspectorOpen() ? tapeInspectorSlot() : null}>
            {(render) => (
              <Dialog
                open={tapeInspectorOpen()}
                title={tr('tapeInspector.title')}
                width={920}
                onClose={() => tapeInspectorOpen.set(false)}
              >
                {render()()}
              </Dialog>
            )}
          </If>

          <If when={traceDialogSlot()}>{(render) => render()()}</If>
          <MessageMemoryImpactDialog />
          <If when={cliApprovalSlot()}>{(render) => render()()}</If>
          <If when={mcpOverlaysSlot()}>{(render) => render()()}</If>

          <ToastViewport windowId="main" />
        </View>
      </Window>

      <Window
        id="settings"
        title={tr('routes.settings')}
        open={settingsWindowOpen()}
        defaultSize={{ width: 980, height: 680 }}
        minSize={{ width: 760, height: 520 }}
        titleBar={{ style: 'hidden' }}
        backdrop={nativeMaterialEnabled() ? 'sidebar' : 'none'}
        transparent={nativeMaterialEnabled()}
        closeOnPress={!hasUnsavedSettingsChanges()}
        onClosePress={() => requestCloseSettingsWindow()}
        onFocusChange={(e) => {
          if (e.focused) setActiveToastWindow('settings')
        }}
        onOpenChange={(ev) => {
          if (!ev.open && hasUnsavedSettingsChanges()) {
            requestCloseSettingsWindow()
            return
          }
          settingsWindowOpen.set(ev.open)
        }}
      >
        <View
          class={nativeMaterialEnabled() ? 'flex-1' : 'flex-1 bg-sidebar'}
          macos={nativeWindowShellMacos()}
          style={nativeWindowShellStyle()}
        >
          <If when={settingsWindowOpen() && Boolean(settingsWindowSlot())}>
            <View class="flex-1">{settingsWindowSlot()?.()}</View>
          </If>
          <If when={!settingsWindowSlot()}>
            <View class="flex-1 items-center justify-center gap-3 p-6">
              <Text class="text-sm font-medium text-foreground">{tr('routes.settings')}</Text>
              <Button
                variant="outline"
                label={tr('common.close')}
                onPress={() => settingsWindowOpen.set(false)}
              />
            </View>
          </If>
          <ToastViewport windowId="settings" />
        </View>
      </Window>

      <Window
        id="unlock"
        title="Unlock DeepChat"
        kind="dialog"
        open={unlockWindowOpen()}
        defaultSize={{ width: 440, height: 280 }}
        onFocusChange={(e) => {
          if (e.focused) setActiveToastWindow('unlock')
        }}
        onOpenChange={(ev) => unlockWindowOpen.set(ev.open)}
      >
        <View class="flex-1">
          <DatabaseUnlockDialog />
          <ToastViewport windowId="unlock" />
        </View>
      </Window>

      <If when={freefallGuideSlot()}>{(render) => render()()}</If>
    </>
  )
}
