import { describe, expect, it } from 'vitest'
import { canonicalJsonStringifyData } from '@/tape/domain/canonicalJson'

describe('strict canonical JSON', () => {
  it('rejects values that cannot be represented as stable JSON data', () => {
    const circular: Record<string, unknown> = {}
    circular.self = circular
    const sparse = new Array(2)
    sparse[1] = 'present'
    const symbolObject = { value: 1 }
    Object.defineProperty(symbolObject, Symbol('hidden'), { value: true, enumerable: true })
    const symbolArray = [1]
    Object.defineProperty(symbolArray, Symbol('hidden'), { value: true, enumerable: true })

    for (const value of [
      { value: Number.POSITIVE_INFINITY },
      { value: Number.NaN },
      { value: undefined },
      sparse,
      new Date(0),
      symbolObject,
      symbolArray,
      circular
    ]) {
      expect(() => canonicalJsonStringifyData(value)).toThrow(TypeError)
    }
  })

  it('rejects accessors without executing them', () => {
    let getterCalled = false
    const value = {}
    Object.defineProperty(value, 'secret', {
      enumerable: true,
      get: () => {
        getterCalled = true
        return 'leaked'
      }
    })

    expect(() => canonicalJsonStringifyData(value)).toThrow('non-data property')
    expect(getterCalled).toBe(false)
  })
})
