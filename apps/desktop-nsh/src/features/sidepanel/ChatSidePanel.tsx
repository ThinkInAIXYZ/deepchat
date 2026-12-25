import {
  cleanup,
  createAnimatedValue,
  effect,
  LayoutAnimation,
  reduceMotion,
  Scroll,
  signal,
  Text,
  View,
  type ViewRef
} from 'nsh'
import { Tooltip as BaseTooltip } from 'nsh/base'
import { activeSessionId } from '../../stores/sessionStore'
import {
  browserPanelSlot,
  sidePanelMode,
  sidePanelOpen,
  type SidePanelMode
} from '../../stores/uiLayoutStore'
import { Button, Dialog, EmptyState, Tabs, tr } from '../../ui'
import { LiveDelegationPanel } from './delegation/LiveDelegationPanel'
import { TerminalPanel } from './terminal/TerminalPanel'
import {
  discardDirtyWorkspaceTabs,
  guardDirtyTabs,
  pendingUnsavedGuard,
  saveWorkspaceTabs
} from './workspace/useWorkspaceSync'
import { WorkspacePanel } from './workspace/WorkspacePanel'

type RenderedSidePanelKind = 'workspace' | 'terminal' | 'delegation' | 'browser'

const PANEL_FADEOUT_MS = 85
const PANEL_FADEIN_MS = 115
const FULLSCREEN_MOTION_MS = 180

function normalizePanelKind(mode: SidePanelMode): RenderedSidePanelKind {
  return mode === 'preview' ? 'workspace' : mode
}

/**
 * Shared fullscreen signal for the side panel (L04).
 * Consumed by `AppShell.tsx` to expand the side panel across the main stage
 * without unmounting `ChatSidePanel` (preserving open file, scroll, and selection).
 */
export const sidePanelFullscreen = signal(false)

export function toggleSidePanelFullscreen(): void {
  if (!reduceMotion()) {
    try {
      LayoutAnimation.configureNext({
        duration: FULLSCREEN_MOTION_MS,
        update: { type: 'easeInEaseOut' }
      })
    } catch {
      // ignore in headless test environments
    }
  }
  sidePanelFullscreen.update((v) => !v)
}

