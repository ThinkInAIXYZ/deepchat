import { describe, expect, it } from 'vitest'
import {
  assertBoundedMcpJson,
  findJsonValueDifference,
  validateAndCloneMcpTool
} from '@/mcp/schemaValidation'

describe('MCP schema validation', () => {
  it('reports escaped JSON Pointer paths while preserving array order', () => {
    expect(
      findJsonValueDifference(
        { properties: { 'target/with~separator': { type: 'string' } } },
        { properties: { 'target/with~separator': { type: 'number' } } }
      )
    ).toEqual({
      path: '#/properties/target~1with~0separator/type',
      kind: 'value'
    })
    expect(findJsonValueDifference({ enum: ['safe', 'fast'] }, { enum: ['fast', 'safe'] })).toEqual(
      {
        path: '#/enum/0',
        kind: 'value'
      }
    )
    expect(findJsonValueDifference({ type: 'object' }, ['object'])).toEqual({
      path: '#',
      kind: 'type'
    })
    expect(
      findJsonValueDifference({ required: ['pid'] }, { required: ['pid', 'window_id'] })
    ).toEqual({
      path: '#/required',
      kind: 'array-length'
    })
  })

  it('counts configured collection members independently without weakening member limits', () => {
    const member = Object.fromEntries(
      Array.from({ length: 6_000 }, (_, index) => [`key_${index}`, index])
    )
    const payload = { tools: [member, member] }

    expect(() => assertBoundedMcpJson(payload, 'tool list', 1024 * 1024)).toThrow(
      'maximum JSON key count'
    )
    expect(() =>
      assertBoundedMcpJson(payload, 'tool list', 1024 * 1024, {
        independentArrayItemsAtPath: '#/tools'
      })
    ).not.toThrow()
    expect(() =>
      assertBoundedMcpJson(payload, 'tool list', 1024, {
        independentArrayItemsAtPath: '#/tools'
      })
    ).toThrow('maximum serialized size')

    const oversizedMember = Object.fromEntries(
      Array.from({ length: 10_001 }, (_, index) => [`key_${index}`, index])
    )
    expect(() =>
      assertBoundedMcpJson({ tools: [oversizedMember] }, 'tool list', 1024 * 1024, {
        independentArrayItemsAtPath: '#/tools'
      })
    ).toThrow('maximum JSON key count')

    const cyclicMember: Record<string, unknown> = {}
    cyclicMember.self = cyclicMember
    expect(() =>
      assertBoundedMcpJson({ tools: [cyclicMember] }, 'tool list', 1024 * 1024, {
        independentArrayItemsAtPath: '#/tools'
      })
    ).toThrow('circular reference')
  })

  it('retains standard tool metadata while cloning untrusted values', () => {
    const tool = {
      name: 'inspect',
      title: 'Inspect',
      description: 'Inspect a value',
      icons: [{ src: 'https://example.com/icon.png', mimeType: 'image/png' }],
      inputSchema: { type: 'object', properties: {} },
      annotations: { readOnlyHint: true },
      _meta: { ui: { resourceUri: 'ui://inspect/index.html' } },
      execution: { taskSupport: 'forbidden' }
    }

    const cloned = validateAndCloneMcpTool(tool, 'fixture')

    expect(cloned).toEqual(tool)
    expect(cloned.inputSchema).not.toBe(tool.inputSchema)
    expect(cloned._meta).not.toBe(tool._meta)
  })

  it('clones explicit undefined values with JSON serialization semantics', () => {
    const cloned = validateAndCloneMcpTool(
      {
        name: 'inspect',
        inputSchema: {
          type: 'object',
          optional: undefined
        },
        _meta: {
          optional: undefined,
          values: ['kept', undefined]
        }
      },
      'fixture'
    )

    expect(cloned.inputSchema).toEqual({ type: 'object' })
    expect(cloned._meta).toEqual({ values: ['kept', null] })
  })
})
