import { GoogleAuth, type GoogleAuthOptions } from 'google-auth-library'
import type { VERTEX_PROVIDER } from '@shared/types/provider'
import { resolveVertexSettings } from './vertexSettings'

const PUBLISHER_SUFFIX = /\/publishers\/google$/i
const LOCATION_ROOT = /\/projects\/[^/]+\/locations\/([^/]+)$/
// Endpoints are regional resources; global and multi-region (us/eu) locations keep the probe.
const NON_REGIONAL_LOCATIONS = new Set(['global', 'us', 'eu'])

/**
 * Model-independent URL for checking service-account credentials against the configured
 * project and regional location. Returns undefined when the provider uses an express-mode API
 * key, a global or multi-region (us/eu) location, or a custom base URL that is not
 * location-scoped; those keep the model probe.
 */
export function vertexCredentialCheckUrl(provider: VERTEX_PROVIDER): string | undefined {
  const settings = resolveVertexSettings(provider)
  if (settings.apiKey) return undefined
  const root = settings.baseUrl.replace(PUBLISHER_SUFFIX, '')
  const location = LOCATION_ROOT.exec(root)?.[1]
  if (!location || NON_REGIONAL_LOCATIONS.has(location.toLowerCase())) return undefined
  return `${root}/endpoints?pageSize=1`
}

export async function checkVertexCredentials(
  provider: VERTEX_PROVIDER,
  url: string,
  signal?: AbortSignal
): Promise<void> {
  const email = provider.accountClientEmail
  const privateKey = provider.accountPrivateKey
  if (!!email !== !!privateKey) throw new Error('Incomplete Vertex service account')
  const options: GoogleAuthOptions = {
    projectId: provider.projectId || process.env.GOOGLE_VERTEX_PROJECT,
    scopes: ['https://www.googleapis.com/auth/cloud-platform'],
    clientOptions: { transporterOptions: { timeout: 20_000 } },
    ...(email && privateKey
      ? { credentials: { client_email: email, private_key: privateKey } }
      : {})
  }
  const token = await new GoogleAuth(options).getAccessToken()
  signal?.throwIfAborted()
  if (!token) throw new Error('Vertex credential is unavailable')
  const response = await fetch(url, {
    headers: { Authorization: `Bearer ${token}` },
    signal
  })
  if (!response.ok) {
    const detail = (await response.text().catch(() => '')).slice(0, 300)
    throw new Error(`Vertex AI check failed (${response.status})${detail ? `: ${detail}` : ''}`)
  }
}
