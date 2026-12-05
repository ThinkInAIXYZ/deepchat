<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import type { FloatingWidgetSnapshot } from '@shared/types/floating-widget'
import FloatingSessionItem from './components/FloatingSessionItem.vue'

defineOptions({
  name: 'FloatingButton'
})

interface DragState {
  isDragging: boolean
  isMouseDown: boolean
  startX: number
  startY: number
  startScreenX: number
  startScreenY: number
  dragTimer: number | null
  lastMoveTime: number
}

const props = defineProps<{
  theme: 'dark' | 'light'
}>()

const DRAG_DELAY = 180
const DRAG_THRESHOLD = 4
const CLOSE_MOTION_SETTLE_MS = 240

const { t } = useI18n()

const expandButton = ref<HTMLButtonElement | null>(null)
const collapseButton = ref<HTMLButtonElement | null>(null)
const isDragging = ref(false)
const isHovering = ref(false)
const isClosing = ref(false)
const snapshot = ref<FloatingWidgetSnapshot>({
  expanded: false,
  activeCount: 0,
  sessions: []
})

let closingTimer: number | null = null
let unsubscribeSnapshotUpdate: (() => void) | null = null

const dragState = ref<DragState>({
  isDragging: false,
  isMouseDown: false,
  startX: 0,
  startY: 0,
  startScreenX: 0,
  startScreenY: 0,
  dragTimer: null,
  lastMoveTime: 0
})

const hasActiveTasks = computed(() => snapshot.value.activeCount > 0)
const activeCountDisplay = computed(() =>
  snapshot.value.activeCount > 99 ? '99+' : String(snapshot.value.activeCount)
)
const sessionCountLabel = computed(() =>
  t('chat.floatingWidget.sessionCount', { count: snapshot.value.sessions.length })
)

const clearDragTimer = () => {
  if (dragState.value.dragTimer) {
    clearTimeout(dragState.value.dragTimer)
    dragState.value.dragTimer = null
  }
}

const clearClosingTimer = () => {
  if (closingTimer) {
    clearTimeout(closingTimer)
    closingTimer = null
  }
}

const syncCloseMotionState = (nextExpanded: boolean) => {
  if (nextExpanded) {
    clearClosingTimer()
    isClosing.value = false
    return
  }

  if (!snapshot.value.expanded) {
    return
  }

  clearClosingTimer()
  isClosing.value = true
  closingTimer = window.setTimeout(() => {
    isClosing.value = false
    closingTimer = null
  }, CLOSE_MOTION_SETTLE_MS)
}

const handleSnapshotUpdate = (nextSnapshot: FloatingWidgetSnapshot) => {
  syncCloseMotionState(nextSnapshot.expanded)
  snapshot.value = nextSnapshot
}

const setExpanded = (expanded: boolean) => {
  syncCloseMotionState(expanded)
  snapshot.value = {
    ...snapshot.value,
    expanded
  }
  window.floatingButtonAPI.setExpanded(expanded)
}

const toggleExpanded = () => {
  setExpanded(!snapshot.value.expanded)
}

const setHovering = (hovering: boolean) => {
  if (isHovering.value === hovering) {
    return
  }

  isHovering.value = hovering
  window.floatingButtonAPI.setHovering(hovering)
}

const startDragging = () => {
  dragState.value.isDragging = true
  isDragging.value = true
  window.floatingButtonAPI.onDragStart(dragState.value.startScreenX, dragState.value.startScreenY)
}

const handleMouseEnter = () => {
  setHovering(true)
}

const handleMouseLeave = () => {
  if (dragState.value.isDragging) {
    return
  }

  setHovering(false)
}

const handleMouseDown = (event: MouseEvent) => {
  if (event.button !== 0) {
    return
  }

  const target = event.target as HTMLElement | null
  if (target?.closest('[data-no-drag]')) {
    return
  }

  event.preventDefault()

  dragState.value.isMouseDown = true
  dragState.value.startX = event.clientX
  dragState.value.startY = event.clientY
  dragState.value.startScreenX = event.screenX
  dragState.value.startScreenY = event.screenY
  dragState.value.lastMoveTime = Date.now()

  dragState.value.dragTimer = window.setTimeout(() => {
    if (dragState.value.isMouseDown) {
      startDragging()
    }
  }, DRAG_DELAY)

  document.addEventListener('mousemove', handleMouseMove)
  document.addEventListener('mouseup', handleMouseUp)
}

