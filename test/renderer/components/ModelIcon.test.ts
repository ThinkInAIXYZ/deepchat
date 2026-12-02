import { beforeEach, describe, expect, it, vi } from 'vitest'
import { mount } from '@vue/test-utils'
import { reactive } from 'vue'

const providerStore = reactive({
  providers: [] as Array<{ id: string; apiType?: string }>
})

vi.mock('@/stores/providerStore', () => ({
  useProviderStore: () => providerStore
}))

vi.mock('@/stores/ui/agent', () => ({
  useAgentStore: () => ({
    agents: []
  })
}))

describe('ModelIcon', () => {
  beforeEach(() => {
    providerStore.providers = []
  })

  it('resolves dimcode-acp to the DimCode icon', async () => {
    const ModelIcon = (await import('@/components/icons/ModelIcon.vue')).default
    const dimcodeIcon = (await import('@/assets/llm-icons/dimcode.svg?url')).default
    const wrapper = mount(ModelIcon, {
      props: {
        modelId: 'dimcode-acp'
      }
    })

    const image = wrapper.get('img')

    expect(image.attributes('alt')).toBe('dimcode')
    expect(image.attributes('src')).toBe(dimcodeIcon)
  })

  it('resolves novita to the novita.ai icon', async () => {
    const ModelIcon = (await import('@/components/icons/ModelIcon.vue')).default
    const novitaAiIcon = (await import('@/assets/llm-icons/novitaai.svg?url')).default
    const wrapper = mount(ModelIcon, {
      props: {
        modelId: 'novita'
      }
    })

    const image = wrapper.get('img')

    expect(image.attributes('alt')).toBe('novita')
    expect(image.attributes('src')).toBe(novitaAiIcon)
  })

  it('resolves mistral to the Mistral icon', async () => {
    const ModelIcon = (await import('@/components/icons/ModelIcon.vue')).default
    const mistralIcon = (await import('@/assets/llm-icons/mistral-color.svg?url')).default
    const wrapper = mount(ModelIcon, {
      props: {
        modelId: 'mistral'
      }
    })

    const image = wrapper.get('img')

    expect(image.attributes('alt')).toBe('mistral')
    expect(image.attributes('src')).toBe(mistralIcon)
  })

  it('resolves kimi-for-coding to the Kimi color icon', async () => {
    const ModelIcon = (await import('@/components/icons/ModelIcon.vue')).default
    const kimiIcon = (await import('@/assets/llm-icons/kimi-color.svg?url')).default
    const wrapper = mount(ModelIcon, {
      props: {
        modelId: 'kimi-for-coding'
      }
    })

    const image = wrapper.get('img')

    expect(image.attributes('alt')).toBe('kimi-for-coding')
    expect(image.attributes('src')).toBe(kimiIcon)
  })

  it('resolves the basic API-key provider icons', async () => {
    const ModelIcon = (await import('@/components/icons/ModelIcon.vue')).default
    const nvidiaIcon = (await import('@/assets/llm-icons/nvidia-color.svg?url')).default
    const huggingFaceIcon = (await import('@/assets/llm-icons/huggingface-color.svg?url')).default
    const astrlinkIcon = (await import('@/assets/llm-icons/astrlink.svg?url')).default
    const alibabaIcon = (await import('@/assets/llm-icons/alibabacloud-color.svg?url')).default
    const tokenlabIcon = (await import('@/assets/llm-icons/tokenlab.webp?url')).default
    const daoxeIcon = (await import('@/assets/llm-icons/daoxe.png?url')).default
    const greenptIcon = (await import('@/assets/llm-icons/greenpt.svg?url')).default
    const amdIcon = (await import('@/assets/llm-icons/amd.svg?url')).default
    const modelsellIcon = (await import('@/assets/llm-icons/modelsell.png?url')).default
    const orcarouterIcon = (await import('@/assets/llm-icons/orcarouter.svg?url')).default
    const synthoraiIcon = (await import('@/assets/llm-icons/synthorai.svg?url')).default
    const apimartIcon = (await import('@/assets/llm-icons/apimart.ico?url')).default

    const nvidia = mount(ModelIcon, {
      props: {
        modelId: 'nvidia'
      }
    })
    const huggingface = mount(ModelIcon, {
      props: {
        modelId: 'huggingface'
      }
    })
    const astrlink = mount(ModelIcon, {
      props: {
        modelId: 'astrlink',
        isDark: true
      }
    })
    const alibabaTokenPlan = mount(ModelIcon, {
      props: {
        modelId: 'alibaba-token-plan'
      }
    })
    const tokenlab = mount(ModelIcon, {
      props: {
        modelId: 'tokenlab'
      }
    })
    const daoxe = mount(ModelIcon, {
      props: {
        modelId: 'daoxe'
      }
    })
    const greenpt = mount(ModelIcon, {
      props: {
        modelId: 'greenpt'
      }
    })
    const amdDeveloper = mount(ModelIcon, {
      props: {
        modelId: 'amd-developer',
        isDark: true
      }
    })
    const modelsell = mount(ModelIcon, {
      props: {
        modelId: 'modelsell'
      }
    })
    const orcarouter = mount(ModelIcon, {
      props: {
        modelId: 'orcarouter'
      }
    })
    const synthorai = mount(ModelIcon, {
      props: {
        modelId: 'synthorai'
      }
    })
    const apimart = mount(ModelIcon, {
      props: {
        modelId: 'apimart',
        isDark: true
      }
    })

    expect(nvidia.get('img').attributes('src')).toBe(nvidiaIcon)
    expect(huggingface.get('img').attributes('src')).toBe(huggingFaceIcon)
    expect(astrlink.get('img').attributes('src')).toBe(astrlinkIcon)
    expect(astrlink.get('img').classes()).not.toContain('invert')
    expect(alibabaTokenPlan.get('img').attributes('src')).toBe(alibabaIcon)
    expect(tokenlab.get('img').attributes('src')).toBe(tokenlabIcon)
    expect(daoxe.get('img').attributes('src')).toBe(daoxeIcon)
    expect(greenpt.get('img').attributes('src')).toBe(greenptIcon)
    expect(amdDeveloper.get('img').attributes('src')).toBe(amdIcon)
    expect(amdDeveloper.get('img').classes()).toContain('invert')
    expect(modelsell.get('img').attributes('src')).toBe(modelsellIcon)
    expect(orcarouter.get('img').attributes('src')).toBe(orcarouterIcon)
    expect(synthorai.get('img').attributes('src')).toBe(synthoraiIcon)
    expect(apimart.get('img').attributes('src')).toBe(apimartIcon)
    expect(apimart.get('img').classes()).toContain('invert')
  })

  it('resolves cloudflare to the Cloudflare colour mark', async () => {
    const ModelIcon = (await import('@/components/icons/ModelIcon.vue')).default
    const cloudflareIcon = (await import('@/assets/llm-icons/cloudflare-color.svg?url')).default
    const wrapper = mount(ModelIcon, {
      props: {
        modelId: 'cloudflare',
        isDark: true
      }
    })

    const image = wrapper.get('img')

    expect(image.attributes('alt')).toBe('cloudflare')
    expect(image.attributes('src')).toBe(cloudflareIcon)
    // Brand colour mark: dark mode must not invert it.
    expect(image.classes()).not.toContain('invert')
  })

  it('lets a model family outrank the vendor hosting it', async () => {
    // Provider-db ids like this one carry both names. Resolution is first-substring-wins in key
    // order, so the vendor key must stay behind the model-family keys.
    const ModelIcon = (await import('@/components/icons/ModelIcon.vue')).default
    const zhipuIcon = (await import('@/assets/llm-icons/zhipu-color.svg?url')).default
    const wrapper = mount(ModelIcon, {
      props: {
        modelId: 'cloudflare-glm-5.2'
      }
    })

    expect(wrapper.get('img').attributes('alt')).toBe('glm')
    expect(wrapper.get('img').attributes('src')).toBe(zhipuIcon)
  })

  it('gives the Infer provider its mono mark and keeps model-family icons for its model ids', async () => {
    const ModelIcon = (await import('@/components/icons/ModelIcon.vue')).default
    const inferIcon = (await import('@/assets/llm-icons/infer.svg?url')).default
    const claudeIcon = (await import('@/assets/llm-icons/claude-color.svg?url')).default
    const provider = mount(ModelIcon, { props: { modelId: 'infer', isDark: true } })
    const model = mount(ModelIcon, { props: { modelId: 'infer/claude-opus-5-5:low-cost' } })

    expect(provider.get('img').attributes('src')).toBe(inferIcon)
    expect(provider.get('img').classes()).toContain('invert')
    expect(model.get('img').attributes('src')).toBe(claudeIcon)

    await model.setProps({ modelId: 'inference-net/schematron-v2-small' })
    expect(model.get('img').attributes('alt')).toBe('default')
    await model.setProps({ modelId: 'infer/example:stable' })
    expect(model.get('img').attributes('src')).toBe(inferIcon)
  })

  it('keeps fuzzy matching for common model ids and provider apiType fallback', async () => {
    const ModelIcon = (await import('@/components/icons/ModelIcon.vue')).default
    const openaiIcon = (await import('@/assets/llm-icons/openai.svg?url')).default
    const claudeIcon = (await import('@/assets/llm-icons/claude-color.svg?url')).default
    const geminiIcon = (await import('@/assets/llm-icons/gemini-color.svg?url')).default

    const gpt = mount(ModelIcon, {
      props: {
        modelId: 'gpt-4o'
      }
    })
    const claude = mount(ModelIcon, {
      props: {
        modelId: 'claude-3-5-sonnet'
      }
    })
    const gemini = mount(ModelIcon, {
      props: {
        modelId: 'gemini-2.5-pro'
      }
    })

    providerStore.providers = [{ id: 'custom-provider-uuid', apiType: 'openai-completions' }]
    const apiTypeFallback = mount(ModelIcon, {
      props: {
        modelId: 'custom-provider-uuid'
      }
    })

    expect(gpt.get('img').attributes('alt')).toBe('gpt')
    expect(gpt.get('img').attributes('src')).toBe(openaiIcon)
    expect(claude.get('img').attributes('alt')).toBe('claude')
    expect(claude.get('img').attributes('src')).toBe(claudeIcon)
    expect(gemini.get('img').attributes('alt')).toBe('gemini')
    expect(gemini.get('img').attributes('src')).toBe(geminiIcon)
    expect(apiTypeFallback.get('img').attributes('alt')).toBe('openai')
    expect(apiTypeFallback.get('img').attributes('src')).toBe(openaiIcon)
  })
})
