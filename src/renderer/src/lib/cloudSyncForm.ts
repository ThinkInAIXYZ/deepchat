import type { CloudSyncConfigInput } from '@shared/types/sync'

export const CLOUD_SYNC_DEFAULTS = {
  region: 'auto',
  prefix: 'deepchat-backups'
} as const

export type CloudSyncProviderMode = 'r2' | 'custom' | 'webdav'

export type CloudSyncForm = {
  endpoint: string
  bucket: string
  region: string
  prefix: string
  accessKeyId: string
  secretAccessKey: string
  webdavUrl: string
  webdavUsername: string
  webdavPassword: string
  webdavFolder: string
}

export type CloudSyncValidationError = 'r2SecretLooksLikeApiToken' | 'webdavUrlInvalid'

export type CloudSyncValidationWarning = 'r2AccessKeyLooksLikeAccountId'

export type CloudSyncValidationOptions = {
  providerMode: CloudSyncProviderMode
  hasStoredSecret: boolean
  hasStoredWebdavPassword?: boolean
}

export type CloudSyncValidationResult = {
  canSave: boolean
  errors: CloudSyncValidationError[]
  warnings: CloudSyncValidationWarning[]
}

export const normalizeCloudSyncEndpoint = (endpoint: string): string => {
  return endpoint.trim().replace(/\/+$/, '')
}

export const normalizeCloudSyncPrefix = (prefix: string): string => {
  return prefix.trim().replace(/^\/+|\/+$/g, '')
}

export const normalizeWebdavUrl = (url: string): string => {
  return url.trim().replace(/\/+$/, '')
}

export const isValidWebdavUrl = (url: string): boolean => {
  try {
    const parsed = new URL(normalizeWebdavUrl(url))
    return (parsed.protocol === 'http:' || parsed.protocol === 'https:') && Boolean(parsed.host)
  } catch {
    return false
  }
}

export const extractR2AccountId = (endpoint: string): string => {
  const normalizedEndpoint = normalizeCloudSyncEndpoint(endpoint)
  if (!normalizedEndpoint) {
    return ''
  }

  const host = (() => {
    try {
      const url = new URL(
        normalizedEndpoint.includes('://') ? normalizedEndpoint : `https://${normalizedEndpoint}`
      )
      return url.hostname
    } catch {
      return normalizedEndpoint.split('/')[0]?.split(':')[0] ?? ''
    }
  })()

  const match = host.match(/^([a-z0-9]+)(?:\.[a-z0-9-]+)?\.r2\.cloudflarestorage\.com$/i)
  return match?.[1] ?? ''
}

export const isCloudflareApiTokenSecret = (secretAccessKey: string): boolean => {
  return secretAccessKey.trim().startsWith('cfat_')
}

export const createDefaultCloudSyncForm = (): CloudSyncForm => ({
  endpoint: '',
  bucket: '',
  region: CLOUD_SYNC_DEFAULTS.region,
  prefix: CLOUD_SYNC_DEFAULTS.prefix,
  accessKeyId: '',
  secretAccessKey: '',
  webdavUrl: '',
  webdavUsername: '',
  webdavPassword: '',
  webdavFolder: CLOUD_SYNC_DEFAULTS.prefix
})

export const validateCloudSyncForm = (
  form: CloudSyncForm,
  options: CloudSyncValidationOptions
): CloudSyncValidationResult => {
  if (options.providerMode === 'webdav') {
    return validateWebdavSyncForm(form, Boolean(options.hasStoredWebdavPassword))
  }

  const endpoint = normalizeCloudSyncEndpoint(form.endpoint)
  const bucket = form.bucket.trim()
  const region = form.region.trim() || CLOUD_SYNC_DEFAULTS.region
  const accessKeyId = form.accessKeyId.trim()
  const secretAccessKey = form.secretAccessKey.trim()
  const errors: CloudSyncValidationError[] = []
  const warnings: CloudSyncValidationWarning[] = []

  if (options.providerMode === 'r2') {
    const r2AccountId = extractR2AccountId(endpoint)
    if (r2AccountId && accessKeyId && r2AccountId.toLowerCase() === accessKeyId.toLowerCase()) {
      warnings.push('r2AccessKeyLooksLikeAccountId')
    }

    if (isCloudflareApiTokenSecret(secretAccessKey)) {
      errors.push('r2SecretLooksLikeApiToken')
    }
  }

  return {
    canSave:
      Boolean(endpoint) &&
      Boolean(bucket) &&
      Boolean(region) &&
      Boolean(accessKeyId) &&
      (Boolean(secretAccessKey) || options.hasStoredSecret) &&
      errors.length === 0,
    errors,
    warnings
  }
}

export const buildCloudSyncConfigInput = (form: CloudSyncForm): CloudSyncConfigInput => {
  const secretAccessKey = form.secretAccessKey.trim()
  const input: CloudSyncConfigInput = {
    provider: 's3',
    endpoint: normalizeCloudSyncEndpoint(form.endpoint),
    bucket: form.bucket.trim(),
    region: form.region.trim() || CLOUD_SYNC_DEFAULTS.region,
    prefix: normalizeCloudSyncPrefix(form.prefix),
    accessKeyId: form.accessKeyId.trim()
  }

  if (secretAccessKey) {
    input.secretAccessKey = secretAccessKey
  }

  return input
}

const validateWebdavSyncForm = (
  form: CloudSyncForm,
  hasStoredPassword: boolean
): CloudSyncValidationResult => {
  const url = normalizeWebdavUrl(form.webdavUrl)
  const errors: CloudSyncValidationError[] = []
  if (url && !isValidWebdavUrl(url)) {
    errors.push('webdavUrlInvalid')
  }
  const hasUsername = Boolean(form.webdavUsername.trim())
  const hasPassword = Boolean(form.webdavPassword) || hasStoredPassword

  return {
    canSave: Boolean(url) && errors.length === 0 && (!hasUsername || hasPassword),
    errors,
    warnings: []
  }
}

export const buildWebdavSyncConfigInput = (form: CloudSyncForm): CloudSyncConfigInput => {
  const input: CloudSyncConfigInput = {
    provider: 'webdav',
    webdavUrl: normalizeWebdavUrl(form.webdavUrl),
    webdavUsername: form.webdavUsername.trim(),
    webdavFolder: normalizeCloudSyncPrefix(form.webdavFolder)
  }

  // Passwords may legitimately start or end with spaces, so keep the value as typed.
  if (form.webdavPassword) {
    input.webdavPassword = form.webdavPassword
  }

  return input
}
