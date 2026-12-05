<template>
  <div
    data-testid="chat-side-panel-shell"
    :data-session-id="props.sessionId"
    class="chat-side-panel-shell h-full min-h-0 overflow-hidden"
    :class="[
      isSidepanelFullscreenActive ? 'absolute inset-0 w-full' : 'relative shrink-0',
      { 'chat-side-panel-shell--resizing': isResizing }
    ]"
    :style="shellStyle"
    :data-workspace-fullscreen="String(isWorkspaceFullscreenActive)"
    :data-browser-fullscreen="String(isBrowserFullscreenActive)"
    :data-tape-inspector-fullscreen="String(isTapeInspectorFullscreenActive)"
  >
    <aside
      v-if="props.sessionId"
      ref="panelRef"
      :id="panelId"
      tabindex="-1"
      :aria-label="panelTitle"
      :aria-hidden="!shouldShow || undefined"
      :inert="!shouldShow ? true : undefined"
      class="chat-side-panel-surface absolute inset-y-0 flex h-full min-h-0 w-full origin-right flex-col bg-background"
      :class="[
        isSidepanelFullscreenActive
          ? 'inset-x-0 border border-border'
          : 'right-0 border-l border-border',
        panelVisible
          ? 'translate-x-0 opacity-100'
          : 'pointer-events-none translate-x-3 opacity-0 shadow-none',
        {
          'chat-side-panel-surface--fullscreen-enter': fullscreenMotionState === 'expanding',
          'chat-side-panel-surface--fullscreen-exit': fullscreenMotionState === 'collapsing'
        }
      ]"
    >
      <button
        v-if="panelVisible && !isSidepanelFullscreenActive"
        data-testid="chat-side-panel-resize-handle"
        role="separator"
        aria-orientation="vertical"
        :aria-label="panelTitle"
        :aria-controls="panelId"
        :aria-valuenow="sidepanelStore.width"
        :aria-valuemin="sidepanelStore.minWidth"
        :aria-valuemax="sidepanelStore.maxWidth"
        @keydown="resizeWithKeyboard"
        class="absolute inset-y-0 left-0 w-1 -translate-x-1/2 cursor-col-resize"
        type="button"
        @mousedown="startResize"
      ></button>

      <div class="flex h-11 shrink-0 items-center justify-between gap-1 border-b bg-card px-2">
        <div class="flex min-w-0 items-center gap-0.5 overflow-x-auto rounded-lg bg-muted p-0.5">
          <button
            class="h-7 shrink-0 rounded-md px-2 text-xs font-medium transition-colors focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-ring"
            :class="
              sidepanelStore.activeTab === 'workspace'
                ? 'bg-card text-foreground shadow-xs'
                : 'text-muted-foreground hover:bg-accent hover:text-foreground'
            "
            type="button"
            :aria-pressed="sidepanelStore.activeTab === 'workspace'"
            @click="sidepanelStore.openWorkspace(props.sessionId)"
          >
            {{ t('chat.workspace.title') }}
          </button>
          <button
            class="h-7 shrink-0 rounded-md px-2 text-xs font-medium transition-colors focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-ring"
            :class="
              sidepanelStore.activeTab === 'browser'
                ? 'bg-card text-foreground shadow-xs'
                : 'text-muted-foreground hover:bg-accent hover:text-foreground'
            "
            type="button"
            :aria-pressed="sidepanelStore.activeTab === 'browser'"
            @click="sidepanelStore.openBrowser()"
          >
            {{ t('common.browser.name') }}
          </button>
          <button
            data-testid="terminal-sidepanel-tab"
            class="h-7 shrink-0 rounded-md px-2 text-xs font-medium transition-colors focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-ring"
            :class="
              sidepanelStore.activeTab === 'terminal'
                ? 'bg-card text-foreground shadow-xs'
                : 'text-muted-foreground hover:bg-accent hover:text-foreground'
            "
            type="button"
            :aria-pressed="sidepanelStore.activeTab === 'terminal'"
            @click="sidepanelStore.openTerminal(props.sessionId)"
          >
            {{ t('chat.terminal.title') }}
          </button>
          <button
            v-if="sidepanelStore.mcpAppPreviewOwnerId"
            data-testid="mcp-app-sidepanel-tab"
            class="h-7 shrink-0 rounded-md px-2 text-xs font-medium transition-colors focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-ring"
            :class="
              sidepanelStore.activeTab === 'mcp-app'
                ? 'bg-card text-foreground shadow-xs'
                : 'text-muted-foreground hover:bg-accent hover:text-foreground'
            "
            type="button"
            :aria-pressed="sidepanelStore.activeTab === 'mcp-app'"
            @click="sidepanelStore.openMcpAppPreview(sidepanelStore.mcpAppPreviewOwnerId)"
          >
            {{ t('mcp.apps.title') }}
          </button>
          <button
            v-if="uiSettingsStore.traceDebugEnabled"
            data-testid="tape-inspector-sidepanel-tab"
            class="h-7 shrink-0 rounded-md px-2 text-xs font-medium transition-colors focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-ring"
            :class="
              sidepanelStore.activeTab === 'tape-inspector'
                ? 'bg-card text-foreground shadow-xs'
                : 'text-muted-foreground hover:bg-accent hover:text-foreground'
            "
            type="button"
            :aria-pressed="sidepanelStore.activeTab === 'tape-inspector'"
            @click="sidepanelStore.openTapeInspector(props.sessionId)"
          >
            {{ t('tapeInspector.title') }}
          </button>
        </div>

        <DcButton
          variant="ghost"
          size="icon"
          icon="lucide:x"
          :label="t('common.close')"
          :tooltip="t('common.close')"
          class="h-7 w-7"
          @click="sidepanelStore.closePanel()"
        />
      </div>

      <Transition
        name="panel-content"
        mode="out-in"
        @before-leave="panelContentLeaving = true"
        @after-leave="panelContentLeaving = false"
        @leave-cancelled="panelContentLeaving = false"
      >
        <WorkspacePanel
          v-if="sidepanelStore.activeTab === 'workspace'"
          :session-id="props.sessionId"
          :workspace-path="props.workspacePath"
          :is-fullscreen="isWorkspaceFullscreenActive"
          @update:workspace-path="emit('update:workspacePath', $event)"
          @toggle-fullscreen="toggleWorkspaceFullscreen"
          @insert-file-reference="handleWorkspaceInsertFileReference"
        />
        <BrowserPanel
          v-else-if="sidepanelStore.activeTab === 'browser'"
          :session-id="props.sessionId"
          :is-fullscreen="isBrowserFullscreenActive"
          @toggle-fullscreen="toggleBrowserFullscreen"
        />
        <TerminalPanel
          v-else-if="sidepanelStore.activeTab === 'terminal'"
          :session-id="props.sessionId"
          :workspace-path="props.workspacePath"
          :active="shouldShow"
          @update:workspace-path="emit('update:workspacePath', $event)"
        />
        <TapeInspectorPanel
          v-else-if="
            sidepanelStore.activeTab === 'tape-inspector' &&
            uiSettingsStore.traceDebugEnabled &&
            shouldShow
          "
          :session-id="props.sessionId"
          :open-request="sidepanelStore.tapeInspectorOpenRequest"
          :is-fullscreen="isTapeInspectorFullscreenActive"
          @toggle-fullscreen="toggleTapeInspectorFullscreen"
          @open-message-diagnostics="inspectorDiagnosticsTarget = $event"
        />
      </Transition>
      <div
        v-show="sidepanelStore.activeTab === 'mcp-app' && !panelContentLeaving"
        id="mcp-app-sidepanel-outlet"
        data-testid="mcp-app-sidepanel-outlet"
        class="min-h-0 flex-1"
      />
    </aside>
    <TraceDialog
      :message-id="inspectorDiagnosticsTarget?.messageId ?? null"
      :request-seq="inspectorDiagnosticsTarget?.requestSeq"
      @close="inspectorDiagnosticsTarget = null"
    />
  </div>