const handleMouseMove = (event: MouseEvent) => {
  if (!dragState.value.isMouseDown) return

  const deltaX = Math.abs(event.clientX - dragState.value.startX)
  const deltaY = Math.abs(event.clientY - dragState.value.startY)

  if (!dragState.value.isDragging && (deltaX > DRAG_THRESHOLD || deltaY > DRAG_THRESHOLD)) {
    clearDragTimer()
    startDragging()
  }

  if (dragState.value.isDragging) {
    const now = Date.now()
    if (now - dragState.value.lastMoveTime >= 16) {
      dragState.value.lastMoveTime = now
      window.floatingButtonAPI.onDragMove(event.screenX, event.screenY)
    }
  }
}

const handleMouseUp = (event: MouseEvent) => {
  if (event.button !== 0) {
    return
  }

  const wasDragging = dragState.value.isDragging
  clearDragTimer()
  dragState.value.isMouseDown = false

  if (wasDragging) {
    dragState.value.isDragging = false
    isDragging.value = false
    window.floatingButtonAPI.onDragEnd(event.screenX, event.screenY)
  } else if (!snapshot.value.expanded) {
    toggleExpanded()
  }

  document.removeEventListener('mousemove', handleMouseMove)
  document.removeEventListener('mouseup', handleMouseUp)
}

const handleRightClick = (event: Event) => {
  event.preventDefault()
  clearDragTimer()
  dragState.value.isMouseDown = false
  dragState.value.isDragging = false
  isDragging.value = false
  document.removeEventListener('mousemove', handleMouseMove)
  document.removeEventListener('mouseup', handleMouseUp)
  window.floatingButtonAPI.onRightClick()
}

const handleOpenSession = (sessionId: string) => {
  window.floatingButtonAPI.openSession(sessionId)
}

const handleWindowBlur = () => {
  if (snapshot.value.expanded) {
    setExpanded(false)
  }
}

watch(
  () => snapshot.value.expanded,
  async (expanded) => {
    await nextTick()
    ;(expanded ? collapseButton.value : expandButton.value)?.focus({ preventScroll: true })
  }
)

onMounted(async () => {
  try {
    snapshot.value = await window.floatingButtonAPI.getSnapshot()
  } catch (error) {
    console.warn('Failed to initialize floating widget snapshot:', error)
  }

  unsubscribeSnapshotUpdate = window.floatingButtonAPI.onSnapshotUpdate(handleSnapshotUpdate)
  window.addEventListener('blur', handleWindowBlur)
  await nextTick()
  ;(snapshot.value.expanded ? collapseButton.value : expandButton.value)?.focus({
    preventScroll: true
  })
})

onUnmounted(() => {
  clearDragTimer()
  clearClosingTimer()
  setHovering(false)
  document.removeEventListener('mousemove', handleMouseMove)
  document.removeEventListener('mouseup', handleMouseUp)
  window.removeEventListener('blur', handleWindowBlur)
  unsubscribeSnapshotUpdate?.()
  unsubscribeSnapshotUpdate = null
})
</script>

