import type { GoogleAuthOptions } from 'google-auth-library'
import type { VERTEX_PROVIDER } from '@shared/types/provider'
import { fetchWithProviderHeaders } from './providerHeaders'
import { resolveVertexSettings } from './vertexSettings'

const PUBLISHER_SUFFIX = /\/publishers\/google$/i
const LOCATION_ROOT = /\/projects\/[^/]+\/locations\/[^/]+$/
// Deliberately nonexistent: IAM rejects the call (401/403) before the model lookup (404), so
// Vertex's NOT_FOUND for this model proves the credential may run inference in the configured
// location without naming a model.
const PROBE_MODEL_ID = 'deepchat-connection-check'

/**
 * Inference URL for checking service-account credentials against the configured project and
 * location without depending on a specific model. Returns undefined when the provider uses an
 * express-mode API key or a custom base URL that is not location-scoped; those keep the model
 * probe.
 */
export function vertexCredentialCheckUrl(provider: VERTEX_PROVIDER): string | undefined {
  const settings = resolveVertexSettings(provider)
  if (settings.apiKey) return undefined
  const root = settings.baseUrl.replace(PUBLISHER_SUFFIX, '')
  if (!LOCATION_ROOT.test(root)) return undefined
  return `${root}/publishers/google/models/${PROBE_MODEL_ID}:generateContent`
}

// Vertex's model-lookup error names the missing publisher model, with both "was not found"
// and "not found." observed in production. A gateway that echoes the request URL does not match.
const PROBE_MODEL_NOT_FOUND = new RegExp(
  `^Publisher Model \`projects/[^/\`]+/locations/([^/\`]+)/publishers/google/models/${PROBE_MODEL_ID}\` (?:was not found|not found)(?:[. ]|$)`
)

const parseJson = (body: string): unknown => {
  try {
    return JSON.parse(body)
  } catch {
    return undefined
  }
}

/**
 * True only for Vertex's own model-lookup error for the probe model. A 404 from a gateway or a
 * wrong path never reached the model lookup, so it says nothing about the credential.
 */
const isProbeModelNotFound = (body: string, location: string): boolean => {
  const error = (parseJson(body) as { error?: { status?: unknown; message?: unknown } } | undefined)
    ?.error
  if (error?.status !== 'NOT_FOUND' || typeof error.message !== 'string') return false
  return PROBE_MODEL_NOT_FOUND.exec(error.message)?.[1] === location
}

/** True when a successful response is a Vertex generateContent result, not a gateway page. */
const isInferenceResponse = (body: string): boolean => {
  const candidates = (parseJson(body) as { candidates?: unknown } | undefined)?.candidates
  return Array.isArray(candidates)
}

const abortable = <T>(promise: Promise<T>, signal?: AbortSignal): Promise<T> => {
  if (!signal) return promise
  signal.throwIfAborted()
  return new Promise<T>((resolve, reject) => {
    const onAbort = () => reject(signal.reason)
    signal.addEventListener('abort', onAbort, { once: true })
    promise.then(resolve, reject).finally(() => signal.removeEventListener('abort', onAbort))
  })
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
  const { GoogleAuth } = await import('google-auth-library')
  signal?.throwIfAborted()
  const token = await abortable(new GoogleAuth(options).getAccessToken(), signal)
  if (!token) throw new Error('Vertex credential is unavailable')
  const response = await fetchWithProviderHeaders(provider, url, {
    method: 'POST',
    headers: { Authorization: `Bearer ${token}`, 'Content-Type': 'application/json' },
    body: JSON.stringify({ contents: [{ role: 'user', parts: [{ text: 'ping' }] }] }),
    signal
  })
  const body = await response.text().catch(() => '')
  if (response.ok && isInferenceResponse(body)) return
  if (
    response.status === 404 &&
    isProbeModelNotFound(body, resolveVertexSettings(provider).location)
  )
    return
  const detail = body.slice(0, 300)
  throw new Error(`Vertex AI check failed (${response.status})${detail ? `: ${detail}` : ''}`)
}
