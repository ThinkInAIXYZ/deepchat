import TipTMention from '@tiptap/extension-mention'

export const SlashMention = TipTMention.extend({
  name: 'slashMention',

  addAttributes() {
    return {
      ...this.parent?.(),

      category: {
        default: null,
        parseHTML: (element) => element.getAttribute('data-category'),
        renderHTML: (attributes) => {
          if (!attributes.category) {
            return {}
          }
          return {
            'data-category': attributes.category
          }
        }
      },

      content: {
        default: null,
        parseHTML: (element) => element.getAttribute('data-content'),
        renderHTML: (attributes) => {
          if (!attributes.content) {
            return {}
          }
          return {
            'data-content': attributes.content
          }
        }
      },

      trigger: {
        default: '/',
        parseHTML: (element) => element.getAttribute('data-trigger') || '/',
        renderHTML: (attributes) => {
          return {
            'data-trigger': attributes.trigger || '/'
          }
        }
      }
    }
  }
})