<template>
  <div
    class="widget-stage h-screen w-screen overflow-hidden bg-transparent"
    :data-theme="props.theme"
    :data-motion="isClosing ? 'closing' : 'idle'"
    :class="{ dark: props.theme === 'dark' }"
  >
    <div
      class="relative h-full w-full select-none"
      :class="[
        snapshot.expanded ? 'cursor-grab' : 'cursor-pointer',
        isDragging ? 'cursor-grabbing' : ''
      ]"
      @mouseenter="handleMouseEnter"
      @mouseleave="handleMouseLeave"
      @mousedown="handleMouseDown"
      @contextmenu="handleRightClick"
    >
      <div class="relative h-full w-full overflow-hidden">
        <button
          ref="expandButton"
          type="button"
          :inert="snapshot.expanded ? true : undefined"
          :aria-hidden="snapshot.expanded"
          :aria-expanded="snapshot.expanded"
          aria-controls="floating-task-panel"
          :aria-label="`${t('chat.floatingWidget.title')}: ${t('common.expand')}. ${t('chat.floatingWidget.executing')}: ${snapshot.activeCount}`"
          @click="$event.detail === 0 && toggleExpanded()"
          @keydown="
            ($event.key === 'ContextMenu' || ($event.key === 'F10' && $event.shiftKey)) &&
            handleRightClick($event)
          "
          class="collapsed-layer absolute inset-0 flex h-full w-full items-center justify-center overflow-hidden rounded-full focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-ring"
          :class="[
            snapshot.expanded
              ? 'collapsed-layer-hidden pointer-events-none'
              : 'pointer-events-auto',
            { 'floating-shell-dragging': isDragging }
          ]"
        >
          <span
            class="logo-orb logo-orb-hero relative isolate flex h-full w-full items-center justify-center overflow-hidden rounded-full"
            :class="hasActiveTasks ? 'status-orb-busy' : 'status-orb-idle'"
          >
            <span
              class="status-orb-face status-orb-logo absolute inset-0 flex items-center justify-center"
            >
              <img
                src="../src/assets/logo.png"
                alt=""
                class="logo-orb-image status-orb-logo-image h-9 w-9"
              />
            </span>

            <span
              class="status-orb-face status-orb-active absolute inset-0 flex items-center justify-center"
              :aria-label="t('chat.floatingWidget.executing')"
            >
              <span
                class="status-orb-orbit-shell flex h-[46px] w-[46px] items-center justify-center rounded-full"
              >
                <span class="relative flex h-8 w-8 items-center justify-center">
                  <span class="busy-orbit-ring"></span>
                  <span
                    class="status-orb-count-shell inline-flex h-[18px] min-w-[18px] items-center justify-center rounded-full px-1"
                  >
                    <span
                      class="status-orb-count text-[12px] font-bold leading-none tracking-[0.01em]"
                      :class="{
                        'text-[10px]': activeCountDisplay.length > 1,
                        'text-[8px] tracking-[0]': activeCountDisplay.length > 2
                      }"
                    >
                      {{ activeCountDisplay }}
                    </span>
                  </span>
                </span>
              </span>
            </span>
          </span>
        </button>

        <div
          id="floating-task-panel"
          :inert="!snapshot.expanded ? true : undefined"
          :aria-hidden="!snapshot.expanded"
          @keydown.esc.stop="setExpanded(false)"
          class="floating-shell floating-shell-expanded absolute inset-0 flex h-full w-full flex-col overflow-hidden p-3"
          :class="[
            snapshot.expanded
              ? 'floating-shell-expanded-active pointer-events-auto'
              : 'floating-shell-expanded-hidden pointer-events-none',
            { 'floating-shell-dragging': isDragging }
          ]"
        >
          <div
            class="panel-header relative z-[1] flex items-center justify-between gap-3 px-1 pb-3 pt-1"
          >
            <div class="flex min-w-0 items-center gap-3">
              <div class="flex h-11 w-11 shrink-0 items-center justify-center">
                <img
                  src="../src/assets/logo.png"
                  :alt="t('chat.floatingWidget.title')"
                  class="h-6 w-6"
                />
              </div>

              <div class="min-w-0">
                <p class="panel-title truncate text-[15px] font-semibold tracking-[0.01em]">
                  {{ t('chat.floatingWidget.title') }}
                </p>
                <div class="mt-1 flex items-center gap-2">
                  <p class="panel-meta truncate text-[12px]">{{ sessionCountLabel }}</p>
                  <span
                    v-if="hasActiveTasks"
                    class="live-chip inline-flex items-center justify-center gap-1.5 rounded-full px-2 py-1 text-[11px] font-semibold leading-none"
                  >
                    <span class="live-chip-dot size-1.5 rounded-full"></span>
                    {{ snapshot.activeCount }}
                  </span>
                </div>
              </div>
            </div>

            <button
              type="button"
              data-no-drag
              ref="collapseButton"
              class="panel-close flex h-8 w-8 shrink-0 items-center justify-center rounded-md transition-colors focus-visible:outline-2 focus-visible:outline-ring"
              :aria-label="t('chat.floatingWidget.collapse')"
              @click.stop="setExpanded(false)"
            >
              <span class="text-lg leading-none">×</span>
            </button>
          </div>

          <div class="panel-list relative z-[1] min-h-0 flex-1 overflow-y-auto px-1 pb-1">
            <div
              v-if="snapshot.sessions.length === 0"
              class="empty-panel flex h-full min-h-[110px] items-center justify-center rounded-[12px] px-5 text-center text-sm"
            >
              {{ t('chat.floatingWidget.empty') }}
            </div>

            <div v-else class="flex flex-col space-y-2">
              <div v-for="session in snapshot.sessions" :key="session.id" class="session-row">
                <FloatingSessionItem
                  :session="session"
                  :theme="props.theme"
                  @select="handleOpenSession"
                />
              </div>
            </div>
          </div>
        </div>
      </div>
    </div>
  </div>
</template>

