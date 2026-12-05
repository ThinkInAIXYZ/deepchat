const EDITABLE_SELECTOR = [
  'input',
  'textarea',
  'select',
  '[contenteditable]:not([contenteditable="false"])',
  '[role="textbox"]'
].join(', ')

const INTERACTIVE_SELECTOR = [
  'button',
  'a[href]',
  'summary',
  '[role="button"]',
  '[role="link"]',
  '[role="menuitem"]',
  '[role="menuitemcheckbox"]',
  '[role="menuitemradio"]',
  '[role="option"]',
  '[role="tab"]',
  '[role="checkbox"]',
  '[role="radio"]',
  '[role="switch"]',
  '[role="slider"]',
  '[role="combobox"]',
  '[role="listbox"]',
  '[role="menu"]',
  '[role="menubar"]',
  '[role="toolbar"]',
  '[role="dialog"]',
  '[role="alertdialog"]',
  '[data-slot="dialog-content"]',
  '[data-slot="alert-dialog-content"]',
  '[data-reka-popper-content-wrapper]',
  '[data-radix-popper-content-wrapper]'
].join(', ')

function resolveElement(target: EventTarget | null): Element | null {
  if (target instanceof Element) {
    return target
  }

  return document.activeElement
}

export function isEditableKeyboardTarget(target: EventTarget | null): boolean {
  return Boolean(resolveElement(target)?.closest(EDITABLE_SELECTOR))
}

export function hasInteractiveKeyboardFocus(target: EventTarget | null): boolean {
  return Boolean(resolveElement(target)?.closest(INTERACTIVE_SELECTOR))
}
