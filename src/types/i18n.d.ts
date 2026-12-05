declare module 'vue-i18n' {
  type Messages = import('./merge-locale-messages').MergeLocaleMessages<
    [
      typeof import('../renderer/src/i18n/zh-CN/about.json'),
      typeof import('../renderer/src/i18n/zh-CN/artifacts.json'),
      typeof import('../renderer/src/i18n/zh-CN/chat.json'),
      typeof import('../renderer/src/i18n/zh-CN/chatgpt.json'),
      typeof import('../renderer/src/i18n/zh-CN/common.json'),
      typeof import('../renderer/src/i18n/zh-CN/components.json'),
      typeof import('../renderer/src/i18n/zh-CN/contextMenu.json'),
      typeof import('../renderer/src/i18n/zh-CN/dialog.json'),
      typeof import('../renderer/src/i18n/zh-CN/image.json'),
      typeof import('../renderer/src/i18n/zh-CN/mcp.json'),
      typeof import('../renderer/src/i18n/zh-CN/model.json'),
      typeof import('../renderer/src/i18n/zh-CN/plan.json'),
      typeof import('../renderer/src/i18n/zh-CN/promptSetting.json'),
      typeof import('../renderer/src/i18n/zh-CN/routes.json'),
      typeof import('../renderer/src/i18n/zh-CN/settings.json'),
      typeof import('../renderer/src/i18n/zh-CN/sync.json'),
      typeof import('../renderer/src/i18n/zh-CN/tapeInspector.json'),
      typeof import('../renderer/src/i18n/zh-CN/thread.json'),
      typeof import('../renderer/src/i18n/zh-CN/toolCall.json'),
      typeof import('../renderer/src/i18n/zh-CN/traceDialog.json'),
      typeof import('../renderer/src/i18n/zh-CN/update.json'),
      typeof import('../renderer/src/i18n/zh-CN/welcome.json')
    ]
  >

  interface DefineLocaleMessage extends Messages {}
  export type { DefineLocaleMessage }
}