</template>

<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, ref, useId, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { DcButton } from '@dc-ui/components/button'
import { createBrowserClient } from '@api/BrowserClient'
import BrowserPanel from './BrowserPanel.vue'
import WorkspacePanel from './WorkspacePanel.vue'
import TerminalPanel from './TerminalPanel.vue'
import TapeInspectorPanel from '@/components/tape-inspector/TapeInspectorPanel.vue'
import type { TapeInspectorMessageDiagnosticsTarget } from '@/components/tape-inspector/model'
import TraceDialog from '@/components/trace/TraceDialog.vue'
import { WORKSPACE_EVENTS } from '@/events'
import { useSidepanelStore } from '@/stores/ui/sidepanel'
import { useUiSettingsStore } from '@/stores/uiSettingsStore'

const props = defineProps<{
  sessionId: string | null
  workspacePath: string | null
}>()
const emit = defineEmits<{ 'update:workspacePath': [path: string | null] }>()

const { t } = useI18n()
const sidepanelStore = useSidepanelStore()
const uiSettingsStore = useUiSettingsStore()
const browserClient = createBrowserClient()
const PANEL_MOTION_MS = 220
const FULLSCREEN_MOTION_MS = 180
let stopBrowserOpenRequestedListener: (() => void) | null = null
let resizeCleanup: (() => void) | null = null
let pendingResizeWidth: number | null = null
let resizeFrame: number | null = null
let panelMotionTimer: number | null = null
let panelMotionFrame: number | null = null
let fullscreenMotionTimer: number | null = null

