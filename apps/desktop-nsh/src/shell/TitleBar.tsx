import { View } from 'nsh'
import { nativeMaterialEnabled } from '../stores/app'

/**
 * Clean, borderless 36px top window drag strip matching DeepChat's AppBar.vue.
 * Hosts only native macOS traffic lights / platform window controls with zero extra chrome.
 */
export function TitleBar() {
  return (
    <View
      class={nativeMaterialEnabled() ? 'h-9 w-full' : 'h-9 w-full bg-sidebar'}
      style={nativeMaterialEnabled() ? { backgroundColor: 'transparent' } : undefined}
    />
  )
}
