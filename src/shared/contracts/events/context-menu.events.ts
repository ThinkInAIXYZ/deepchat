import { defineEventContract, type } from '../common'

export const contextMenuTranslateRequestedEvent = defineEventContract({
  name: 'contextMenu.translateRequested',
  payload: type<{
    text: string
    x?: number
    y?: number
  }>()
})

export const contextMenuAskAiRequestedEvent = defineEventContract({
  name: 'contextMenu.askAiRequested',
  payload: type<{ text: string }>()
})
