export interface HtmlRenderSourceRef {
  conversationId: string
  messageId: string
  blockId: string
}

export interface HtmlRenderSource {
  title: string
  html: string
  panelId?: string
  isCurrent?(): boolean
}
