export interface FloatingButtonConfig {
  enabled: boolean
  position: 'top-left' | 'top-right' | 'bottom-left' | 'bottom-right'
  offset: {
    x: number
    y: number
  }
  size: {
    width: number
    height: number
  }
  alwaysOnTop: boolean
  opacity: number
}

export interface FloatingButtonState {
  isVisible: boolean
  bounds: {
    x: number
    y: number
    width: number
    height: number
  }
}

export interface FloatingButtonEvents {
  'floating-button-clicked': void
  'floating-button-visibility-changed': { visible: boolean }
  'floating-button-position-changed': { x: number; y: number }
}

export const DEFAULT_FLOATING_BUTTON_CONFIG: FloatingButtonConfig = {
  enabled: true,
  position: 'bottom-right',
  offset: {
    x: 20,
    y: 20
  },
  size: {
    width: 60,
    height: 60
  },
  alwaysOnTop: true,
  opacity: 1
}
