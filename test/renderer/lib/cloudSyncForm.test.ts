import { describe, expect, it } from 'vitest'
import {
  buildWebdavSyncConfigInput,
  createDefaultCloudSyncForm,
  validateCloudSyncForm
} from '@/lib/cloudSyncForm'

const webdavForm = (overrides: Partial<ReturnType<typeof createDefaultCloudSyncForm>> = {}) => ({
  ...createDefaultCloudSyncForm(),
  webdavUrl: 'https://dav.example.com/dav/',
  webdavUsername: ' me ',
  webdavPassword: ' pass word ',
  webdavFolder: '/backups/deepchat/',
  ...overrides
})

describe('cloudSyncForm WebDAV', () => {
  it('builds a WebDAV config input and keeps the password as typed', () => {
    expect(buildWebdavSyncConfigInput(webdavForm())).toEqual({
      provider: 'webdav',
      webdavUrl: 'https://dav.example.com/dav',
      webdavUsername: 'me',
      webdavFolder: 'backups/deepchat',
      webdavPassword: ' pass word '
    })
  })

  it('omits an empty password so the stored one is kept', () => {
    expect(buildWebdavSyncConfigInput(webdavForm({ webdavPassword: '' }))).not.toHaveProperty(
      'webdavPassword'
    )
  })

  it.each([
    ['ftp://dav.example.com', false, ['webdavUrlInvalid']],
    ['not a url', false, ['webdavUrlInvalid']],
    ['https://user:pass@dav.example.com/dav', false, ['webdavUrlInvalid']],
    ['https://dav.example.com/dav?token=value', false, ['webdavUrlInvalid']],
    ['https://dav.example.com/dav#fragment', false, ['webdavUrlInvalid']],
    ['', false, []],
    ['http://127.0.0.1:8080/dav', true, []]
  ])('validates WebDAV URL %j', (webdavUrl, canSave, errors) => {
    expect(
      validateCloudSyncForm(webdavForm({ webdavUrl }), {
        providerMode: 'webdav',
        hasStoredSecret: false
      })
    ).toEqual({ canSave, errors, warnings: [] })
  })

  it('requires a password for a username unless one is stored', () => {
    const form = webdavForm({ webdavPassword: '' })

    expect(
      validateCloudSyncForm(form, { providerMode: 'webdav', hasStoredSecret: true }).canSave
    ).toBe(false)
    expect(
      validateCloudSyncForm(form, {
        providerMode: 'webdav',
        hasStoredSecret: false,
        hasStoredWebdavPassword: true
      }).canSave
    ).toBe(true)
    expect(
      validateCloudSyncForm(webdavForm({ webdavUsername: '', webdavPassword: '' }), {
        providerMode: 'webdav',
        hasStoredSecret: false
      }).canSave
    ).toBe(true)
  })
})
