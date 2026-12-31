import { describe, expect, it } from 'vitest'
import { ModelType } from '../../../src/shared/model'
import { DEFAULT_PROVIDERS } from '../../../src/main/provider/defaults'

describe('DEFAULT_PROVIDERS', () => {
  it('starts each built-in provider disabled under a unique settings ID', () => {
    const ids = DEFAULT_PROVIDERS.map((provider) => provider.id)
    expect(new Set(ids).size).toBe(ids.length)
    expect(
      DEFAULT_PROVIDERS.filter((provider) => provider.enable).map((provider) => provider.id)
    ).toEqual([])
  })

  it('includes TypeSafe as a disabled built-in System One provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'typesafe',
        name: 'TypeSafe',
        apiType: 'jev',
        baseUrl: 'https://api.typesafe.ai/v1/systemone',
        enable: false,
        websites: expect.objectContaining({
          official: 'https://typesafe.ai/',
          apiKey: 'https://console.typesafe.ai/keys',
          docs: 'https://docs.typesafe.ai/introduction',
          models: 'https://docs.typesafe.ai/models',
          defaultBaseUrl: 'https://api.typesafe.ai/v1/systemone'
        })
      })
    )
  })

  it('ships the TypeSafe fallback catalog as judgment models', () => {
    const typesafe = DEFAULT_PROVIDERS.find((provider) => provider.id === 'typesafe')

    expect(typesafe?.models?.map((model) => model.id)).toEqual(['jev-latest', 'jev-1.13.0'])
    expect(typesafe?.models?.every((model) => model.type === ModelType.Judgment)).toBe(true)
  })

  it('includes Cloudflare as a disabled built-in Workers AI provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'cloudflare',
        name: 'Cloudflare',
        apiType: 'workers-ai',
        baseUrl: '',
        enable: false,
        websites: expect.objectContaining({
          official: 'https://www.cloudflare.com/',
          apiKey: 'https://dash.cloudflare.com/?to=/:account/ai/workers-ai',
          docs: 'https://developers.cloudflare.com/workers-ai/',
          models: 'https://developers.cloudflare.com/workers-ai/models/',
          defaultBaseUrl: 'https://api.cloudflare.com/client/v4/accounts/<ACCOUNT_ID>/ai/v1'
        })
      })
    )
  })

  it('seeds only the Workers AI judgment model, leaving the chat catalog to discovery', () => {
    const cloudflare = DEFAULT_PROVIDERS.find((provider) => provider.id === 'cloudflare')

    expect(cloudflare?.models?.map((model) => model.id)).toEqual(['typesafe/jev'])
    expect(cloudflare?.models?.every((model) => model.type === ModelType.Judgment)).toBe(true)
    expect(cloudflare?.models?.every((model) => model.contextLength === 32000)).toBe(true)
  })
  it('includes LiteLLM as a disabled built-in OpenAI-compatible provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'litellm',
        name: 'LiteLLM',
        apiType: 'openai-completions',
        baseUrl: 'http://localhost:4000/v1',
        enable: false,
        websites: expect.objectContaining({
          official: 'https://www.litellm.ai/',
          apiKey: 'https://docs.litellm.ai/docs/proxy/virtual_keys',
          docs: 'https://docs.litellm.ai/docs/simple_proxy',
          models: 'https://docs.litellm.ai/docs/providers',
          defaultBaseUrl: 'http://localhost:4000/v1'
        })
      })
    )
  })

  it('includes Rapid-MLX as a disabled local OpenAI-compatible provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'rapid-mlx',
        name: 'Rapid-MLX',
        apiType: 'openai-completions',
        apiKey: '',
        baseUrl: 'http://localhost:8000/v1',
        enable: false,
        websites: expect.objectContaining({
          official: 'https://rapidmlx.com',
          apiKey: 'https://github.com/raullenchai/Rapid-MLX/blob/main/docs/guides/server.md',
          docs: 'https://github.com/raullenchai/Rapid-MLX#readme',
          models: 'https://github.com/raullenchai/Rapid-MLX#choose-your-model',
          defaultBaseUrl: 'http://localhost:8000/v1'
        })
      })
    )
  })

  it('includes dory2-metal as a disabled local OpenAI-compatible provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'dory2-metal',
        name: 'dory2-metal',
        apiType: 'openai-completions',
        apiKey: '',
        baseUrl: 'http://127.0.0.1:8427/v1',
        enable: false,
        websites: expect.objectContaining({
          official: 'https://github.com/maralski/dory2-metal',
          defaultBaseUrl: 'http://127.0.0.1:8427/v1'
        })
      })
    )
  })

  it('includes Trace Engine as a disabled local OpenAI-compatible provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'trace-engine',
        name: 'Trace Engine',
        apiType: 'openai-completions',
        apiKey: '',
        baseUrl: 'http://127.0.0.1:47631/v1',
        enable: false,
        websites: expect.objectContaining({
          official: 'https://yourtraceapp.com/engine',
          defaultBaseUrl: 'http://127.0.0.1:47631/v1'
        })
      })
    )
  })

  it('includes OpenLLM as a disabled built-in provider pointing at the local daemon', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'openllm',
        name: 'OpenLLM',
        apiType: 'openai-completions',
        apiKey: '',
        baseUrl: 'http://127.0.0.1:8787/v1',
        enable: false,
        websites: expect.objectContaining({
          official: 'https://www.openllm.sh',
          apiKey: 'https://www.openllm.sh/sign-in',
          docs: 'https://docs.openllm.sh',
          models: 'https://docs.openllm.sh/routing',
          defaultBaseUrl: 'http://127.0.0.1:8787/v1'
        })
      })
    )
  })

  it('includes Kimi For Coding as a disabled built-in Anthropic-compatible provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'kimi-for-coding',
        name: 'Kimi For Coding',
        apiType: 'anthropic',
        baseUrl: 'https://api.kimi.com/coding/',
        enable: false,
        websites: expect.objectContaining({
          apiKey: 'https://www.kimi.com/code/console',
          docs: 'https://www.kimi.com/code/docs/en/third-party-tools/other-coding-agents.html',
          defaultBaseUrl: 'https://api.kimi.com/coding/'
        })
      })
    )
  })

  it('includes GenMagic as a disabled built-in OpenAI-compatible provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'genmagic',
        name: 'GenMagic',
        apiType: 'openai-completions',
        apiKey: '',
        baseUrl: 'https://www.genmagic.co/api/v1',
        enable: false,
        websites: expect.objectContaining({
          official: 'https://genmagic.co',
          apiKey: 'https://genmagic.co/get-api-key',
          docs: 'https://genmagic.co/developers',
          models: 'https://genmagic.co/models'
        })
      })
    )
  })

  it('includes Impact Relay as a disabled built-in OpenAI-compatible provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'impact-relay',
        name: 'Impact Relay',
        apiType: 'openai-completions',
        apiKey: '',
        baseUrl: 'https://api.impact-relay.com/v1',
        enable: false,
        websites: expect.objectContaining({
          official: 'https://impact-relay.com',
          apiKey: 'https://impact-relay.com/api-keys',
          docs: 'https://impact-relay.com/docs',
          models: 'https://impact-relay.com/models',
          defaultBaseUrl: 'https://api.impact-relay.com/v1'
        })
      })
    )
  })

  it('includes Brocoding as a disabled built-in OpenAI-compatible provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'brocoding',
        name: 'Brocoding',
        apiType: 'openai-completions',
        apiKey: '',
        baseUrl: 'https://brocod.ing/v1',
        enable: false,
        websites: expect.objectContaining({
          official: 'https://brocod.ing',
          apiKey: 'https://brocod.ing/keys',
          docs: 'https://brocod.ing/docs',
          models: 'https://brocod.ing/models',
          defaultBaseUrl: 'https://brocod.ing/v1'
        })
      })
    )
  })

  it('includes TopxAI as a disabled built-in OpenAI-compatible provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'topxai',
        name: 'TopxAI',
        apiType: 'openai-completions',
        apiKey: '',
        baseUrl: 'https://api.topxai.xyz/v1',
        enable: false,
        websites: expect.objectContaining({
          official: 'https://api.topxai.xyz',
          apiKey: 'https://api.topxai.xyz/keys',
          docs: 'https://api.topxai.xyz/docs/create-an-api-key-and-choose-a-route',
          models: 'https://api.topxai.xyz/pricing',
          defaultBaseUrl: 'https://api.topxai.xyz/v1'
        })
      })
    )
  })

  it('includes Lunomi as a disabled built-in OpenAI-compatible provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'lunomi',
        name: 'Lunomi',
        apiType: 'openai-completions',
        apiKey: '',
        baseUrl: 'https://api.lunomi.io/v1',
        enable: false,
        websites: expect.objectContaining({
          official: 'https://lunomi.io',
          apiKey: 'https://lunomi.io/keys',
          docs: 'https://lunomi.io/docs',
          models: 'https://lunomi.io/pricing',
          defaultBaseUrl: 'https://api.lunomi.io/v1'
        })
      })
    )
  })

  it('includes Amux AI as a disabled built-in OpenAI-compatible provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'amuxai',
        name: 'Amux AI',
        apiType: 'openai-completions',
        apiKey: '',
        baseUrl: 'https://gateway.amux.ai/v1',
        enable: false,
        websites: expect.objectContaining({
          official: 'https://amux.ai',
          apiKey: 'https://amux.ai/keys',
          docs: 'https://amux.ai/docs',
          models: 'https://amux.ai/models',
          defaultBaseUrl: 'https://gateway.amux.ai/v1'
        })
      })
    )
  })

  it('includes Inference.net as a disabled built-in OpenAI-compatible provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'inferencenet',
        name: 'Inference.net',
        apiType: 'openai-completions',
        apiKey: '',
        baseUrl: 'https://api.inference.net/v1',
        enable: false,
        websites: expect.objectContaining({
          official: 'https://inference.net',
          apiKey: 'https://inference.net/dashboard/api-keys',
          docs: 'https://inference.net/docs',
          models: 'https://inference.net/models',
          defaultBaseUrl: 'https://api.inference.net/v1'
        })
      })
    )
  })

  it('includes Sidehop as a disabled built-in OpenAI-compatible provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'sidehop',
        name: 'Sidehop',
        apiType: 'openai-completions',
        apiKey: '',
        baseUrl: 'https://api.sidehop.com/v1',
        enable: false,
        websites: expect.objectContaining({
          official: 'https://sidehop.com',
          apiKey: 'https://sidehop.com/dashboard/keys/',
          docs: 'https://sidehop.com/docs/',
          models: 'https://sidehop.com/models/',
          defaultBaseUrl: 'https://api.sidehop.com/v1'
        })
      })
    )
  })

  it('includes bf16.ai as a disabled built-in OpenAI-compatible provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'bf16',
        name: 'bf16.ai',
        apiType: 'openai-completions',
        apiKey: '',
        baseUrl: 'https://api.bf16.ai/v1',
        enable: false,
        websites: expect.objectContaining({
          official: 'https://bf16.ai',
          apiKey: 'https://bf16.ai/dashboard/keys',
          docs: 'https://bf16.ai/docs',
          models: 'https://bf16.ai/models',
          defaultBaseUrl: 'https://api.bf16.ai/v1'
        })
      })
    )
  })

  it('includes HopBase as a disabled built-in OpenAI-compatible provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'hopbase',
        name: 'HopBase',
        apiType: 'openai-completions',
        apiKey: '',
        baseUrl: 'https://api.hop-base.com/v1',
        enable: false,
        websites: expect.objectContaining({
          official: 'https://hop-base.com',
          apiKey: 'https://api.hop-base.com/login',
          docs: 'https://hop-base.com/en/docs',
          models: 'https://hop-base.com/models',
          defaultBaseUrl: 'https://api.hop-base.com/v1'
        })
      })
    )
  })

  it('includes Scrokroad as a disabled built-in OpenAI-compatible provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'scrokroad',
        name: 'Scrokroad',
        apiType: 'openai-completions',
        apiKey: '',
        baseUrl: 'https://api.scrokroad.com/v1',
        enable: false,
        websites: expect.objectContaining({
          official: 'https://scrokroad.com/?utm_source=deepchat',
          apiKey: 'https://scrokroad.com/dashboard/keys?utm_source=deepchat',
          docs: 'https://scrokroad.com/docs?utm_source=deepchat',
          models: 'https://scrokroad.com/models?utm_source=deepchat',
          defaultBaseUrl: 'https://api.scrokroad.com/v1'
        })
      })
    )
  })

  it('includes BeatAPI as a disabled built-in OpenAI-compatible provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'beatapi',
        name: 'BeatAPI',
        apiType: 'openai-completions',
        apiKey: '',
        baseUrl: 'https://api.beatapi.io/v1',
        enable: false,
        websites: expect.objectContaining({
          official: 'https://beatapi.io',
          apiKey: 'https://beatapi.io/dashboard/apikeys',
          docs: 'https://docs.beatapi.io',
          models: 'https://beatapi.io/model',
          defaultBaseUrl: 'https://api.beatapi.io/v1'
        })
      })
    )
  })

  it('includes Ainestra Cloud as a disabled built-in OpenAI-compatible provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'ainestra',
        name: 'Ainestra Cloud',
        apiType: 'openai-completions',
        apiKey: '',
        baseUrl: 'https://api.ainestracloud.com/v1',
        enable: false,
        websites: expect.objectContaining({
          official: 'https://ainestracloud.com',
          apiKey: 'https://api.ainestracloud.com/home',
          docs: 'https://docs.ainestracloud.com',
          models: 'https://ainestracloud.com/models/',
          defaultBaseUrl: 'https://api.ainestracloud.com/v1'
        })
      })
    )
  })

  it('includes Xindu as a disabled built-in OpenAI-compatible provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'xindu',
        name: 'Xindu',
        apiType: 'openai-completions',
        apiKey: '',
        baseUrl: 'https://xindu.xyz/v1',
        enable: false,
        websites: expect.objectContaining({
          official: 'https://xindu.xyz',
          apiKey: 'https://xindu.xyz/console/token',
          docs: 'https://xindu.xyz',
          models: 'https://xindu.xyz/pricing',
          defaultBaseUrl: 'https://xindu.xyz/v1'
        })
      })
    )
  })

  it('includes Scenepond as a disabled built-in OpenAI-compatible provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'scenepond',
        name: 'Scenepond',
        apiType: 'openai-completions',
        apiKey: '',
        baseUrl: 'https://open.scenepond.ai/v1',
        enable: false,
        websites: expect.objectContaining({
          official: 'https://open.scenepond.ai',
          apiKey: 'https://open.scenepond.ai/keys',
          docs: 'https://open.scenepond.ai/docs',
          models: 'https://open.scenepond.ai/models',
          defaultBaseUrl: 'https://open.scenepond.ai/v1'
        })
      })
    )
  })

  it('includes DropRouter as a disabled built-in OpenAI-compatible provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'droprouter',
        name: 'DropRouter',
        apiType: 'openai-completions',
        apiKey: '',
        baseUrl: 'https://droprouter.com/v1',
        enable: false,
        websites: expect.objectContaining({
          official: 'https://droprouter.com',
          apiKey: 'https://droprouter.com/#api-keys',
          docs: 'https://droprouter.com/docs',
          models: 'https://droprouter.com/models',
          defaultBaseUrl: 'https://droprouter.com/v1'
        })
      })
    )
  })

  it('includes Voight as a disabled built-in OpenAI-compatible provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'voight',
        name: 'Voight',
        apiType: 'openai-completions',
        apiKey: '',
        baseUrl: 'https://gateway.voight.xyz/v1',
        enable: false,
        websites: expect.objectContaining({
          official: 'https://voight.xyz',
          apiKey: 'https://dashboard.voight.xyz/keys',
          docs: 'https://docs.voight.xyz/gateway/quickstart',
          models: 'https://voight.xyz/models',
          defaultBaseUrl: 'https://gateway.voight.xyz/v1'
        })
      })
    )
  })

  it('includes AI API (aiapi.network) as a disabled built-in OpenAI-compatible provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'aiapi-network',
        name: 'AI API (aiapi.network)',
        apiType: 'openai-completions',
        apiKey: '',
        baseUrl: 'https://api.aiapi.network/v1',
        enable: false,
        websites: expect.objectContaining({
          official: 'https://aiapi.network',
          apiKey: 'https://aiapi.network/keys',
          docs: 'https://docs.aiapi.network',
          models: 'https://aiapi.network/models',
          defaultBaseUrl: 'https://api.aiapi.network/v1'
        })
      })
    )
  })

  it('includes QuickSilver Pro as a disabled built-in OpenAI-compatible provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'quicksilverpro',
        name: 'QuickSilver Pro',
        apiType: 'openai-completions',
        apiKey: '',
        baseUrl: 'https://api.quicksilverpro.io/v1',
        enable: false,
        websites: expect.objectContaining({
          official: 'https://quicksilverpro.io',
          apiKey: 'https://quicksilverpro.io/dashboard/',
          docs: 'https://quicksilverpro.io/docs/',
          models: 'https://quicksilverpro.io/models/',
          defaultBaseUrl: 'https://api.quicksilverpro.io/v1'
        })
      })
    )
  })

  it('includes SpicyAPI as a disabled built-in OpenAI-compatible provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'spicyapi',
        name: 'SpicyAPI',
        apiType: 'openai-completions',
        apiKey: '',
        baseUrl: 'https://api.spicyapi.ai/v1',
        enable: false,
        websites: expect.objectContaining({
          official: 'https://spicyapi.ai',
          apiKey: 'https://spicyapi.ai/console/keys',
          docs: 'https://docs.spicyapi.ai/docs/migrate-from-openai',
          models: 'https://spicyapi.ai/models',
          defaultBaseUrl: 'https://api.spicyapi.ai/v1'
        })
      })
    )
  })

  it('includes HaryAI as a disabled built-in OpenAI-compatible provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'haryai',
        name: 'HaryAI',
        apiType: 'openai-completions',
        apiKey: '',
        baseUrl: 'https://api.haryai.com/v1',
        enable: false,
        websites: expect.objectContaining({
          official: 'https://haryai.com/en',
          apiKey: 'https://haryai.com/en/dashboard',
          docs: 'https://haryai.com/en/docs/api',
          models: 'https://haryai.com/en/pricing',
          defaultBaseUrl: 'https://api.haryai.com/v1'
        })
      })
    )
  })

  it('includes OakLM as a disabled built-in OpenAI-compatible provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'oaklm',
        name: 'OakLM',
        apiType: 'openai-completions',
        apiKey: '',
        baseUrl: 'https://api.oaklm.com/v1',
        enable: false,
        websites: expect.objectContaining({
          official: 'https://oaklm.com',
          apiKey: 'https://oaklm.com/#keys',
          docs: 'https://oaklm.com/docs',
          models: 'https://oaklm.com/models',
          defaultBaseUrl: 'https://api.oaklm.com/v1'
        })
      })
    )
  })
})
