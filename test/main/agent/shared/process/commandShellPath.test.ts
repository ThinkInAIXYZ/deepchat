import { describe, expect, it } from 'vitest'
import {
  normalizeCommandShellFilePath,
  UnsupportedCommandShellPathError
} from '@/agent/shared/process/commandShellPath'

describe('normalizeCommandShellFilePath', () => {
  it.each(['/usr/bin/bash', '//server/share', '/c/mixed\\path', '/cc/file'])(
    'rejects unsupported absolute MSYS path %s',
    (requestedPath) => {
      expect(() => normalizeCommandShellFilePath(requestedPath, 'msys')).toThrow(
        UnsupportedCommandShellPathError
      )
    }
  )
})
