import { View } from 'nsh'

/**
 * Clean, borderless 36px top window drag strip matching DeepChat's AppBar.vue.
 * Hosts only native macOS traffic lights / platform window controls with zero extra chrome.
 */
export function TitleBar() {
  return <View class="h-9 w-full bg-sidebar" />
}
