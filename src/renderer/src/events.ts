export { FLOATING_BUTTON_EVENTS } from '@shared/floatingButtonChannels'

export const CONFIG_EVENTS = {
  PROVIDER_CHANGED: 'config:provider-changed',
  PROVIDER_ATOMIC_UPDATE: 'config:provider-atomic-update',
  PROVIDER_BATCH_UPDATE: 'config:provider-batch-update',
  SETTING_CHANGED: 'config:setting-changed'
}

export const SETTINGS_EVENTS = {
  READY: 'settings:ready',
  NAVIGATE: 'settings:navigate',
  CHECK_FOR_UPDATES: 'settings:check-for-updates',
  PROVIDER_INSTALL: 'settings:provider-install'
}

export const DEV_EVENTS = {
  START_GUIDED_ONBOARDING: 'dev:start-guided-onboarding'
}

export const DEEPLINK_EVENTS = {
  PROTOCOL_RECEIVED: 'deeplink:protocol-received',
  START: 'deeplink:start',
  MCP_INSTALL: 'deeplink:mcp-install'
}

export const SHORTCUT_EVENTS = {
  CREATE_NEW_CONVERSATION: 'shortcut:create-new-conversation',
  TOGGLE_SPOTLIGHT: 'shortcut:toggle-spotlight',
  TOGGLE_SIDEBAR: 'shortcut:toggle-sidebar',
  TOGGLE_WORKSPACE: 'shortcut:toggle-workspace',
  TOGGLE_TERMINAL: 'shortcut:toggle-terminal',
  GO_SETTINGS: 'shortcut:go-settings',
  CLEAN_CHAT_HISTORY: 'shortcut:clean-chat-history',
  DELETE_CONVERSATION: 'shortcut:delete-conversation'
}

export const THREAD_VIEW_EVENTS = {
  TOGGLE: 'thread-view:toggle'
}

export const TAB_EVENTS = {
  CONTENT_UPDATED: 'tab:content-updated',
  STATE_CHANGED: 'tab:state-changed',
  VISIBILITY_CHANGED: 'tab:visibility-changed'
}

export const WORKSPACE_EVENTS = {
  INSERT_REFERENCE_REQUESTED: 'workspace:insert-reference-requested'
}
