import { describe, expect, it, vi } from 'vitest'
import { defineComponent, nextTick, reactive } from 'vue'
import type { ElicitationField } from '@shared/types/elicitation'
import { mount } from '@vue/test-utils'

const passthrough = (name: string) =>
  defineComponent({
    name,
    template: '<div><slot /></div>'
  })

describe('McpElicitationDialog', () => {
  async function mountForm(fields: ElicitationField[], initialValues: Record<string, unknown>) {
    vi.resetModules()
    const values = reactive(initialValues)
    const store = reactive({
      isOpen: true,
      isSubmitting: false,
      request: {
        requestId: 'request-1',
        serverName: 'fixture',
        mode: 'form',
        message: 'Choose regions'
      },
      fields,
      values,
      errors: {},
      setValue: (name: string, value: unknown) => {
        values[name] = value
      },
      accept: vi.fn(),
      decline: vi.fn(),
      cancel: vi.fn(),
      openRequestedUrl: vi.fn()
    })
    vi.doMock('@/stores/mcpElicitation', () => ({
      useMcpElicitationStore: () => store
    }))
    vi.doMock('vue-i18n', () => ({
      useI18n: () => ({
        t: (key: string) => key
      })
    }))
    const McpElicitationDialog = (await import('@/components/mcp/McpElicitationDialog.vue')).default

    const wrapper = mount(McpElicitationDialog, {
      global: {
        stubs: {
          Dialog: passthrough('Dialog'),
          DialogContent: passthrough('DialogContent'),
          DialogDescription: passthrough('DialogDescription'),
          DialogFooter: passthrough('DialogFooter'),
          DialogHeader: passthrough('DialogHeader'),
          DialogTitle: passthrough('DialogTitle'),
          DcButton: passthrough('Button'),
          Label: passthrough('Label'),
          Spinner: passthrough('Spinner')
        }
      }
    })

    return { wrapper, values }
  }

  it('reflects stored multi-select defaults in native option state', async () => {
    const { wrapper } = await mountForm(
      [
        {
          name: 'regions',
          title: 'Regions',
          type: 'multi-select',
          required: false,
          options: [
            { value: 'north', title: 'North' },
            { value: 'south', title: 'South' }
          ]
        }
      ],
      { regions: ['south'] }
    )
    const options = wrapper.findAll('option')
    expect((options[0].element as HTMLOptionElement).selected).toBe(false)
    expect((options[1].element as HTMLOptionElement).selected).toBe(true)
    wrapper.unmount()
  })

  it('keeps text edits and reflects a new request value in the same input', async () => {
    const { wrapper, values } = await mountForm(
      [{ name: 'title', title: 'Document title', type: 'string', required: true }],
      { title: 'Draft' }
    )
    const input = wrapper.get<HTMLInputElement>('#mcp-elicit-title')
    expect(input.element.value).toBe('Draft')
    await input.setValue('Review')
    expect(values.title).toBe('Review')
    expect(input.element.value).toBe('Review')
    values.title = 'Next title'
    await nextTick()
    expect(input.element.value).toBe('Next title')
    wrapper.unmount()
  })
})
