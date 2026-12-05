import { createApp, h, ref } from 'vue'
import { MarkdownRender } from 'markstream-vue'
import 'markstream-vue/index.css'
import './markdown.css'

// Mock messages and document previews share the same installed renderer as DeepChat.
export function mountMarkdown(host, initialContent, { final = true } = {}) {
  const content = ref(initialContent)
  const complete = ref(final)
  const root = document.documentElement
  const dark = ref(root.dataset.theme === 'dark')
  const observer = new MutationObserver(() => {
    dark.value = root.dataset.theme === 'dark'
  })
  host.classList.add('review-markdown')
  const app = createApp({
    setup() {
      return () =>
        h(MarkdownRender, {
          content: content.value,
          final: complete.value,
          isDark: dark.value,
          htmlPolicy: 'escape',
          renderCodeBlocksAsPre: true,
          batchRendering: false,
          deferNodesUntilVisible: false,
          smoothStreaming: false,
          typewriter: false,
          fade: false
        })
    }
  })
  app.mount(host)
  observer.observe(root, { attributes: true, attributeFilter: ['data-theme'] })
  return {
    update(nextContent, { final = true } = {}) {
      content.value = nextContent
      complete.value = final
    },
    destroy() {
      observer.disconnect()
      app.unmount()
    }
  }
}
