import { effect, Overlay, signal, Text, token, View } from 'nsh'
import { Button as BaseButton, Toast as BaseToast, ToastStack } from 'nsh/base'
import { currentWindow, focusedWindow, windows } from 'nsh/desktop'
import { nativeMaterialEnabled, nativePopoverGlassStyle, nativePopoverMacos } from '../stores/app'
import { Icon, type IconName } from './Icon'

export type ToastTone = 'default' | 'success' | 'warning' | 'error' | 'info'

export interface ToastAction {
  label: string
  onPress: () => void
}

export interface ToastMessage {
  id: string
  title: string
  description?: string
  tone: ToastTone
  action?: ToastAction
  windowId?: string
}

export interface ToastViewportProps {
  windowId?: string
  modalLayer?: boolean
  modalHostId?: string
}

const toasts = signal<ToastMessage[]>([])
const lastFocusedWindowId = signal<string>('main')
const modalHostStacks = signal<Record<string, string[]>>({})
const windowOpenPredicates = new Map<string, () => boolean>()
const mountedViewportCounts = new Map<string, number>()
const toastTimers = new Map<string, ReturnType<typeof setTimeout>>()
let nextToastSeq = 1

function safeFocusedWindowId(): string | null {
  try {
    const id = focusedWindow()?.id?.trim()
    return id || null
  } catch {
    return null
  }
}

function safeCurrentWindowId(): string | null {
  try {
    const id = currentWindow()?.id?.trim()
    return id || null
  } catch {
    return null
  }
}

function safeOpenWindowIds(): string[] | null {
  try {
    const open = windows()
    if (!Array.isArray(open) || open.length === 0) return null
    return open.map((w) => w.id).filter(Boolean)
  } catch {
    return null
  }
}

function isToastWindowAvailable(windowId: string): boolean {
  if (windowId === 'main') return true
  const predicate = windowOpenPredicates.get(windowId)
  if (predicate) {
    return Boolean(predicate())
  }
  const openIds = safeOpenWindowIds()
  if (openIds !== null) {
    return openIds.includes(windowId)
  }
  return (mountedViewportCounts.get(windowId) ?? 0) > 0
}

function resolveTargetWindowId(explicitWindowId?: string): string {
  const candidate =
    explicitWindowId?.trim() || safeFocusedWindowId() || lastFocusedWindowId() || 'main'
  return isToastWindowAvailable(candidate) ? candidate : 'main'
}

export function registerToastWindowOpenState(windowId: string, isOpen: () => boolean): void {
  const trimmed = windowId.trim()
  if (!trimmed) return
  windowOpenPredicates.set(trimmed, isOpen)
}

export function setActiveToastWindow(windowId: string): void {
  const trimmed = windowId.trim()
  if (!trimmed) return
  if (lastFocusedWindowId() !== trimmed) {
    lastFocusedWindowId.set(trimmed)
  }
}

export function dismissToastsForWindow(windowId: string): void {
  const trimmed = windowId.trim()
  if (!trimmed) return
  toasts.update((list) => {
    let changed = false
    const next: ToastMessage[] = []
    for (const item of list) {
      if ((item.windowId ?? 'main') === trimmed) {
        clearToastTimer(item.id)
        changed = true
      } else {
        next.push(item)
      }
    }
    return changed ? next : list
  })
  if (trimmed !== 'main' && lastFocusedWindowId() === trimmed) {
    lastFocusedWindowId.set('main')
  }
}

export function setModalDialogToastHost(
  windowId: string,
  active: boolean,
  hostId = '__default__'
): void {
  const trimmed = windowId.trim() || 'main'
  const current = modalHostStacks()[trimmed] ?? []
  if (active) {
    if (current.at(-1) === hostId) return
    modalHostStacks.update((map) => {
      const rest = (map[trimmed] ?? []).filter((id) => id !== hostId)
      return { ...map, [trimmed]: [...rest, hostId] }
    })
  } else {
    if (!current.includes(hostId)) return
    modalHostStacks.update((map) => {
      const rest = (map[trimmed] ?? []).filter((id) => id !== hostId)
      if (rest.length === 0) {
        const next = { ...map }
        delete next[trimmed]
        return next
      }
      return { ...map, [trimmed]: rest }
    })
  }
}

export function hasModalDialogToastHost(windowId: string): boolean {
  const trimmed = windowId.trim() || 'main'
  return (modalHostStacks()[trimmed]?.length ?? 0) > 0
}

function clearToastTimer(id: string): void {
  const timer = toastTimers.get(id)
  if (timer !== undefined) {
    clearTimeout(timer)
    toastTimers.delete(id)
  }
}

export function pushToast(options: {
  title: string
  description?: string
  tone?: ToastTone
  durationMs?: number
  action?: ToastAction
  windowId?: string
}): string {
  const id = `toast-${nextToastSeq++}`
  const targetWindowId = resolveTargetWindowId(options.windowId)
  const item: ToastMessage = {
    id,
    title: options.title,
    description: options.description,
    tone: options.tone ?? 'default',
    action: options.action,
    windowId: targetWindowId
  }
  toasts.update((list) => {
    const sameWindow = list.filter((entry) => (entry.windowId ?? 'main') === targetWindowId)
    const otherWindows = list.filter((entry) => (entry.windowId ?? 'main') !== targetWindowId)
    const evicted = sameWindow.length >= 5 ? sameWindow.slice(0, sameWindow.length - 4) : []
    for (const old of evicted) {
      clearToastTimer(old.id)
    }
    return [...otherWindows, ...sameWindow.slice(-4), item]
  })
  const duration = options.durationMs ?? 3500
  if (duration > 0) {
    const timer = setTimeout(() => dismissToast(id), duration)
    toastTimers.set(id, timer)
  }
  return id
}

