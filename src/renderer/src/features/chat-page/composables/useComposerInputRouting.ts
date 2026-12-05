import { useEventListener } from '@vueuse/core'
import type { Ref } from 'vue'
import { hasInteractiveKeyboardFocus, isEditableKeyboardTarget } from '@/lib/keyboardFocus'
import {
  resolveComposerKeydownIntent,
  shouldRouteComposerPaste
} from '../model/composerInputRouting'

export type ComposerInputHandle = {
  focusInput?: () => void
  focusAndInsertText?: (text: string) => void
  focusAndPaste?: (event: ClipboardEvent) => void
}

type UseComposerInputRoutingOptions = {
  isEnabled: () => boolean
  chatInputRef: Ref<ComposerInputHandle | null>
}

export function useComposerInputRouting(options: UseComposerInputRoutingOptions): void {
  useEventListener(
    window,
    'paste',
    (event: ClipboardEvent) => {
      const activeElement = document.activeElement
      if (
        !shouldRouteComposerPaste(event, {
          isEnabled: options.isEnabled(),
          isEditableTarget: isEditableKeyboardTarget(activeElement),
          hasInteractiveFocus: hasInteractiveKeyboardFocus(activeElement)
        })
      ) {
        return
      }

      options.chatInputRef.value?.focusAndPaste?.(event)
      if (event.defaultPrevented) {
        event.stopPropagation()
      }
    },
    { capture: true }
  )

  useEventListener(window, 'keydown', (event: KeyboardEvent) => {
    const intent = resolveComposerKeydownIntent(event, {
      isEnabled: options.isEnabled(),
      isEditableTarget: isEditableKeyboardTarget(event.target),
      hasInteractiveFocus: hasInteractiveKeyboardFocus(event.target)
    })

    if (intent.kind === 'ignore') {
      return
    }

    const chatInput = options.chatInputRef.value
    if (!chatInput?.focusInput) {
      return
    }

    if (intent.kind === 'focus-only') {
      chatInput.focusInput()
      return
    }

    event.preventDefault()
    if (chatInput.focusAndInsertText) {
      chatInput.focusAndInsertText(intent.text)
      return
    }

    chatInput.focusInput()
  })
}
