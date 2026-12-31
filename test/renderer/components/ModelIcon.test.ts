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

  it('uses the Nodecode mark for the provider and Cyber v1 only', async () => {
    const ModelIcon = (await import('@/components/icons/ModelIcon.vue')).default
    const icon = (await import('@/assets/llm-icons/nodecode.svg?url')).default
    const wrapper = mount(ModelIcon, { props: { modelId: 'Nodecode', isDark: true } })
    expect(wrapper.get('img').attributes('src')).toBe(icon)
    expect(wrapper.get('img').classes()).not.toContain('invert')
    await wrapper.setProps({ modelId: 'nodecode-cyber-v1' })
    expect(wrapper.get('img').attributes('src')).toBe(icon)
    await wrapper.setProps({ modelId: 'other-nodecode-model' })
    expect(wrapper.get('img').attributes('src')).not.toBe(icon)
  })

  it('uses the AI API (aiapi.network) color mark for its provider ID', async () => {
    const ModelIcon = (await import('@/components/icons/ModelIcon.vue')).default
    const icon = (await import('@/assets/llm-icons/aiapi-network.svg?url')).default
    const wrapper = mount(ModelIcon, { props: { modelId: 'aiapi-network', isDark: true } })
    expect(wrapper.get('img').attributes('src')).toBe(icon)
    expect(wrapper.get('img').classes()).not.toContain('invert')
  })

  it('uses the QuickSilver Pro color mark for its provider ID', async () => {
    const ModelIcon = (await import('@/components/icons/ModelIcon.vue')).default
    const icon = (await import('@/assets/llm-icons/quicksilverpro.svg?url')).default
    const wrapper = mount(ModelIcon, { props: { modelId: 'quicksilverpro', isDark: true } })
    expect(wrapper.get('img').attributes('src')).toBe(icon)
    expect(wrapper.get('img').classes()).not.toContain('invert')
  })

  it('uses the TopxAI icon for its provider ID', async () => {
    const ModelIcon = (await import('@/components/icons/ModelIcon.vue')).default
    const icon = (await import('@/assets/llm-icons/topxai.svg?url')).default
    const wrapper = mount(ModelIcon, { props: { modelId: 'TopxAI' } })
    expect(wrapper.get('img').attributes('src')).toBe(icon)
  })

  it('uses the Lunomi icon for its provider ID', async () => {
    const ModelIcon = (await import('@/components/icons/ModelIcon.vue')).default
    const icon = (await import('@/assets/llm-icons/lunomi.svg?url')).default
    const wrapper = mount(ModelIcon, { props: { modelId: 'Lunomi' } })
    expect(wrapper.get('img').attributes('src')).toBe(icon)
  })

  it('gives Xindu its color mark and keeps model-family icons for its models', async () => {
    const ModelIcon = (await import('@/components/icons/ModelIcon.vue')).default
    const xinduIcon = (await import('@/assets/llm-icons/xindu.svg?url')).default
    const claudeIcon = (await import('@/assets/llm-icons/claude-color.svg?url')).default
    const provider = mount(ModelIcon, { props: { modelId: 'Xindu', isDark: true } })
    const model = mount(ModelIcon, { props: { modelId: 'claude-sonnet-4-6' } })

    expect(provider.get('img').attributes('src')).toBe(xinduIcon)
    expect(provider.get('img').classes()).not.toContain('invert')
    expect(model.get('img').attributes('src')).toBe(claudeIcon)
  })

  it('lets a model family outrank the vendor hosting it', async () => {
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

  it('gives Amux AI its monochrome mark and keeps model-family icons for its models', async () => {
    const ModelIcon = (await import('@/components/icons/ModelIcon.vue')).default
    const amuxaiIcon = (await import('@/assets/llm-icons/amuxai.svg?url')).default
    const claudeIcon = (await import('@/assets/llm-icons/claude-color.svg?url')).default
    const provider = mount(ModelIcon, { props: { modelId: 'amuxai', isDark: true } })
    const model = mount(ModelIcon, { props: { modelId: 'claude-sonnet-5-5' } })

    expect(provider.get('img').attributes('src')).toBe(amuxaiIcon)
    expect(provider.get('img').classes()).toContain('invert')
    expect(model.get('img').attributes('src')).toBe(claudeIcon)
  })

  it('gives Inference.net its color mark and keeps model-family icons for its models', async () => {
    const ModelIcon = (await import('@/components/icons/ModelIcon.vue')).default
    const inferencenetIcon = (await import('@/assets/llm-icons/inferencenet.svg?url')).default
    const deepseekIcon = (await import('@/assets/llm-icons/deepseek-color.svg?url')).default
    const provider = mount(ModelIcon, { props: { modelId: 'inferencenet', isDark: true } })
    const model = mount(ModelIcon, { props: { modelId: 'deepseek-v4.1-flash-1017' } })

    expect(provider.get('img').attributes('src')).toBe(inferencenetIcon)
    expect(provider.get('img').classes()).not.toContain('invert')
    expect(model.get('img').attributes('src')).toBe(deepseekIcon)
  })

  it('gives Sidehop its color mark and keeps model-family icons for its models', async () => {
    const ModelIcon = (await import('@/components/icons/ModelIcon.vue')).default
    const sidehopIcon = (await import('@/assets/llm-icons/sidehop.svg?url')).default
    const deepseekIcon = (await import('@/assets/llm-icons/deepseek-color.svg?url')).default
    const provider = mount(ModelIcon, { props: { modelId: 'sidehop', isDark: true } })
    const model = mount(ModelIcon, { props: { modelId: 'deepseek-v4.1-flash' } })

    expect(provider.get('img').attributes('src')).toBe(sidehopIcon)
    expect(provider.get('img').classes()).not.toContain('invert')
    expect(model.get('img').attributes('src')).toBe(deepseekIcon)
  })

  it('gives bf16.ai its color mark only for exact or bf16/ prefixed ids', async () => {
    const ModelIcon = (await import('@/components/icons/ModelIcon.vue')).default
    const bf16Icon = (await import('@/assets/llm-icons/bf16.svg?url')).default
    const deepseekIcon = (await import('@/assets/llm-icons/deepseek-color.svg?url')).default
    const provider = mount(ModelIcon, { props: { modelId: 'bf16', isDark: true } })
    const router = mount(ModelIcon, { props: { modelId: 'bf16/auto' } })
    const model = mount(ModelIcon, {
      props: { modelId: 'deepseek/deepseek-v4.1-flash-uncensored' }
    })
    const quantSuffix = mount(ModelIcon, { props: { modelId: 'example-7b-bf16' } })

    expect(provider.get('img').attributes('src')).toBe(bf16Icon)
    expect(provider.get('img').classes()).not.toContain('invert')
    expect(router.get('img').attributes('src')).toBe(bf16Icon)
    expect(model.get('img').attributes('src')).toBe(deepseekIcon)
    expect(quantSuffix.get('img').attributes('alt')).toBe('default')
  })

  it('gives BeatAPI its monochrome mark only for exact or beatapi/ prefixed ids', async () => {
    const ModelIcon = (await import('@/components/icons/ModelIcon.vue')).default
    const beatapiIcon = (await import('@/assets/llm-icons/beatapi.svg?url')).default
    const deepseekIcon = (await import('@/assets/llm-icons/deepseek-color.svg?url')).default
    const claudeIcon = (await import('@/assets/llm-icons/claude-color.svg?url')).default
    const provider = mount(ModelIcon, { props: { modelId: 'beatapi', isDark: true } })
    const router = mount(ModelIcon, { props: { modelId: 'beatapi/auto' } })
    const deepseekModel = mount(ModelIcon, { props: { modelId: 'deepseek-v4.1-flash' } })
    const claudeModel = mount(ModelIcon, { props: { modelId: 'claude-sonnet-5-5' } })
    const substringModel = mount(ModelIcon, { props: { modelId: 'example-beatapi-model' } })

    expect(provider.get('img').attributes('src')).toBe(beatapiIcon)
    expect(provider.get('img').classes()).toContain('invert')
    expect(router.get('img').attributes('src')).toBe(beatapiIcon)
    expect(deepseekModel.get('img').attributes('src')).toBe(deepseekIcon)
    expect(claudeModel.get('img').attributes('src')).toBe(claudeIcon)
    expect(substringModel.get('img').attributes('alt')).toBe('default')
  })

  it('gives Ainestra Cloud its monochrome mark while preserving family icons for ainestra/ prefixed ids', async () => {
    const ModelIcon = (await import('@/components/icons/ModelIcon.vue')).default
    const ainestraIcon = (await import('@/assets/llm-icons/ainestra.svg?url')).default
    const openaiIcon = (await import('@/assets/llm-icons/openai.svg?url')).default
    const deepseekIcon = (await import('@/assets/llm-icons/deepseek-color.svg?url')).default
    const claudeIcon = (await import('@/assets/llm-icons/claude-color.svg?url')).default
    const provider = mount(ModelIcon, { props: { modelId: 'ainestra', isDark: true } })
    const customRoute = mount(ModelIcon, { props: { modelId: 'ainestra/custom-route' } })
    const prefixedGpt = mount(ModelIcon, { props: { modelId: 'ainestra/gpt-5.6-sol' } })
    const prefixedDeepseek = mount(ModelIcon, { props: { modelId: 'ainestra/deepseek-v4-pro' } })
    const deepseekModel = mount(ModelIcon, { props: { modelId: 'deepseek-v4-pro' } })
    const claudeModel = mount(ModelIcon, { props: { modelId: 'claude-opus-4-8' } })
    const substringModel = mount(ModelIcon, { props: { modelId: 'example-ainestra-model' } })

    expect(provider.get('img').attributes('src')).toBe(ainestraIcon)
    expect(provider.get('img').classes()).toContain('invert')
    expect(customRoute.get('img').attributes('src')).toBe(ainestraIcon)
    expect(prefixedGpt.get('img').attributes('src')).toBe(openaiIcon)
    expect(prefixedDeepseek.get('img').attributes('src')).toBe(deepseekIcon)
    expect(deepseekModel.get('img').attributes('src')).toBe(deepseekIcon)
    expect(claudeModel.get('img').attributes('src')).toBe(claudeIcon)
    expect(substringModel.get('img').attributes('alt')).toBe('default')
  })

  it('gives Scenepond its monochrome mark while keeping model-family icons ahead of it', async () => {
    const ModelIcon = (await import('@/components/icons/ModelIcon.vue')).default
    const scenepondIcon = (await import('@/assets/llm-icons/scenepond.svg?url')).default
    const deepseekIcon = (await import('@/assets/llm-icons/deepseek-color.svg?url')).default
    const openaiIcon = (await import('@/assets/llm-icons/openai.svg?url')).default
    const provider = mount(ModelIcon, { props: { modelId: 'scenepond', isDark: true } })
    const router = mount(ModelIcon, { props: { modelId: 'scenepond/auto' } })
    const deepseekModel = mount(ModelIcon, { props: { modelId: 'scenepond/deepseek-flash' } })
    const gptModel = mount(ModelIcon, { props: { modelId: 'scenepond/gpt-6.1-sol' } })
    const substringModel = mount(ModelIcon, { props: { modelId: 'example-scenepond-model' } })

    expect(provider.get('img').attributes('src')).toBe(scenepondIcon)
    expect(provider.get('img').classes()).toContain('invert')
    expect(router.get('img').attributes('src')).toBe(scenepondIcon)
    expect(deepseekModel.get('img').attributes('src')).toBe(deepseekIcon)
    expect(gptModel.get('img').attributes('src')).toBe(openaiIcon)
    expect(substringModel.get('img').attributes('alt')).toBe('default')
  })

  it('gives DropRouter its monochrome mark while keeping model-family icons ahead of it', async () => {
    const ModelIcon = (await import('@/components/icons/ModelIcon.vue')).default
    const droprouterIcon = (await import('@/assets/llm-icons/droprouter.svg?url')).default
    const deepseekIcon = (await import('@/assets/llm-icons/deepseek-color.svg?url')).default
    const openaiIcon = (await import('@/assets/llm-icons/openai.svg?url')).default
    const provider = mount(ModelIcon, { props: { modelId: 'droprouter', isDark: true } })
    const router = mount(ModelIcon, { props: { modelId: 'droprouter/cheapest' } })
    const deepseekModel = mount(ModelIcon, { props: { modelId: 'droprouter/deepseek-flash' } })
    const gptModel = mount(ModelIcon, { props: { modelId: 'droprouter/gpt-6.1-sol' } })
    const substringModel = mount(ModelIcon, { props: { modelId: 'example-droprouter-model' } })

    expect(provider.get('img').attributes('src')).toBe(droprouterIcon)
    expect(provider.get('img').classes()).toContain('invert')
    expect(router.get('img').attributes('src')).toBe(droprouterIcon)
    expect(deepseekModel.get('img').attributes('src')).toBe(deepseekIcon)
    expect(gptModel.get('img').attributes('src')).toBe(openaiIcon)
    expect(substringModel.get('img').attributes('alt')).toBe('default')
  })

  it('gives HaryAI its monochrome mark while keeping model-family icons ahead of it', async () => {
    const ModelIcon = (await import('@/components/icons/ModelIcon.vue')).default
    const haryaiIcon = (await import('@/assets/llm-icons/haryai.svg?url')).default
    const deepseekIcon = (await import('@/assets/llm-icons/deepseek-color.svg?url')).default
    const provider = mount(ModelIcon, { props: { modelId: 'haryai', isDark: true } })
    const deepseekModel = mount(ModelIcon, { props: { modelId: 'haryai/deepseek-flash' } })
    const substringModel = mount(ModelIcon, { props: { modelId: 'example-haryai-model' } })

    expect(provider.get('img').attributes('src')).toBe(haryaiIcon)
    expect(provider.get('img').classes()).toContain('invert')
    expect(deepseekModel.get('img').attributes('src')).toBe(deepseekIcon)
    expect(substringModel.get('img').attributes('alt')).toBe('default')
  })

  it('matches the LLM Hub preset without replacing model family icons', async () => {
    const ModelIcon = (await import('@/components/icons/ModelIcon.vue')).default
    const icon = (await import('@/assets/llm-icons/llmhub.svg?url')).default
    const provider = mount(ModelIcon, { props: { modelId: 'llmhub', isDark: true } })
    const family = mount(ModelIcon, { props: { modelId: 'llmhub/deepseek-v4-pro' } })
    const deepseek = (await import('@/assets/llm-icons/deepseek-color.svg?url')).default
    expect(provider.get('img').attributes('src')).toBe(icon)
    expect(family.get('img').attributes('src')).toBe(deepseek)
  })

  it('gives OakLM its monochrome mark while keeping model-family icons ahead of it', async () => {
    const ModelIcon = (await import('@/components/icons/ModelIcon.vue')).default
    const oaklmIcon = (await import('@/assets/llm-icons/oaklm.svg?url')).default
    const deepseekIcon = (await import('@/assets/llm-icons/deepseek-color.svg?url')).default
    const provider = mount(ModelIcon, { props: { modelId: 'oaklm', isDark: true } })
    const deepseekModel = mount(ModelIcon, {
      props: { modelId: 'oaklm/deepseek-v4.1-flash-1214' }
    })
    const substringModel = mount(ModelIcon, { props: { modelId: 'example-oaklm-model' } })

    expect(provider.get('img').attributes('src')).toBe(oaklmIcon)
    expect(provider.get('img').classes()).toContain('invert')
    expect(deepseekModel.get('img').attributes('src')).toBe(deepseekIcon)
    expect(substringModel.get('img').attributes('alt')).toBe('default')
  })

  it('gives Voight its monochrome mark while keeping model-family icons ahead of it', async () => {
    const ModelIcon = (await import('@/components/icons/ModelIcon.vue')).default
    const voightIcon = (await import('@/assets/llm-icons/voight.svg?url')).default
    const qwenIcon = (await import('@/assets/llm-icons/qwen-color.svg?url')).default
    const provider = mount(ModelIcon, { props: { modelId: 'voight', isDark: true } })
    const qwenModel = mount(ModelIcon, { props: { modelId: 'voight/qwen4-35b-a3b' } })
    const substringModel = mount(ModelIcon, { props: { modelId: 'example-voight-model' } })

    expect(provider.get('img').attributes('src')).toBe(voightIcon)
    expect(provider.get('img').classes()).toContain('invert')
    expect(qwenModel.get('img').attributes('src')).toBe(qwenIcon)
    expect(substringModel.get('img').attributes('alt')).toBe('default')
  })

  it('gives SpicyAPI its monochrome mark while keeping model-family icons ahead of it', async () => {
    const ModelIcon = (await import('@/components/icons/ModelIcon.vue')).default
    const spicyapiIcon = (await import('@/assets/llm-icons/spicyapi.svg?url')).default
    const deepseekIcon = (await import('@/assets/llm-icons/deepseek-color.svg?url')).default
    const provider = mount(ModelIcon, { props: { modelId: 'spicyapi', isDark: true } })
    const deepseekModel = mount(ModelIcon, { props: { modelId: 'spicyapi/deepseek-v4.1-flash' } })
    const prefixedModel = mount(ModelIcon, { props: { modelId: 'spicyapi/custom-model' } })
    const substringModel = mount(ModelIcon, { props: { modelId: 'example-spicyapi-model' } })

    expect(provider.get('img').attributes('src')).toBe(spicyapiIcon)
    expect(provider.get('img').classes()).toContain('invert')
    expect(deepseekModel.get('img').attributes('src')).toBe(deepseekIcon)
    expect(prefixedModel.get('img').attributes('src')).toBe(spicyapiIcon)
    expect(substringModel.get('img').attributes('src')).not.toBe(spicyapiIcon)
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
