export type ComposerKeydownIntent =
  | { kind: 'ignore' }
  | { kind: 'focus-only' }
  | { kind: 'focus-and-insert'; text: string }

export type ComposerInputRoutingContext = {
  isEnabled: boolean
  isEditableTarget: boolean
  hasInteractiveFocus: boolean
}

export function shouldRouteComposerPaste(
  event: Pick<ClipboardEvent, 'defaultPrevented'>,
  context: ComposerInputRoutingContext
): boolean {
  return (
    !event.defaultPrevented &&
    context.isEnabled &&
    !context.isEditableTarget &&
    !context.hasInteractiveFocus
  )
}

function isControlCharacter(key: string): boolean {
  const code = key.charCodeAt(0)
  return code <= 0x1f || code === 0x7f
}

export function resolveComposerKeydownIntent(
  event: KeyboardEvent,
  context: ComposerInputRoutingContext
): ComposerKeydownIntent {
  if (event.defaultPrevented) {
    return { kind: 'ignore' }
  }

  if (event.metaKey || event.ctrlKey || event.altKey) {
    return { kind: 'ignore' }
  }

  if (context.isEditableTarget || context.hasInteractiveFocus) {
    return { kind: 'ignore' }
  }

  if (!context.isEnabled) {
    return { kind: 'ignore' }
  }

  if (
    event.isComposing ||
    event.keyCode === 229 ||
    event.key === 'Process' ||
    event.key === 'Dead'
  ) {
    return { kind: 'focus-only' }
  }

  if (event.key.length !== 1 || isControlCharacter(event.key)) {
    return { kind: 'ignore' }
  }

  return { kind: 'focus-and-insert', text: event.key }
}
