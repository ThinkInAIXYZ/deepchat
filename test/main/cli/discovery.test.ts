import { rm } from 'node:fs/promises'
import path from 'node:path'
import { afterEach, describe, expect, it } from 'vitest'
import {
  LOCAL_CONTROL_AGENT_TOKEN_ENV,
  type LocalControlDescriptor
} from '@shared/contracts/localControl'
import { resolveCliUserDataPath, selectLocalControlToken } from '../../../src/cli/discovery'

const temporaryDirectories: string[] = []

afterEach(async () => {
  await Promise.all(
    temporaryDirectories.splice(0).map((directory) => rm(directory, { recursive: true }))
  )
})

describe('CLI descriptor discovery', () => {
  it('mirrors Electron default and explicit profile paths', () => {
    expect(
      resolveCliUserDataPath({ platform: 'darwin', homeDirectory: '/Users/test', env: {} })
    ).toBe('/Users/test/Library/Application Support/DeepChat')
    expect(
      resolveCliUserDataPath({ platform: 'linux', homeDirectory: '/home/test', env: {} })
    ).toBe('/home/test/.config/DeepChat')
    expect(
      resolveCliUserDataPath({
        platform: 'win32',
        homeDirectory: 'C:\\Users\\test',
        env: { APPDATA: 'D:\\Profiles' }
      })
    ).toBe('D:\\Profiles\\DeepChat')
    expect(
      resolveCliUserDataPath({
        platform: 'win32',
        homeDirectory: 'C:\\Users\\test',
        env: {}
      })
    ).toBe('C:\\Users\\test\\AppData\\Roaming\\DeepChat')
    expect(
      resolveCliUserDataPath({
        env: { DEEPCHAT_E2E_USER_DATA_DIR: '  ./profile  ' },
        homeDirectory: '/unused'
      })
    ).toBe(path.resolve('./profile'))
  })

  it('fails closed when an Agent token variable is present but invalid', () => {
    const descriptor = { token: 'h'.repeat(43) } as LocalControlDescriptor

    expect(selectLocalControlToken(descriptor, {})).toBe('h'.repeat(43))
    expect(
      selectLocalControlToken(descriptor, { [LOCAL_CONTROL_AGENT_TOKEN_ENV]: 'a'.repeat(43) })
    ).toBe('a'.repeat(43))
    expect(() =>
      selectLocalControlToken(descriptor, { [LOCAL_CONTROL_AGENT_TOKEN_ENV]: '' })
    ).toThrow('refusing human-token fallback')
  })
})