const panelRef = ref<HTMLElement | null>(null)
const panelId = useId()
let returnFocus: HTMLElement | null = null
const panelTitle = computed(() => {
  if (sidepanelStore.activeTab === 'browser') return t('common.browser.name')
  if (sidepanelStore.activeTab === 'terminal') return t('chat.terminal.title')
  if (sidepanelStore.activeTab === 'mcp-app') return t('mcp.apps.title')
  if (sidepanelStore.activeTab === 'tape-inspector') return t('tapeInspector.title')
  return t('chat.workspace.title')
})
const resizeWithKeyboard = (event: KeyboardEvent) => {
  const targets: Record<string, number> = {
    ArrowLeft: sidepanelStore.width + 32,
    ArrowRight: sidepanelStore.width - 32,
    Home: sidepanelStore.minWidth,
    End: sidepanelStore.maxWidth
  }
  if (!(event.key in targets)) return
  event.preventDefault()
  sidepanelStore.setWidth(targets[event.key])
}
const shouldShow = computed(() => sidepanelStore.open && Boolean(props.sessionId))
const layoutWidth = ref(shouldShow.value ? sidepanelStore.width : 0)
const panelVisible = ref(shouldShow.value)
const isResizing = ref(false)
const panelContentLeaving = ref(false)
const isWorkspaceFullscreen = ref(false)
const isBrowserFullscreen = ref(false)
const isTapeInspectorFullscreen = ref(false)
const inspectorDiagnosticsTarget = ref<TapeInspectorMessageDiagnosticsTarget | null>(null)
const fullscreenMotionState = ref<'expanding' | 'collapsing' | null>(null)

const isWorkspaceFullscreenActive = computed(() => {
  return isWorkspaceFullscreen.value && shouldShow.value && sidepanelStore.activeTab === 'workspace'
})
const isBrowserFullscreenActive = computed(() => {
  return isBrowserFullscreen.value && shouldShow.value && sidepanelStore.activeTab === 'browser'
})
const isTapeInspectorFullscreenActive = computed(() => {
  return (
    isTapeInspectorFullscreen.value &&
    shouldShow.value &&
    sidepanelStore.activeTab === 'tape-inspector'
  )
})
const isSidepanelFullscreenActive = computed(
  () =>
    isWorkspaceFullscreenActive.value ||
    isBrowserFullscreenActive.value ||
    isTapeInspectorFullscreenActive.value
)

const shellStyle = computed(() => {
  return {
    width: isSidepanelFullscreenActive.value ? '100%' : `${layoutWidth.value}px`,
    ...(isSidepanelFullscreenActive.value ? { zIndex: 'var(--dc-z-sidepanel)' } : {})
  }
})

const handleBrowserOpenRequested = (payload: {
  sessionId: string
  windowId: number
  url: string
  source: 'agent' | 'user'
  runId?: string
  version: number
}) => {
  if (!props.sessionId || payload.sessionId !== props.sessionId) {
    return
  }

  if (payload.source !== 'agent' || sidepanelStore.open) {
    sidepanelStore.openBrowser()
  }
}

const clearPanelMotionHandles = () => {
  if (panelMotionTimer !== null) {
    window.clearTimeout(panelMotionTimer)
    panelMotionTimer = null
  }

  if (panelMotionFrame !== null) {
    window.cancelAnimationFrame(panelMotionFrame)
    panelMotionFrame = null
  }
}

const clearFullscreenMotionHandle = () => {
  if (fullscreenMotionTimer !== null) {
    window.clearTimeout(fullscreenMotionTimer)
    fullscreenMotionTimer = null
  }

  fullscreenMotionState.value = null
}

