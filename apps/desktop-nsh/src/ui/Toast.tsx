import { Overlay, signal, Text, token, View } from 'nsh'
import { Button as BaseButton, Toast as BaseToast, ToastStack } from 'nsh/base'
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
}

const toasts = signal<ToastMessage[]>([])
const toastTimers = new Map<string, ReturnType<typeof setTimeout>>()
let nextToastSeq = 1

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
}): string {
  const id = `toast-${nextToastSeq++}`
  const item: ToastMessage = {
    id,
    title: options.title,
    description: options.description,
    tone: options.tone ?? 'default',
    action: options.action
  }
  toasts.update((list) => {
    const evicted = list.length >= 5 ? list.slice(0, list.length - 4) : []
    for (const old of evicted) {
      clearToastTimer(old.id)
    }
    return [...list.slice(-4), item]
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

export function ToastViewport() {
  return (
    <If when={toasts().length > 0}>
      <Overlay
        testID="toast-viewport"
        class="inset-0 pointer-events-none justify-end items-end p-4"
      >
        <ToastStack
          testID="toast-stack"
          placement="bottomRight"
          class="w-80 max-w-full pointer-events-auto"
          onCancel={() => {
            const latest = toasts().at(-1)
            if (latest) dismissToast(latest.id)
          }}
        >
          <Each of={toasts()}>
            {(item) => (
              <BaseToast
                testID="toast-viewport-card"
                accessibilityLabel={
                  item().description ? `${item().title}. ${item().description}` : item().title
                }
                transitionStatus="present"
                onDismissRequest={() => dismissToast(item().id)}
                class="w-full rounded-lg border border-border bg-card p-3 shadow-md transition-[opacity,transform] duration-200 ease-out"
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
