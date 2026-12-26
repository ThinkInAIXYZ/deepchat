import { describe, expect, it } from 'vitest'

import {
  findDisallowedDarwinLoadPaths,
  isAllowedDarwinLoadPath,
  parseDarwinRpaths
} from '../../../scripts/freefall-macos-contract.mjs'

describe('freefall-macos-contract', () => {
  it('deduplicates RPATHs reported for universal Mach-O slices', () => {
    const output = `
driver (architecture x86_64):
          cmd LC_RPATH
      cmdsize 32
         path /usr/lib/swift (offset 12)
          cmd LC_RPATH
      cmdsize 120
         path /Applications/Xcode.app/Contents/Developer/usr/lib/swift/macosx (offset 12)
driver (architecture arm64):
          cmd LC_RPATH
      cmdsize 32
         path /usr/lib/swift (offset 12)
          cmd LC_RPATH
      cmdsize 120
         path /Applications/Xcode.app/Contents/Developer/usr/lib/swift/macosx (offset 12)
          cmd LC_FILESET_ENTRY
      cmdsize 48
         path /Users/runner/not-an-rpath (offset 24)
`

    expect(parseDarwinRpaths(output)).toEqual([
      '/usr/lib/swift',
      '/Applications/Xcode.app/Contents/Developer/usr/lib/swift/macosx'
    ])
  })

  it('allows only system and loader-relative paths', () => {
    for (const allowed of [
      '/System/Library/Frameworks/AppKit.framework/AppKit',
      '/usr/lib/swift/libswiftCore.dylib',
      '@rpath/libswiftCore.dylib',
      '@loader_path/../Frameworks',
      '@loader_path/../Frameworks/Example.framework/Example',
      '@executable_path/../Frameworks/Example.framework/Example'
    ]) {
      expect(isAllowedDarwinLoadPath(allowed)).toBe(true)
    }

    expect(
      findDisallowedDarwinLoadPaths([
        '/Applications/Xcode.app/Contents/Developer/usr/lib/swift/macosx',
        '/Users/runner/build/libInjected.dylib',
        '/usr/lib/../../Users/runner/build/libInjected.dylib',
        '@loader_path/../../../../etc/evil.dylib',
        '@loader_path/../Frameworks/../../etc/evil.dylib',
        '@executable_path/../Resources/evil.dylib',
        '@rpath/../evil.dylib',
        '@rpath/./evil.dylib',
        '/Applications/Xcode.app/Contents/Developer/usr/lib/swift/macosx'
      ])
    ).toEqual([
      '/Applications/Xcode.app/Contents/Developer/usr/lib/swift/macosx',
      '/Users/runner/build/libInjected.dylib',
      '/usr/lib/../../Users/runner/build/libInjected.dylib',
      '@loader_path/../../../../etc/evil.dylib',
      '@loader_path/../Frameworks/../../etc/evil.dylib',
      '@executable_path/../Resources/evil.dylib',
      '@rpath/../evil.dylib',
      '@rpath/./evil.dylib'
    ])
  })
})