const applyPendingResize = () => {
  resizeFrame = null
  if (pendingResizeWidth === null) {
    return
  }

  sidepanelStore.setWidth(pendingResizeWidth)
  pendingResizeWidth = null
}

const stopResizeTracking = () => {
  resizeCleanup?.()
  resizeCleanup = null

  if (resizeFrame !== null) {
    window.cancelAnimationFrame(resizeFrame)
    resizeFrame = null
  }

  if (pendingResizeWidth !== null) {
    sidepanelStore.setWidth(pendingResizeWidth)
    pendingResizeWidth = null
  }
}

const resetWorkspaceFullscreen = () => {
  isWorkspaceFullscreen.value = false
  clearFullscreenMotionHandle()
}

const resetBrowserFullscreen = () => {
  isBrowserFullscreen.value = false
  clearFullscreenMotionHandle()
}

const resetTapeInspectorFullscreen = () => {
  isTapeInspectorFullscreen.value = false
  clearFullscreenMotionHandle()
}

const toggleWorkspaceFullscreen = () => {
  if (!shouldShow.value || sidepanelStore.activeTab !== 'workspace') {
    return
  }

  clearFullscreenMotionHandle()
  fullscreenMotionState.value = isWorkspaceFullscreen.value ? 'collapsing' : 'expanding'
  fullscreenMotionTimer = window.setTimeout(() => {
    fullscreenMotionTimer = null
    fullscreenMotionState.value = null
  }, FULLSCREEN_MOTION_MS)
  isWorkspaceFullscreen.value = !isWorkspaceFullscreen.value
}

const toggleBrowserFullscreen = () => {
  if (!shouldShow.value || sidepanelStore.activeTab !== 'browser') {
    return
  }

  clearFullscreenMotionHandle()
  fullscreenMotionState.value = isBrowserFullscreen.value ? 'collapsing' : 'expanding'
  fullscreenMotionTimer = window.setTimeout(() => {
    fullscreenMotionTimer = null
    fullscreenMotionState.value = null
  }, FULLSCREEN_MOTION_MS)
  isBrowserFullscreen.value = !isBrowserFullscreen.value
}

const toggleTapeInspectorFullscreen = () => {
  if (!shouldShow.value || sidepanelStore.activeTab !== 'tape-inspector') {
    return
  }

  clearFullscreenMotionHandle()
  fullscreenMotionState.value = isTapeInspectorFullscreen.value ? 'collapsing' : 'expanding'
  fullscreenMotionTimer = window.setTimeout(() => {
    fullscreenMotionTimer = null
    fullscreenMotionState.value = null
  }, FULLSCREEN_MOTION_MS)
  isTapeInspectorFullscreen.value = !isTapeInspectorFullscreen.value
}

const handleWorkspaceInsertFileReference = (filePath: string) => {
  const sessionId = props.sessionId?.trim()
  const targetPath = filePath.trim()
  if (!sessionId || !targetPath) {
    return
  }

  window.dispatchEvent(
    new CustomEvent(WORKSPACE_EVENTS.INSERT_REFERENCE_REQUESTED, {
      detail: {
        sessionId,
        filePath: targetPath
      }
    })
  )
}

const startResize = (event: MouseEvent) => {
  event.preventDefault()

  if (isSidepanelFullscreenActive.value) {
    return
  }

  stopResizeTracking()
  isResizing.value = true

  const startX = event.clientX
  const startWidth = sidepanelStore.width

  const onMouseMove = (moveEvent: MouseEvent) => {
    pendingResizeWidth = startWidth - (moveEvent.clientX - startX)

    if (resizeFrame === null) {
      resizeFrame = window.requestAnimationFrame(applyPendingResize)
    }
  }

  const onMouseUp = () => {
    isResizing.value = false
    stopResizeTracking()
  }

  window.addEventListener('mousemove', onMouseMove, { passive: true })
  window.addEventListener('mouseup', onMouseUp, { once: true })
  resizeCleanup = () => {
    window.removeEventListener('mousemove', onMouseMove)
    window.removeEventListener('mouseup', onMouseUp)
    isResizing.value = false
  }
}

