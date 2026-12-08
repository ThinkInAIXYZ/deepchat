import type { CloudSyncConfigBase } from './types/sync'

type WebdavAccount = Pick<CloudSyncConfigBase, 'webdavUrl' | 'webdavUsername'>

export function normalizeWebdavUrl(url: string): string {
  return url.trim().replace(/\/+$/, '')
}

export function isValidWebdavUrl(value: string): boolean {
  try {
    const url = new URL(value)
    return (
      (url.protocol === 'http:' || url.protocol === 'https:') &&
      !url.username &&
      !url.password &&
      !url.search &&
      !url.hash
    )
  } catch {
    return false
  }
}

export function isSameWebdavAccount(saved: WebdavAccount, next: WebdavAccount): boolean {
  return (
    normalizeWebdavUrl(saved.webdavUrl) === normalizeWebdavUrl(next.webdavUrl) &&
    saved.webdavUsername.trim() === next.webdavUsername.trim()
  )
}