<style scoped>
.widget-stage {
  --widget-radius: 10px;
  --transition-collapsed-layer:
    opacity var(--dc-motion-default) var(--dc-ease-out-soft),
    transform var(--dc-motion-slow) var(--dc-ease-out-express);
  --transition-expanded-shell:
    opacity var(--dc-motion-slow) var(--dc-ease-out-soft),
    transform var(--dc-motion-slow) var(--dc-ease-out-express);
  --transition-panel:
    opacity var(--dc-motion-default) var(--dc-ease-out-soft),
    transform var(--dc-motion-slow) var(--dc-ease-out-express);
  --transition-session:
    opacity var(--dc-motion-slow) var(--dc-ease-out-soft),
    transform var(--dc-motion-slow) var(--dc-ease-out-express);
  --transition-logo-hero:
    opacity var(--dc-motion-default) var(--dc-ease-out-soft),
    transform var(--dc-motion-slow) var(--dc-ease-out-express),
    border-color var(--dc-motion-default) var(--dc-ease-out-soft);
  --transition-logo:
    opacity var(--dc-motion-default) var(--dc-ease-out-soft),
    transform var(--dc-motion-slow) var(--dc-ease-out-express);
  --transition-status-face:
    opacity var(--dc-motion-default) var(--dc-ease-out-soft),
    transform var(--dc-motion-slow) var(--dc-ease-out-express);
  --transition-status-logo:
    opacity var(--dc-motion-default) var(--dc-ease-out-soft),
    transform var(--dc-motion-slow) var(--dc-ease-out-express);
  border-radius: var(--widget-radius);
}

.widget-stage[data-motion='closing'] {
  --transition-collapsed-layer:
    opacity var(--dc-motion-fast) var(--dc-ease-out-soft),
    transform var(--dc-motion-default) var(--dc-ease-out-soft);
  --transition-expanded-shell:
    opacity var(--dc-motion-fast) var(--dc-ease-out-soft),
    transform var(--dc-motion-default) var(--dc-ease-out-soft);
  --transition-panel:
    opacity var(--dc-motion-fast) var(--dc-ease-out-soft),
    transform var(--dc-motion-fast) var(--dc-ease-out-soft);
  --transition-session:
    opacity var(--dc-motion-fast) var(--dc-ease-out-soft),
    transform var(--dc-motion-fast) var(--dc-ease-out-soft);
  --transition-logo-hero:
    opacity var(--dc-motion-fast) var(--dc-ease-out-soft),
    transform var(--dc-motion-default) var(--dc-ease-out-soft),
    border-color var(--dc-motion-fast) var(--dc-ease-out-soft);
  --transition-logo:
    opacity var(--dc-motion-fast) var(--dc-ease-out-soft),
    transform var(--dc-motion-fast) var(--dc-ease-out-soft);
  --transition-status-face:
    opacity var(--dc-motion-fast) var(--dc-ease-out-soft),
    transform var(--dc-motion-fast) var(--dc-ease-out-soft);
  --transition-status-logo:
    opacity var(--dc-motion-fast) var(--dc-ease-out-soft),
    transform var(--dc-motion-fast) var(--dc-ease-out-soft);
}

.floating-shell {
  border-radius: var(--widget-radius);
  user-select: none;
  -webkit-user-select: none;
  backface-visibility: hidden;
  transform: translateZ(0);
  will-change: transform, opacity;
  transition:
    transform 160ms ease,
    border-color 200ms ease,
    background-color 200ms ease;
}

.collapsed-layer {
  opacity: 1;
  transform: translate3d(0, 0, 0) scale(1);
  transform-origin: 36px 30px;
  transition: var(--transition-collapsed-layer);
  will-change: transform, opacity;
}

.collapsed-layer-hidden {
  opacity: 0;
  transform: translate3d(-18px, -12px, 0) scale(0.84);
}

.collapsed-layer.floating-shell-dragging {
  transform: translate3d(0, 0, 0) scale(0.985);
}

.collapsed-layer-hidden.floating-shell-dragging {
  transform: translate3d(-18px, -12px, 0) scale(0.82);
}

.floating-shell-expanded {
  position: relative;
  opacity: 1;
  transform: translate3d(0, 0, 0) scale(1);
  border: 1px solid var(--border);
  border-radius: var(--widget-radius);
  background-color: var(--card);
  transform-origin: top center;
  transition: var(--transition-expanded-shell);
  will-change: transform, opacity;
}

.floating-shell-expanded-hidden {
  opacity: 0;
  transform: translate3d(0, 18px, 0) scale(0.972);
}

