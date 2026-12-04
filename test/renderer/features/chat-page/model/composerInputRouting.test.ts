import { describe, expect, it } from 'vitest'
import {
  resolveComposerKeydownIntent,
  shouldRouteComposerPaste,
  type ComposerInputRoutingContext
} from '@/features/chat-page/model/composerInputRouting'

const ENABLED_CONTEXT: ComposerInputRoutingContext = {
  isEnabled: true,
  isEditableTarget: false,
  hasInteractiveFocus: false
}

describe('shouldRouteComposerPaste', () => {
  it.each([{ isEnabled: false }, { isEditableTarget: true }, { hasInteractiveFocus: true }])(
    'does not route paste when blocked by %j',
    (context) => {
      expect(
        shouldRouteComposerPaste({ defaultPrevented: false }, { ...ENABLED_CONTEXT, ...context })
      ).toBe(false)
    }
  )
})

function keyEvent(init: Partial<KeyboardEvent> & { key: string }): KeyboardEvent {
  return {
    defaultPrevented: false,
    metaKey: false,
    ctrlKey: false,
    altKey: false,
    isComposing: false,
    keyCode: 0,
    ...init
  } as KeyboardEvent
}

function resolve(
  init: Partial<KeyboardEvent> & { key: string },
  context: Partial<ComposerInputRoutingContext> = {}
) {
  return resolveComposerKeydownIntent(keyEvent(init), { ...ENABLED_CONTEXT, ...context })
}

describe('resolveComposerKeydownIntent', () => {
  it('leaves shortcut chords to the platform', () => {
    expect(resolve({ key: 'c', metaKey: true })).toEqual({ kind: 'ignore' })
    expect(resolve({ key: 'v', ctrlKey: true })).toEqual({ kind: 'ignore' })
    expect(resolve({ key: 'f', altKey: true })).toEqual({ kind: 'ignore' })
    expect(resolve({ key: 'Shift' })).toEqual({ kind: 'ignore' })
  })
})
