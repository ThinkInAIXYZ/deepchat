import { ref } from 'vue'

export type ViewportSizeType = 'desktop' | 'tablet' | 'mobile'

interface ViewportDimensions {
  width: number
  height: number
}

const DEFAULT_DIMENSIONS: Record<Exclude<ViewportSizeType, 'desktop'>, ViewportDimensions> = {
  tablet: { width: 768, height: 1024 },
  mobile: { width: 375, height: 667 }
}

export function useViewportSize() {
  const viewportSize = ref<ViewportSizeType>('desktop')

  const setViewportSize = (size: ViewportSizeType) => {
    viewportSize.value = size
  }

  const getDimensions = (): ViewportDimensions | null => {
    if (viewportSize.value === 'desktop') return null
    return DEFAULT_DIMENSIONS[viewportSize.value]
  }

  return {
    viewportSize,

    setViewportSize,
    getDimensions,

    TABLET_WIDTH: DEFAULT_DIMENSIONS.tablet.width,
    TABLET_HEIGHT: DEFAULT_DIMENSIONS.tablet.height,
    MOBILE_WIDTH: DEFAULT_DIMENSIONS.mobile.width,
    MOBILE_HEIGHT: DEFAULT_DIMENSIONS.mobile.height
  }
}
