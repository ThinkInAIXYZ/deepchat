import { flushPromises, mount } from '@vue/test-utils'
import { nextTick } from 'vue'
import { afterAll, beforeAll, describe, expect, it } from 'vitest'
import NodeRenderer from 'markstream-vue'

const originalCssStyleSheet = globalThis.CSSStyleSheet
const originalResizeObserver = globalThis.ResizeObserver

beforeAll(() => {
  class TestCssStyleSheet {
    replaceSync() {}
  }

  class TestResizeObserver {
    observe() {}
    unobserve() {}
    disconnect() {}
  }

  Object.defineProperty(globalThis, 'CSSStyleSheet', {
    configurable: true,
    value: TestCssStyleSheet
  })
  Object.defineProperty(globalThis, 'ResizeObserver', {
    configurable: true,
    value: TestResizeObserver
  })
})

afterAll(() => {
  Object.defineProperty(globalThis, 'CSSStyleSheet', {
    configurable: true,
    value: originalCssStyleSheet
  })
  Object.defineProperty(globalThis, 'ResizeObserver', {
    configurable: true,
    value: originalResizeObserver
  })
})

async function settleRenderer() {
  await nextTick()
  await flushPromises()
  await new Promise((resolve) => setTimeout(resolve, 50))
  await nextTick()
  await flushPromises()
}

describe('Markstream DOM contracts used by MarkdownRenderer delegation', () => {
  it.each([
    ['unlabeled', '```\nconst answer = 42', '```\nconst answer = 42\n```'],
    ['TypeScript', '```ts\nconst answer = 42', '```ts\nconst answer = 42\n```']
  ])(
    'keeps the %s fence readable through Markstream’s streaming-to-final handoff',
    async (_label, liveContent, finalContent) => {
      const wrapper = mount(NodeRenderer, {
        props: {
          content: liveContent,
          final: false,
          smoothStreaming: false,
          batchRendering: false,
          deferNodesUntilVisible: false,
          viewportPriority: false,
          nodeVirtual: false,
          codeBlockStream: true
        }
      })

      await settleRenderer()

      expect(wrapper.get('pre.code-pre-fallback').text()).toContain('const answer = 42')

      await wrapper.setProps({
        content: finalContent,
        final: true,
        codeBlockStream: false
      })
      await settleRenderer()

      const codeBlock = wrapper.get('[data-markstream-code-block="1"]')
      expect(codeBlock.attributes('data-markstream-code-block-state')).toBe('settled')
      expect(codeBlock.text()).toContain('const answer = 42')
    }
  )
})