export function ChatSidePanel() {
  const displayedPanel = signal<RenderedSidePanelKind>(normalizePanelKind(sidePanelMode()))
  const transitioningOut = signal(false)
  const unsavedGuardSaving = signal(false)
  const headerWidth = signal(0)

  const contentOpacity = createAnimatedValue(1)
  let panelRootRef: ViewRef | null = null
  let switchSeq = 0
  let disposed = false

  // Out-in cross-fade on panel tab switch, respecting reduceMotion() (L03)
  effect(() => {
    const target = normalizePanelKind(sidePanelMode())
    const current = displayedPanel()

    if (target === current) {
      if (transitioningOut()) {
        const seq = ++switchSeq
        queueMicrotask(() => {
          if (disposed || seq !== switchSeq) return
          transitioningOut.set(false)
          if (reduceMotion()) {
            contentOpacity.set(1)
          } else {
            void contentOpacity
              .timing(1, { duration: PANEL_FADEIN_MS, easing: 'easeOut' })
              .catch(() => {})
          }
        })
      }
      return
    }

    const seq = ++switchSeq
    queueMicrotask(() => {
      if (disposed || seq !== switchSeq) return
      if (reduceMotion()) {
        contentOpacity.set(1)
        transitioningOut.set(false)
        displayedPanel.set(target)
        return
      }

      transitioningOut.set(true)
      void (async () => {
        try {
          await contentOpacity.timing(0, { duration: PANEL_FADEOUT_MS, easing: 'easeOut' })
        } catch {
          // ignore if interrupted or unsupported
        }
        if (disposed || seq !== switchSeq) return
        displayedPanel.set(target)
        transitioningOut.set(false)
        try {
          await contentOpacity.timing(1, { duration: PANEL_FADEIN_MS, easing: 'easeOut' })
        } catch {
          contentOpacity.set(1)
        }
      })()
    })
  })

  // Animate layout on fullscreen expand/restore when motion is allowed (L04)
  let lastFullscreen = sidePanelFullscreen()
  effect(() => {
    const isFull = sidePanelFullscreen()
    if (isFull === lastFullscreen) return
    lastFullscreen = isFull
    if (!reduceMotion()) {
      try {
        panelRootRef?.animateLayout({ type: 'easeInEaseOut', duration: FULLSCREEN_MOTION_MS })
      } catch {
        // ignore in headless test environments
      }
    }
  })

  // Reset fullscreen when side panel closes or active session switches (L04)
  let lastSid = activeSessionId()
  effect(() => {
    const open = sidePanelOpen()
    const sid = activeSessionId()
    const sidChanged = sid !== lastSid
    lastSid = sid
    if (!open || sidChanged) {
      if (sidePanelFullscreen()) {
        queueMicrotask(() => sidePanelFullscreen.set(false))
      }
    }
  })

  cleanup(() => {
    disposed = true
    switchSeq += 1
    void contentOpacity.stop().catch(() => {})
  })

  const handleClosePanel = () => {
    guardDirtyTabs({
      actionDescription: tr('common.close'),
      onProceed: () => {
        sidePanelFullscreen.set(false)
        sidePanelOpen.set(false)
      }
    })
  }

  const handleGuardCancel = () => {
    if (unsavedGuardSaving()) return
    pendingUnsavedGuard.set(null)
  }

  const handleGuardDiscard = () => {
    const guard = pendingUnsavedGuard()
    if (!guard || unsavedGuardSaving()) return
    discardDirtyWorkspaceTabs(guard.filePaths, guard.sessionKey)
    pendingUnsavedGuard.set(null)
    guard.onProceed()
  }

  const handleGuardSave = async () => {
    const guard = pendingUnsavedGuard()
    if (!guard || unsavedGuardSaving()) return
    unsavedGuardSaving.set(true)
    try {
      const ok = await saveWorkspaceTabs(guard.filePaths, guard.sessionKey)
      if (ok) {
        pendingUnsavedGuard.set(null)
        guard.onProceed()
      }
    } finally {
      unsavedGuardSaving.set(false)
    }
  }

  const fullscreenLabel = () => (sidePanelFullscreen() ? tr('common.restore') : tr('common.expand'))
  const isTightHeader = () => headerWidth() > 0 && headerWidth() < 320
  const headerTabsCompact = (): boolean | 'tight' => {
    if (isTightHeader()) return 'tight'
    return headerWidth() === 0 || headerWidth() < 440
  }
  const shouldHideTabIcons = () => headerWidth() > 0 && headerWidth() < 390

  return (
    <View
      testID="chat-side-panel"
      ref={(node) => {
        panelRootRef = node
      }}
      class="flex-1 bg-background"
    >
      <View
        class={`h-10 ${isTightHeader() ? 'px-1' : 'px-2'} border-b border-border bg-sidebar flex-row items-center justify-between gap-1`}
        onLayout={(ev) => {
          const w = Math.floor(ev.bounds.size.width)
          if (Number.isFinite(w) && w > 0 && w !== headerWidth()) {
            headerWidth.set(w)
          }
        }}
      >
        <Scroll
          horizontal
          scrollbar={false}
          class="flex-1 min-w-0"
          contentClass="flex-row items-center"
        >
          <Tabs
            compact={headerTabsCompact()}
            hideIcons={shouldHideTabIcons()}
            testIdPrefix="sidepanel-tab"
            value={normalizePanelKind(sidePanelMode())}
            onChange={(val) => sidePanelMode.set(val as SidePanelMode)}
            items={[
              { id: 'workspace', label: tr('chat.workspace.sections.files'), icon: 'folder' },
              { id: 'terminal', label: tr('chat.workspace.terminal.section'), icon: 'terminal' },
              { id: 'delegation', label: tr('chat.workspace.sections.subagents'), icon: 'layers' },
              { id: 'browser', label: tr('chat.workspace.browser.section'), icon: 'globe' }
            ]}
          />
        </Scroll>
        <View class="flex-row items-center gap-0.5 shrink-0" style={{ flexShrink: 0 }}>
          <View
            tooltip={
              <BaseTooltip
                placement="bottom"
                class="rounded-md bg-popover border border-border px-2 py-1"
              >
                <Text class="text-xs text-popover-foreground">{fullscreenLabel()}</Text>
              </BaseTooltip>
            }
          >
            <Button
              testID="sidepanel-fullscreen-btn"
              variant={sidePanelFullscreen() ? 'secondary' : 'ghost'}
              size="icon"
              class={headerWidth() > 0 && headerWidth() < 340 ? 'h-7 w-7' : undefined}
              icon={sidePanelFullscreen() ? 'minimize-2' : 'maximize-2'}
              selected={sidePanelFullscreen()}
              accessibilityLabel={fullscreenLabel()}
              onPress={() => toggleSidePanelFullscreen()}
            />
          </View>
          <View
            tooltip={
              <BaseTooltip
                placement="bottom"
                class="rounded-md bg-popover border border-border px-2 py-1"
              >
                <Text class="text-xs text-popover-foreground">{tr('common.close')}</Text>
              </BaseTooltip>
            }
          >
            <Button
              testID="sidepanel-close-btn"
              variant="ghost"
              size="icon"
              class={headerWidth() > 0 && headerWidth() < 340 ? 'h-7 w-7' : undefined}
              icon="x"
              accessibilityLabel={tr('common.close')}
              onPress={handleClosePanel}
            />
          </View>
        </View>
      </View>

      <View
        testID="sidepanel-content-stage"
        class="flex-1"
        style={{
          opacity: contentOpacity,
          pointerEvents: transitioningOut() ? 'none' : 'auto'
        }}
      >
        <If when={displayedPanel() === 'workspace'}>
          <WorkspacePanel />
        </If>
        <If when={displayedPanel() === 'terminal'}>
          <TerminalPanel />
        </If>
        <If when={displayedPanel() === 'delegation'}>
          <LiveDelegationPanel />
        </If>
        <If when={displayedPanel() === 'browser'}>
          <If when={browserPanelSlot()}>{(render) => render()()}</If>
          <If when={!browserPanelSlot()}>
            <EmptyState
              icon="globe"
              title={tr('chat.workspace.browser.section')}
              description={tr('common.browser.enterUrlDescription')}
            />
          </If>
        </If>
      </View>

      <If when={pendingUnsavedGuard()}>
        {(guard) => (
          <Dialog
            open={true}
            testID="workspace-unsaved-guard-dialog"
            title={guard().title}
            closeOnEscape={!unsavedGuardSaving()}
            closeOnBackdropPress={!unsavedGuardSaving()}
            onClose={handleGuardCancel}
            footer={
              <>
                <Button
                  testID="workspace-unsaved-cancel-btn"
                  variant="outline"
                  label={tr('common.cancel')}
                  disabled={unsavedGuardSaving()}
                  onPress={handleGuardCancel}
                />
                <Button
                  testID="workspace-unsaved-discard-btn"
                  variant="destructive"
                  label={tr('chat.skillDraft.actions.discard')}
                  disabled={unsavedGuardSaving()}
                  onPress={handleGuardDiscard}
                />
                <Button
                  testID="workspace-unsaved-save-btn"
                  variant="primary"
                  icon="save"
                  label={tr('common.save')}
                  loading={unsavedGuardSaving()}
                  onPress={() => void handleGuardSave()}
                />
              </>
            }
          >
            <Text class="text-sm text-muted-foreground">{guard().description}</Text>
          </Dialog>
        )}
      </If>
    </View>
  )
}