export function dismissToast(id: string): void {
  clearToastTimer(id)
  toasts.update((list) => list.filter((item) => item.id !== id))
}

export function clearToasts(): void {
  for (const timer of toastTimers.values()) {
    clearTimeout(timer)
  }
  toastTimers.clear()
  toasts.set([])
}

export function getActiveToasts(): ToastMessage[] {
  return toasts()
}

function toneIcon(tone: ToastTone): IconName {
  switch (tone) {
    case 'success':
      return 'check-circle-2'
    case 'warning':
      return 'alert-triangle'
    case 'error':
      return 'alert-circle'
    default:
      return 'info'
  }
}

function toneColor(tone: ToastTone): string {
  switch (tone) {
    case 'success':
      return token('success')
    case 'warning':
      return token('warning')
    case 'error':
      return token('destructive')
    case 'info':
      return token('info')
    default:
      return token('foreground')
  }
}

export function ToastViewport(props: ToastViewportProps) {
  const enclosingWindowId = safeCurrentWindowId() ?? 'main'
  const viewportWindowId = () => props.windowId?.trim() || enclosingWindowId

  effect(() => {
    if (props.modalLayer) return
    const winId = viewportWindowId()
    mountedViewportCounts.set(winId, (mountedViewportCounts.get(winId) ?? 0) + 1)
    return () => {
      const next = (mountedViewportCounts.get(winId) ?? 1) - 1
      if (next <= 0) mountedViewportCounts.delete(winId)
      else mountedViewportCounts.set(winId, next)
    }
  })

  const windowToasts = () => {
    const winId = viewportWindowId()
    return toasts().filter((item) => (item.windowId ?? 'main') === winId)
  }

  const isSuppressed = () => {
    const winId = viewportWindowId()
    const stack = modalHostStacks()[winId] ?? []
    if (props.modalLayer) {
      if (props.modalHostId) {
        return stack.at(-1) !== props.modalHostId
      }
      return false
    }
    return stack.length > 0
  }

  return (
    <If when={!isSuppressed() && windowToasts().length > 0}>
      <Overlay
        testID="toast-viewport"
        class="inset-0 pointer-events-none justify-end items-end p-4"
      >
        <ToastStack
          testID="toast-stack"
          placement="bottomRight"
          class="w-80 max-w-full pointer-events-auto"
          onCancel={() => {
            const latest = windowToasts().at(-1)
            if (latest) dismissToast(latest.id)
          }}
        >
          <Each of={windowToasts()}>
            {(item) => (
              <BaseToast
                testID="toast-viewport-card"
                accessibilityLabel={
                  item().description ? `${item().title}. ${item().description}` : item().title
                }
                transitionStatus="present"
                onDismissRequest={() => dismissToast(item().id)}
                macos={nativePopoverMacos()}
                class={
                  nativeMaterialEnabled()
                    ? 'w-full rounded-xl border p-3 shadow-md transition-[opacity,transform] duration-200 ease-out'
                    : 'w-full rounded-lg border border-border bg-card p-3 shadow-md transition-[opacity,transform] duration-200 ease-out'
                }
                style={nativePopoverGlassStyle(12)}
                startingClass="opacity-0 translate-y-2"
                endingClass="opacity-0 translate-y-1"
              >
                <View class="flex-row items-start gap-2.5">
                  <View class="shrink-0 pt-0.5">
                    <Icon name={toneIcon(item().tone)} size={16} color={toneColor(item().tone)} />
                  </View>
                  <View class="flex-1 min-w-0 gap-0.5">
                    <Text class="text-sm font-medium text-card-foreground">{item().title}</Text>
                    <If when={Boolean(item().description)}>
                      <Text class="text-xs text-muted-foreground">{item().description}</Text>
                    </If>
                    <If when={Boolean(item().action)}>
                      <View class="pt-1 flex-row">
                        <BaseButton
                          testID="toast-action-btn"
                          onPress={() => {
                            const act = item().action
                            dismissToast(item().id)
                            act?.onPress()
                          }}
                          class="px-2 py-0.5 rounded bg-primary/10 hover:bg-primary/20"
                        >
                          <Text class="text-xs font-medium text-primary">
                            {item().action?.label ?? ''}
                          </Text>
                        </BaseButton>
                      </View>
                    </If>
                  </View>
                  <BaseButton
                    testID="toast-dismiss-btn"
                    accessibilityLabel="Dismiss notification"
                    onPress={() => dismissToast(item().id)}
                    class="shrink-0 p-0.5 rounded hover:bg-accent"
                  >
                    <Icon name="x" size={14} />
                  </BaseButton>
                </View>
              </BaseToast>
            )}
          </Each>
        </ToastStack>
      </Overlay>
    </If>
  )
}
