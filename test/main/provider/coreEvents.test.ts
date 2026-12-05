import { describe, it, expect } from 'vitest'
import {
  createStreamEvent,
  isTextEvent,
  isToolCallStartEvent,
  isErrorEvent
} from '@shared/types/core/llm-events'

describe('LLMCoreStreamEvent Factory Functions', () => {
  describe('createStreamEvent', () => {
    it('should create tool call sequence events correctly', () => {
      const toolId = 'test-tool-123'
      const toolName = 'testFunction'
      const args = '{"param": "value"}'

      // Start event
      const startEvent = createStreamEvent.toolCallStart(toolId, toolName)
      expect(startEvent.type).toBe('tool_call_start')
      expect(startEvent.tool_call_id).toBe(toolId)
      expect(startEvent.tool_call_name).toBe(toolName)
      expect(isToolCallStartEvent(startEvent)).toBe(true)

      // Chunk event
      const chunkEvent = createStreamEvent.toolCallChunk(toolId, args)
      expect(chunkEvent.type).toBe('tool_call_chunk')
      expect(chunkEvent.tool_call_id).toBe(toolId)
      expect(chunkEvent.tool_call_arguments_chunk).toBe(args)

      // End event
      const endEvent = createStreamEvent.toolCallEnd(toolId, args)
      expect(endEvent.type).toBe('tool_call_end')
      expect(endEvent.tool_call_id).toBe(toolId)
      expect(endEvent.tool_call_arguments_complete).toBe(args)
    })
  })

  describe('Event Sequence Validation', () => {
    it('should validate tool call sequence integrity', () => {
      const toolId = 'test-tool-456'
      const toolName = 'calculateSum'
      const args = '{"a": 1, "b": 2}'

      // Simulate a complete tool call sequence
      const events = [
        createStreamEvent.toolCallStart(toolId, toolName),
        createStreamEvent.toolCallChunk(toolId, args),
        createStreamEvent.toolCallEnd(toolId, args)
      ]

      // Verify sequence
      expect(events[0].type).toBe('tool_call_start')
      expect(events[1].type).toBe('tool_call_chunk')
      expect(events[2].type).toBe('tool_call_end')

      // Verify ID consistency
      events.forEach((event) => {
        if ('tool_call_id' in event) {
          expect(event.tool_call_id).toBe(toolId)
        }
      })
    })
  })

  describe('Type Guards', () => {
    it('should correctly identify event types', () => {
      const textEvent = createStreamEvent.text('test')
      const errorEvent = createStreamEvent.error('error')
      const toolStartEvent = createStreamEvent.toolCallStart('id', 'name')

      expect(isTextEvent(textEvent)).toBe(true)
      expect(isTextEvent(errorEvent)).toBe(false)

      expect(isErrorEvent(errorEvent)).toBe(true)
      expect(isErrorEvent(textEvent)).toBe(false)

      expect(isToolCallStartEvent(toolStartEvent)).toBe(true)
      expect(isToolCallStartEvent(textEvent)).toBe(false)
    })
  })
})
