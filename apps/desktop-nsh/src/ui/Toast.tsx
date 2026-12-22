import { Overlay, signal, Text, token, View } from 'nsh'
import { Button as BaseButton, Toast as BaseToast, ToastStack } from 'nsh/base'
import { Icon, type IconName } from './Icon'

export type ToastTone = 'default' | 'success' | 'warning' | 'error' | 'info'

export interface ToastMessage {
  id: string
  title: string
  description?: string
  tone: ToastTone
}

const toasts = signal<ToastMessage[]>([])
let nextToastSeq = 1

export function pushToast(options: {
  title: string
  description?: string
  tone?: ToastTone
  durationMs?: number
}): string {
  const id = `toast-${nextToastSeq++}`
  const item: ToastMessage = {
    id,
    title: options.title,
    description: options.description,
    tone: options.tone ?? 'default'
  }
  toasts.update((list) => [...list.slice(-4), item])
  const duration = options.durationMs ?? 3500
  if (duration > 0) {
    setTimeout(() => dismissToast(id), duration)
  }
  return id
}

export function dismissToast(id: string): void {
  toasts.update((list) => list.filter((item) => item.id !== id))
}

export function clearToasts(): void {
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
      <Overlay class="inset-0 pointer-events-none justify-end items-end p-4">
        <ToastStack placement="bottomRight" class="gap-2 pointer-events-auto">
          <View class="gap-2">
            <Each of={toasts()}>
              {(item) => (
                <BaseToast
                  class="w-80 rounded-lg border border-border bg-card p-3 transition-[opacity,transform] duration-200 ease-out"
                  startingClass="opacity-0 translate-y-2"
                  endingClass="opacity-0 translate-y-1"
                >
                  <View class="flex-row items-start gap-2.5">
                    <Icon name={toneIcon(item().tone)} size={16} color={toneColor(item().tone)} />
                    <View class="flex-1 gap-0.5">
                      <Text class="text-sm font-medium text-card-foreground">{item().title}</Text>
                      <If when={Boolean(item().description)}>
                        <Text class="text-xs text-muted-foreground">{item().description}</Text>
                      </If>
                    </View>
                    <BaseButton
                      accessibilityLabel="Dismiss notification"
                      onPress={() => dismissToast(item().id)}
                      class="p-0.5 rounded hover:bg-accent"
                    >
                      <Icon name="x" size={14} />
                    </BaseButton>
                  </View>
                </BaseToast>
              )}
            </Each>
          </View>
        </ToastStack>
      </Overlay>
    </If>
  )
}
