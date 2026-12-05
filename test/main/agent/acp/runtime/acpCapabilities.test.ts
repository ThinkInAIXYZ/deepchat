import { describe, it, expect } from 'vitest'
import { buildCapabilitySnapshot, buildClientCapabilities } from '@/agent/acp/runtime'

describe('AcpCapabilities', () => {
  describe('buildClientCapabilities', () => {
    it.each([
      {},
      { enableElicitation: true, enableSubagentEvents: true, enableTerminalAuth: true }
    ])('never advertises the retired plan capability with options %j', (options) => {
      const caps = buildClientCapabilities(options)

      expect(caps).not.toHaveProperty('plan')
      expect(caps.fs).toEqual({ readTextFile: true, writeTextFile: true })
      expect(caps.terminal).toBe(true)
      if (options.enableElicitation) {
        expect(caps.elicitation).toEqual({ form: {}, url: {} })
        expect(caps._meta).toEqual({
          lody: {
            elicitation: { version: 1, answerNotes: true },
            subagentEvents: { version: 1 }
          }
        })
      }
    })

  })

  describe('buildCapabilitySnapshot', () => {
    it('normalizes initialize capabilities into support flags', () => {
      const snapshot = buildCapabilitySnapshot({
        protocolVersion: 1,
        agentInfo: { name: 'dimcode', version: '0.0.75' },
        authMethods: [{ id: 'login', name: 'Login' }],
        agentCapabilities: {
          loadSession: true,
          promptCapabilities: {
            image: true,
            audio: false,
            embeddedContext: true
          },
          mcpCapabilities: {
            http: true,
            sse: false
          },
          sessionCapabilities: {
            list: {},
            resume: {},
            close: {}
          }
        }
      })

      expect(snapshot.agentInfo?.name).toBe('dimcode')
      expect(snapshot.authMethods).toHaveLength(1)
      expect(snapshot.promptCapabilities?.image).toBe(true)
      expect(snapshot.mcpCapabilities).toEqual({ http: true, sse: false })
      expect(snapshot.supports).toEqual({
        loadSession: true,
        sessionList: true,
        sessionResume: true,
        sessionClose: true,
        sessionFork: false
      })
    })
  })
})
