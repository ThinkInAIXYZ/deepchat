import { effectScope, ref, type EffectScope } from 'vue'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { useComposerInputRouting } from '@/features/chat-page/composables/useComposerInputRouting'

function createHarness(handle: Record<string, unknown> | null = null) {
  const chatInputRef = ref<any>(handle)
  const focusInput = vi.fn()
  const focusAndInsertText = vi.fn()
  const focusAndPaste = vi.fn()
  chatInputRef.value = handle ?? { focusInput, focusAndInsertText, focusAndPaste }

  const scope: EffectScope = effectScope()
  const isEnabled = ref(true)
  scope.run(() => {
    useComposerInputRouting({ isEnabled: () => isEnabled.value, chatInputRef })
  })

  return { scope, chatInputRef, focusInput, focusAndInsertText, focusAndPaste, isEnabled }
}

describe('useComposerInputRouting', () => {
  let harness: ReturnType<typeof createHarness> | null = null

  beforeEach(() => {
    vi.clearAllMocks()
  })

  afterEach(() => {
    harness?.scope.stop()
    harness = null
    document.body.innerHTML = ''
  })

  it.each([
    '<input>',
    '<textarea>',
    '<div contenteditable="true" tabindex="0"></div>',
    '<button>Copy</button>',
    '<div role="dialog"><div tabindex="0"></div></div>'
  ])('keeps paste with the focused control: %s', (markup) => {
    harness = createHarness()
    document.body.innerHTML = markup
    const control = (document.querySelector('[tabindex]') ??
      document.body.firstElementChild) as HTMLElement
    control.focus()

    control.dispatchEvent(new Event('paste', { bubbles: true, cancelable: true }))
    // Clipboard events may target the selection outside the focused control.
    document.body.dispatchEvent(new Event('paste', { bubbles: true, cancelable: true }))

    expect(harness.focusAndPaste).not.toHaveBeenCalled()
    expect(document.activeElement).toBe(control)
  })

  it('leaves handled pastes and unavailable composers alone', () => {
    harness = createHarness()
    const handled = new Event('paste', { cancelable: true })
    handled.preventDefault()
    window.dispatchEvent(handled)
    expect(harness.focusAndPaste).not.toHaveBeenCalled()

    harness.isEnabled.value = false
    window.dispatchEvent(new Event('paste'))
    expect(harness.focusAndPaste).not.toHaveBeenCalled()

    harness.isEnabled.value = true
    harness.chatInputRef.value = null
    const event = new Event('paste', { cancelable: true })
    window.dispatchEvent(event)
    expect(event.defaultPrevented).toBe(false)
  })
})