.floating-shell-expanded.floating-shell-dragging {
  transform: translate3d(0, 0, 0) scale(0.985);
}

.floating-shell-expanded-hidden.floating-shell-dragging {
  transform: translate3d(0, 18px, 0) scale(0.958);
}

.logo-orb-hero {
  transition: var(--transition-logo-hero);
  will-change: transform, opacity;
}

.logo-orb {
  border: 1px solid var(--border);
  background: var(--card);
}

.collapsed-layer-hidden .logo-orb-hero {
  opacity: 0;
  transform: translate3d(-134px, -82px, 0) scale(0.44);
}

.logo-orb-image {
  position: relative;
  z-index: 1;
  transition: var(--transition-logo);
}

.collapsed-layer-hidden .logo-orb-image {
  opacity: 0.42;
  transform: scale(0.9) rotate(-4deg);
}

.status-orb-busy {
  border-color: var(--ring);
  background: var(--muted);
}

.status-orb-face {
  transition: var(--transition-status-face);
  will-change: opacity, transform;
}

.status-orb-logo {
  opacity: 1;
  transform: scale(1);
}

.status-orb-active {
  opacity: 0;
  transform: scale(0.64) rotate(-12deg);
}

.status-orb-busy .status-orb-logo {
  opacity: 0;
  transform: scale(0.54) rotate(-10deg);
}

.status-orb-busy .status-orb-active {
  opacity: 1;
  transform: scale(1);
}

.collapsed-layer-hidden .busy-orbit-ring,
.status-orb-idle .busy-orbit-ring {
  animation-play-state: paused;
}

.status-orb-logo-image {
  transition: var(--transition-status-logo);
}

.status-orb-busy .status-orb-logo-image {
  opacity: 0.4;
  transform: scale(0.88) rotate(-4deg);
}

.status-orb-orbit-shell {
  border: 1px solid var(--border);
  background: var(--card);
}

.status-orb-count-shell {
  background: var(--primary);
}

.status-orb-count {
  color: var(--primary-foreground);
}

.busy-orbit-ring {
  position: absolute;
  inset: 0;
  border-radius: 9999px;
  border: 1px solid var(--border);
  border-top-color: var(--ring);
  animation: spin 1s linear infinite;
}

.panel-header,
.panel-list,
.session-row {
  opacity: 1;
  transform: translate3d(0, 0, 0) scale(1);
}

.panel-header,
.panel-list {
  transition: var(--transition-panel);
}

.floating-shell-expanded-hidden .panel-header {
  opacity: 0;
  transform: translate3d(0, -10px, 0) scale(0.986);
}

.floating-shell-expanded-hidden .panel-list {
  opacity: 0;
  transform: translate3d(0, 14px, 0) scale(0.992);
}

.panel-close {
  color: var(--muted-foreground);
  border: 1px solid var(--border);
  background: var(--card);
}

.panel-close:hover {
  color: var(--foreground);
  border-color: var(--ring);
  background: var(--accent);
}

.panel-title {
  color: var(--foreground);
}

.panel-meta {
  color: var(--muted-foreground);
}

.live-chip {
  border: 1px solid var(--border);
  background: var(--muted);
  color: var(--foreground);
}

.live-chip-dot {
  background: currentColor;
}

.empty-panel {
  color: var(--muted-foreground);
  border: 1px solid var(--border);
  background: var(--muted);
}

.session-row {
  transition: var(--transition-session);
}

.floating-shell-expanded-hidden .session-row {
  opacity: 0;
  transform: translate3d(0, 14px, 0) scale(0.985);
}

.panel-list {
  scrollbar-width: thin;
  scrollbar-color: var(--border) transparent;
}

.panel-list::-webkit-scrollbar {
  width: 8px;
}

.panel-list::-webkit-scrollbar-thumb {
  border-radius: 9999px;
  background: var(--border);
}

.panel-list::-webkit-scrollbar-track {
  background: transparent;
}

@keyframes spin {
  from {
    transform: rotate(0deg);
  }

  to {
    transform: rotate(360deg);
  }
}

@media (prefers-reduced-motion: reduce) {
  .busy-orbit-ring {
    animation: none;
  }

  .collapsed-layer,
  .floating-shell,
  .panel-header,
  .panel-list,
  .session-row,
  .logo-orb-hero,
  .logo-orb-image,
  .status-orb-face,
  .status-orb-logo-image {
    transition-duration: 1ms !important;
    transition-delay: 0ms !important;
    animation-duration: 1ms !important;
  }
}
</style>
