import { afterEach, describe, expect, it } from 'vitest'
import { hasInteractiveKeyboardFocus, isEditableKeyboardTarget } from '@/lib/keyboardFocus'

function mountMarkup(html: string): HTMLElement {
  const host = document.createElement('div')
  host.innerHTML = html
  document.body.appendChild(host)
  return host
}

describe('keyboardFocus', () => {
  afterEach(() => {
    document.body.innerHTML = ''
  })

  describe('isEditableKeyboardTarget', () => {
    it('matches every editable contenteditable form, including the editor surface', () => {
      const host = mountMarkup(
        '<div contenteditable="true"></div><div contenteditable=""></div>' +
          '<div contenteditable="plaintext-only"></div>' +
          '<div role="textbox" data-testid="chat-input-contenteditable"></div>'
      )

      for (const element of Array.from(host.children)) {
        expect(isEditableKeyboardTarget(element)).toBe(true)
      }
    })

    it('falls back to the active element when the target is not an element', () => {
      const host = mountMarkup('<input id="search" />')
      const input = host.querySelector<HTMLInputElement>('#search')
      input?.focus()

      expect(isEditableKeyboardTarget(null)).toBe(true)
    })
  })

  describe('hasInteractiveKeyboardFocus', () => {
    it('falls back to the active element when the target is not an element', () => {
      const host = mountMarkup('<button id="action"></button>')
      const button = host.querySelector<HTMLButtonElement>('#action')
      button?.focus()

      expect(hasInteractiveKeyboardFocus(null)).toBe(true)
    })
  })
})
