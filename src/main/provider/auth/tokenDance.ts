import { createHash, randomBytes } from 'node:crypto'
import { shell } from 'electron'
import { TOKENDANCE_APP_URL } from '../defaults'
import { startOAuthLoopbackCallbackSession } from './oauthLoopbackCallback'

/** TokenDance issues an ordinary API key. No refresh token or OAuth session is retained. */
export async function createTokenDanceKey(
  signal: AbortSignal,
  checkTarget: () => void
): Promise<string> {
  const verifier = randomBytes(32).toString('base64url')
  const state = randomBytes(32).toString('base64url')
  const session = await startOAuthLoopbackCallbackSession({
    expectedState: state,
    path: '/tokendance/callback',
    redirectHost: '127.0.0.1',
    validateParameters(params) {
      if (params.getAll('state').length !== 1 || params.getAll('code').length > 1) {
        throw new Error('Ambiguous TokenDance callback')
      }
    }
  })
  let cancel: () => void = () => {}
  try {
    signal.throwIfAborted()
    const cancelled = new Promise<never>((_, reject) => {
      cancel = () => reject(signal.reason)
      signal.addEventListener('abort', cancel, { once: true })
    })
    // The portal preserves the callback query, then appends code or error.
    const callback = new URL(session.redirectUri)
    callback.searchParams.set('state', state)
    const auth = new URL('https://tokendance.space/auth')
    auth.searchParams.set('key_name', 'DeepChat')
    auth.searchParams.set('app_url', TOKENDANCE_APP_URL)
    auth.searchParams.set('callback_url', callback.href)
    auth.searchParams.set(
      'code_challenge',
      createHash('sha256').update(verifier).digest('base64url')
    )
    auth.searchParams.set('code_challenge_method', 'S256')
    const [{ code }] = await Promise.race([
      Promise.all([session.waitForCallback(), shell.openExternal(auth.href)]),
      cancelled
    ])
    signal.throwIfAborted()
    checkTarget()
    const response = await fetch('https://tokendance.space/portal/api/v1/auth/keys', {
      method: 'POST',
      redirect: 'error',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ code, code_verifier: verifier, code_challenge_method: 'S256' }),
      signal: AbortSignal.any([signal, AbortSignal.timeout(30_000)])
    })
    if (!response.ok) throw new Error('TokenDance key exchange failed')
    const payload = await response.json()
    if (typeof payload?.key !== 'string' || !payload.key.trim() || /\s/.test(payload.key)) {
      throw new Error('TokenDance did not return a valid key')
    }
    return payload.key
  } finally {
    signal.removeEventListener('abort', cancel)
    session.close()
  }
}