watch(shouldShow, (visible) => {
  if (visible) {
    returnFocus = document.activeElement as HTMLElement | null
  } else {
    const shouldRestore = panelRef.value?.contains(document.activeElement)
    const target = returnFocus
    returnFocus = null
    if (shouldRestore)
      void nextTick(() => {
        if (!shouldShow.value && target?.isConnected) target.focus({ preventScroll: true })
      })
  }
  clearPanelMotionHandles()
  stopResizeTracking()

  if (!visible) {
    resetWorkspaceFullscreen()
    resetBrowserFullscreen()
    resetTapeInspectorFullscreen()
  }

  if (visible) {
    layoutWidth.value = sidepanelStore.width
    panelMotionFrame = window.requestAnimationFrame(() => {
      panelMotionFrame = null
      panelVisible.value = true
      void nextTick(() => {
        if (shouldShow.value) panelRef.value?.focus()
      })
    })
    return
  }

  panelVisible.value = false
  panelMotionTimer = window.setTimeout(() => {
    panelMotionTimer = null
    if (!shouldShow.value) {
      layoutWidth.value = 0
    }
  }, PANEL_MOTION_MS)
})

watch(
  () => sidepanelStore.activeTab,
  (activeTab) => {
    if (activeTab !== 'workspace') {
      resetWorkspaceFullscreen()
    }
    if (activeTab !== 'browser') {
      resetBrowserFullscreen()
    }
    if (activeTab !== 'tape-inspector') {
      resetTapeInspectorFullscreen()
    }
  }
)

watch(
  () => [uiSettingsStore.traceDebugEnabled, props.sessionId, sidepanelStore.activeTab] as const,
  ([enabled, sessionId, activeTab]) => {
    if (activeTab !== 'tape-inspector') return
    if (!sessionId) {
      sidepanelStore.closePanel()
      return
    }
    if (!enabled && sidepanelStore.open) sidepanelStore.openWorkspace(sessionId)
  },
  { immediate: true }
)

watch(
  () => props.sessionId,
  (sessionId, previousSessionId) => {
    if (!sessionId || sessionId !== previousSessionId) {
      resetWorkspaceFullscreen()
      resetBrowserFullscreen()
      resetTapeInspectorFullscreen()
      inspectorDiagnosticsTarget.value = null
    }
  }
)

watch(
  () => sidepanelStore.width,
  (width) => {
    if (shouldShow.value || layoutWidth.value > 0) {
      layoutWidth.value = width
    }
  }
)

onMounted(() => {
  stopBrowserOpenRequestedListener = browserClient.onOpenRequestedForCurrentWindow(
    handleBrowserOpenRequested
  )
})

onBeforeUnmount(() => {
  clearPanelMotionHandles()
  clearFullscreenMotionHandle()
  stopResizeTracking()
  stopBrowserOpenRequestedListener?.()
  stopBrowserOpenRequestedListener = null
})
</script>

<style scoped>
.chat-side-panel-shell {
  contain: layout style paint;
}

.chat-side-panel-surface {
  backface-visibility: hidden;
  transform: translateZ(0);
  transition-duration: var(--dc-motion-default);
  transition-property: transform, opacity;
  transition-timing-function: var(--dc-ease-out-express);
  will-change: transform, opacity;
}

.chat-side-panel-surface--fullscreen-enter {
  animation: workspace-panel-fullscreen-enter 180ms var(--dc-ease-out-express);
}

.chat-side-panel-surface--fullscreen-exit {
  animation: workspace-panel-fullscreen-exit 180ms var(--dc-ease-out-express);
}

.chat-side-panel-shell--resizing .chat-side-panel-surface {
  transition: none;
}

.panel-content-enter-active,
.panel-content-leave-active {
  transition: opacity var(--dc-motion-fast) var(--dc-ease-out-soft);
}

.panel-content-enter-from,
.panel-content-leave-to {
  opacity: 0;
}

@keyframes workspace-panel-fullscreen-enter {
  from {
    opacity: 0.94;
    transform: translateZ(0) scale(0.985);
  }

  to {
    opacity: 1;
    transform: translateZ(0) scale(1);
  }
}

@keyframes workspace-panel-fullscreen-exit {
  from {
    opacity: 1;
    transform: translateZ(0) scale(1);
  }

  to {
    opacity: 0.94;
    transform: translateZ(0) scale(0.985);
  }
}

@media (prefers-reduced-motion: reduce) {
  .chat-side-panel-surface {
    transition: none;
  }

  .panel-content-enter-active,
  .panel-content-leave-active {
    transition: none;
  }

  .chat-side-panel-surface--fullscreen-enter,
  .chat-side-panel-surface--fullscreen-exit {
    animation: none;
  }
}
</style>
