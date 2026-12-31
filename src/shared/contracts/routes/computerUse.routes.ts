import { defineRouteContract, type } from '../common'

type ComputerUsePreviewSurface = 'native-overlay' | 'renderer-canvas' | 'none'

export const computerUseSetPreviewModeRoute = defineRouteContract({
  name: 'computerUse.setPreviewMode',
  input: type<{ sessionId: string; mode: 'eligible' | 'suspended' | 'stopped' }>(),
  output: type<{ updated: boolean; surface: ComputerUsePreviewSurface }>()
})

export const computerUseDismissPreviewRoute = defineRouteContract({
  name: 'computerUse.dismissPreview',
  input: type<{ sessionId: string; runId: string }>(),
  output: type<{ dismissed: boolean }>()
})
