import { paths } from './assets/tabler-outline.js'

// The views use Lucide-style names. The values below are original Tabler outline names.
const aliases = {
  'app-window': 'browser',
  'at-sign': 'at',
  attach: 'paperclip',
  blocks: 'layout-grid',
  'book-open': 'book',
  bot: 'robot',
  'chevrons-up-down': 'selector',
  'circle-alert': 'alert-circle',
  'circle-check-big': 'circle-check',
  'circle-gauge': 'dashboard',
  'circle-help': 'help-circle',
  'circle-stop': 'player-stop',
  'code-2': 'code',
  ellipsis: 'dots',
  'ellipsis-vertical': 'dots-vertical',
  'file-pen-line': 'file-pencil',
  'file-plus-2': 'file-plus',
  'folder-kanban': 'layout-board',
  'folder-tree': 'folders',
  image: 'photo',
  info: 'info-circle',
  layers: 'stack-2',
  'layers-3': 'stack-3',
  'list-checks': 'list-check',
  'list-filter': 'filter',
  'list-ordered': 'list-numbers',
  'list-plus': 'playlist-add',
  'loader-circle': 'loader-2',
  'maximize-2': 'arrows-maximize',
  'messages-square': 'messages',
  'message-square': 'message',
  'message-square-plus': 'message-plus',
  mic: 'microphone',
  'minimize-2': 'arrows-minimize',
  model: 'cube',
  monitor: 'device-desktop',
  'more-horizontal': 'dots',
  'more-vertical': 'dots-vertical',
  'mouse-pointer-2': 'pointer',
  'panel-bottom': 'layout-bottombar',
  'panel-left': 'layout-sidebar',
  'panel-left-close': 'layout-sidebar-left-collapse',
  'panel-left-open': 'layout-sidebar-left-expand',
  'panel-right': 'layout-sidebar-right',
  'panel-right-close': 'layout-sidebar-right-collapse',
  'panel-right-open': 'layout-sidebar-right-expand',
  'panels-top-left': 'layout-dashboard',
  play: 'player-play',
  'plug-zap': 'plug-connected',
  'refresh-cw': 'refresh',
  'rotate-ccw': 'restore',
  save: 'device-floppy',
  'send-horizontal': 'send-2',
  'settings-2': 'adjustments-horizontal',
  'sliders-horizontal': 'adjustments-horizontal',
  'square-pen': 'edit',
  'square-terminal': 'terminal-2',
  stop: 'player-stop',
  'thumbs-down': 'thumb-down',
  'thumbs-up': 'thumb-up',
  'trash-2': 'trash',
  'triangle-alert': 'alert-triangle',
  'user-round': 'user',
  workflow: 'hierarchy-2',
  workspace: 'folders',
  wrench: 'tool'
}

export function icon(name, size = 16) {
  const key =
    typeof name === 'string'
      ? name
          .replace(/([a-z0-9])([A-Z])/g, '$1-$2')
          .replace(/([a-zA-Z])(\d+)/g, '$1-$2')
          .toLowerCase()
      : ''
  const mapped = Object.hasOwn(aliases, key) ? aliases[key] : key
  const source = Object.hasOwn(paths, mapped) ? mapped : 'help-circle'
  const dimension = Number.isFinite(size) && size > 0 ? size : 16
  const shape = paths[source].map((d) => `<path d="${d}"/>`).join('')
  return `<svg xmlns="http://www.w3.org/2000/svg" class="mock-icon" data-icon="${source}" aria-hidden="true" focusable="false" width="${dimension}" height="${dimension}" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round">${shape}</svg>`
}
