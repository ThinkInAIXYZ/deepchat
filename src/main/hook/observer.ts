import type { HookEventName } from '@shared/hooksNotifications'
import type { HookEvent } from './events'

export interface HookObserver {
  isObserved(event: HookEventName): boolean

  notify(event: HookEvent): void
}
