export type ChatGPTAuthState =
  | 'signed-out'
  | 'pending-browser'
  | 'authenticated'
  | 'plan-disabled'
  | 'reauth-required'
  | 'error'

export type ChatGPTNotice = 'codexRetired'

export type ChatGPTAuthStatus = {
  state: ChatGPTAuthState
  email?: string
  planUsageEnabled: boolean
  storage: 'safeStorage' | 'file' | 'none'
  error?: string
  notices: Record<ChatGPTNotice, boolean>
}

export type ChatGPTLogoutResult = {
  status: ChatGPTAuthStatus
  revocationConfirmed: boolean
}
