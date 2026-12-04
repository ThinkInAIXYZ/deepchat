import { describe, expect, it } from 'vitest'
import { ModelType } from '../../../src/shared/model'
import { DEFAULT_PROVIDERS } from '../../../src/main/provider/defaults'

describe('DEFAULT_PROVIDERS', () => {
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
        // The account id is a path segment, so the profile ships the format as the field hint rather
        // than a base URL that would resolve to another vendor. It is the OpenAI-compatible base the
        // chat and embedding models use; the run and catalog endpoints derive from it.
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
  it('includes AnonRouter as a disabled built-in OpenAI-compatible provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'anonrouter',
        name: 'AnonRouter',
        apiType: 'openai-completions',
        baseUrl: 'https://api.anonrouter.ai/v1',
        enable: false,
        websites: expect.objectContaining({
          official: 'https://anonrouter.ai/',
          apiKey: 'https://anonrouter.ai/home/api-keys',
          docs: 'https://docs.anonrouter.ai/quickstart',
          models: 'https://anonrouter.ai/models',
          defaultBaseUrl: 'https://api.anonrouter.ai/v1'
        })
      })
    )
  })

  it('includes Requesty as a disabled built-in OpenAI-compatible provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'requesty',
        name: 'Requesty',
        apiType: 'openai-completions',
        baseUrl: 'https://router.requesty.ai/v1',
        enable: false,
        websites: expect.objectContaining({
          official: 'https://www.requesty.ai/',
          apiKey: 'https://app.requesty.ai/api-keys',
          docs: 'https://docs.requesty.ai',
          models: 'https://www.requesty.ai/models',
          defaultBaseUrl: 'https://router.requesty.ai/v1'
        })
      })
    )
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

  it('includes Opper as a disabled built-in OpenAI-compatible provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'opper',
        name: 'Opper',
        apiType: 'openai-completions',
        baseUrl: 'https://api.opper.ai/v3/compat',
        enable: false,
        websites: expect.objectContaining({
          official: 'https://opper.ai/',
          apiKey: 'https://platform.opper.ai',
          docs: 'https://docs.opper.ai',
          models: 'https://opper.ai/models',
          defaultBaseUrl: 'https://api.opper.ai/v3/compat'
        })
      })
    )
  })

  it('includes TrustedRouter as a disabled built-in OpenAI-compatible provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'trustedrouter',
        name: 'TrustedRouter',
        apiType: 'openai-completions',
        baseUrl: 'https://api.trustedrouter.com/v1',
        enable: false,
        websites: expect.objectContaining({
          official: 'https://trustedrouter.com/',
          apiKey: 'https://trustedrouter.com/keys',
          docs: 'https://trustedrouter.com/docs',
          models: 'https://trustedrouter.com/models',
          defaultBaseUrl: 'https://api.trustedrouter.com/v1'
        })
      })
    )
  })

  it('includes Standard Compute as a disabled built-in OpenAI-compatible provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'standardcompute',
        name: 'Standard Compute',
        apiType: 'openai-completions',
        baseUrl: 'https://api.stdcmpt.com/v1',
        enable: false,
        websites: expect.objectContaining({
          official: 'https://standardcompute.com/',
          apiKey: 'https://standardcompute.com/dashboard/api-keys',
          docs: 'https://docs.standardcompute.com/',
          models: 'https://standardcompute.com/models',
          defaultBaseUrl: 'https://api.stdcmpt.com/v1'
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

  it('includes Runcrate as a disabled built-in OpenAI-compatible provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'runcrate',
        name: 'Runcrate',
        apiType: 'openai-completions',
        baseUrl: 'https://api.runcrate.ai/v1',
        enable: false,
        websites: expect.objectContaining({
          apiKey: 'https://www.runcrate.ai/dashboard/api-keys?utm_source=deepchat',
          docs: 'https://www.runcrate.ai/docs?utm_source=deepchat',
          defaultBaseUrl: 'https://api.runcrate.ai/v1'
        })
      })
    )
  })

  it('includes CloudGPU as a disabled built-in OpenAI-compatible provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'cloudgpu',
        name: 'CloudGPU',
        apiType: 'openai-completions',
        baseUrl: 'https://cloudgpu.app/v1',
        enable: false,
        websites: expect.objectContaining({
          official: 'https://cloudgpu.app/?utm_source=deepchat',
          apiKey: 'https://cloudgpu.app/api/console?utm_source=deepchat',
          docs: 'https://cloudgpu.app/api/docs?utm_source=deepchat',
          models: 'https://cloudgpu.app/api?utm_source=deepchat',
          defaultBaseUrl: 'https://cloudgpu.app/v1'
        })
      })
    )
  })

  it('includes Wally as a disabled built-in OpenAI-compatible provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'wally',
        name: 'Wally',
        apiType: 'openai-completions',
        baseUrl: 'https://inference.runanywhere.ai/v1',
        enable: false,
        websites: expect.objectContaining({
          official: 'https://www.runwally.com/',
          apiKey: 'https://console.runanywhere.ai/',
          docs: 'https://docs.runanywhere.ai/wally-cloud/api',
          models: 'https://www.runwally.com/pricing',
          defaultBaseUrl: 'https://inference.runanywhere.ai/v1'
        })
      })
    )
  })

  it('includes UberLLM as a disabled built-in OpenAI-compatible provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'uberllm',
        name: 'UberLLM',
        apiType: 'openai-completions',
        baseUrl: 'https://api.uberllm.dev/v1',
        enable: false,
        websites: expect.objectContaining({
          official: 'https://uberllm.dev/',
          apiKey: 'https://uberllm.dev/dashboard/keys',
          docs: 'https://uberllm.dev/docs/quickstart',
          models: 'https://uberllm.dev/models',
          defaultBaseUrl: 'https://api.uberllm.dev/v1'
        })
      })
    )
  })

  it('includes Wiro AI as a disabled built-in OpenAI-compatible provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'wiro',
        name: 'Wiro AI',
        apiType: 'openai-completions',
        baseUrl: 'https://llm.wiro.ai/v1',
        enable: false,
        websites: expect.objectContaining({
          official: 'https://wiro.ai/',
          apiKey: 'https://wiro.ai/panel/project/new',
          docs: 'https://wiro.ai/docs/completions-api',
          models: 'https://wiro.ai/models?categories=llm-tool-call',
          defaultBaseUrl: 'https://llm.wiro.ai/v1'
        })
      })
    )
  })

  it('includes Obscurify.ai as a disabled built-in OpenAI-compatible provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'obscurify',
        name: 'Obscurify.ai',
        apiType: 'openai-completions',
        baseUrl: 'https://obscurify.ai/v1',
        enable: false,
        websites: expect.objectContaining({
          official: 'https://obscurify.ai/?utm_source=deepchat',
          apiKey: 'https://obscurify.ai/account',
          docs: 'https://obscurify.ai/api-docs',
          models: 'https://obscurify.ai/model_cards',
          defaultBaseUrl: 'https://obscurify.ai/v1'
        })
      })
    )
  })

  it('includes AI Stupid Level as a disabled built-in OpenAI-compatible provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'aistupidlevel',
        name: 'AI Stupid Level',
        apiType: 'openai-completions',
        baseUrl: 'https://aistupidlevel.info/v1',
        enable: false,
        websites: expect.objectContaining({
          official: 'https://aistupidlevel.info/',
          apiKey: 'https://aistupidlevel.info/router/keys',
          docs: 'https://aistupidlevel.info/router/docs',
          models: 'https://aistupidlevel.info/router/docs#strategies',
          defaultBaseUrl: 'https://aistupidlevel.info/v1'
        })
      })
    )
  })

  it('includes DemonRoute as a disabled built-in OpenAI-compatible provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'demonroute',
        name: 'DemonRoute',
        apiType: 'openai-completions',
        baseUrl: 'https://api.demonroute.com/v1',
        enable: false,
        websites: expect.objectContaining({
          official: 'https://demonroute.com/',
          docs: 'https://demonroute.com/integrations',
          models: 'https://demonroute.com/models',
          defaultBaseUrl: 'https://api.demonroute.com/v1'
        })
      })
    )
  })

  it('includes Cheaper Inference as a disabled built-in OpenAI-compatible provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'cheaper-inference',
        name: 'Cheaper Inference',
        apiType: 'openai-completions',
        baseUrl: 'https://api.cheaperinference.com/v1',
        enable: false,
        websites: expect.objectContaining({
          official: 'https://www.cheaperinference.com/',
          apiKey: 'https://www.cheaperinference.com/dashboard/keys',
          docs: 'https://www.cheaperinference.com/docs',
          models: 'https://www.cheaperinference.com/markets',
          defaultBaseUrl: 'https://api.cheaperinference.com/v1'
        })
      })
    )
  })

  it('includes FutureInfra as a disabled built-in OpenAI-compatible provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'futureinfra',
        name: 'FutureInfra',
        apiType: 'openai-completions',
        baseUrl: 'https://futureinfra.ai/v1/ai',
        enable: false,
        websites: expect.objectContaining({
          official: 'https://futureinfra.ai/ai/',
          apiKey: 'https://futureinfra.ai/console/?screen=ai-router',
          docs: 'https://futureinfra.ai/docs/',
          models: 'https://futureinfra.ai/ai/',
          defaultBaseUrl: 'https://futureinfra.ai/v1/ai'
        })
      })
    )
  })

  it('includes cheapaimodel as a disabled built-in OpenAI-compatible provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'cheapaimodel',
        name: 'cheapaimodel',
        apiType: 'openai-completions',
        baseUrl: 'https://api.cheapaimodel.ai/v1',
        enable: false,
        websites: expect.objectContaining({
          official: 'https://cheapaimodel.ai/?utm_source=deepchat',
          apiKey: 'https://console.cheapaimodel.ai/keys?utm_source=deepchat',
          docs: 'https://cheapaimodel.ai/docs?utm_source=deepchat',
          models: 'https://cheapaimodel.ai/models?utm_source=deepchat',
          defaultBaseUrl: 'https://api.cheapaimodel.ai/v1'
        })
      })
    )
  })

  it('includes onomeo as a disabled built-in OpenAI-compatible provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'onomeo',
        name: 'onomeo',
        apiType: 'openai-completions',
        baseUrl: 'https://onomeo.com/v1',
        enable: false,
        websites: expect.objectContaining({
          official: 'https://onomeo.com/?utm_source=deepchat',
          apiKey: 'https://onomeo.com/dashboard?utm_source=deepchat',
          docs: 'https://onomeo.com/integrations?utm_source=deepchat',
          models: 'https://onomeo.com/models?utm_source=deepchat',
          defaultBaseUrl: 'https://onomeo.com/v1'
        })
      })
    )
  })

  it('includes LLMTR as a disabled built-in OpenAI-compatible provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'llmtr',
        name: 'LLMTR',
        apiType: 'openai-completions',
        baseUrl: 'https://llmtr.com/v1',
        enable: false,
        websites: expect.objectContaining({
          official: 'https://llmtr.com/?utm_source=deepchat',
          apiKey: 'https://llmtr.com/dashboard/keys?utm_source=deepchat',
          docs: 'https://llmtr.com/docs/?utm_source=deepchat',
          models: 'https://llmtr.com/models?utm_source=deepchat',
          defaultBaseUrl: 'https://llmtr.com/v1'
        })
      })
    )
  })

  it('includes Synap as a disabled built-in OpenAI-compatible provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'synap',
        name: 'Synap',
        apiType: 'openai-completions',
        baseUrl: 'https://synap402.com/v1',
        enable: false,
        websites: expect.objectContaining({
          official: 'https://synap402.com/',
          apiKey: 'https://synap402.com/ai/account.html#keys',
          docs: 'https://synap402.com/docs.html',
          models: 'https://synap402.com/models.html',
          defaultBaseUrl: 'https://synap402.com/v1'
        })
      })
    )
  })

  it('includes TeamoRouter as a disabled built-in OpenAI-compatible provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'teamorouter',
        name: 'TeamoRouter',
        apiType: 'openai-completions',
        baseUrl: 'https://api.teamorouter.com/v1',
        enable: false,
        websites: expect.objectContaining({
          official: 'https://teamorouter.com/?utm_source=deepchat',
          apiKey: 'https://teamorouter.com/dashboard?utm_source=deepchat',
          docs: 'https://teamorouter.com/docs?utm_source=deepchat',
          models: 'https://teamorouter.com/models?utm_source=deepchat',
          defaultBaseUrl: 'https://api.teamorouter.com/v1'
        })
      })
    )
  })

  it('includes Straitly as a disabled built-in OpenAI-compatible provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'straitly',
        name: 'Straitly',
        apiType: 'openai-completions',
        baseUrl: 'https://api.straitly.ai/v1',
        enable: false,
        websites: expect.objectContaining({
          official: 'https://straitly.ai/',
          apiKey: 'https://straitly.ai/app/keys',
          docs: 'https://straitly.ai/docs/quickstart',
          models: 'https://straitly.ai/models',
          defaultBaseUrl: 'https://api.straitly.ai/v1'
        })
      })
    )
  })

  it('includes Morse as a disabled built-in OpenAI-compatible provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'morse',
        name: 'Morse',
        apiType: 'openai-completions',
        baseUrl: 'https://inference.trymorse.ai/v1',
        enable: false,
        websites: expect.objectContaining({
          official: 'https://trymorse.ai/inference',
          apiKey: 'https://console.trymorse.ai',
          docs: 'https://trymorse.ai/inference/docs',
          models: 'https://trymorse.ai/inference/models',
          defaultBaseUrl: 'https://inference.trymorse.ai/v1'
        })
      })
    )
  })

  it('includes Atlara as a disabled built-in OpenAI-compatible provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'atlara',
        name: 'Atlara',
        apiType: 'openai-completions',
        baseUrl: 'https://api.atlara.ai/v1',
        enable: false,
        websites: expect.objectContaining({
          official: 'https://atlara.ai',
          apiKey: 'https://cloud.atlara.ai',
          docs: 'https://cloud.atlara.ai/docs',
          models: 'https://api.atlara.ai/v1/model-catalogue',
          defaultBaseUrl: 'https://api.atlara.ai/v1'
        })
      })
    )
  })

  it('includes Cysuo as a disabled built-in OpenAI-compatible provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'cysuo',
        name: 'Cysuo',
        apiType: 'openai-completions',
        baseUrl: 'https://api.cysuo.com/v1',
        enable: false,
        websites: expect.objectContaining({
          official: 'https://cysuo.com',
          apiKey: 'https://cysuo.com/docs/userguide/apikey',
          docs: 'https://cysuo.com/docs/api-reference/guide',
          models: 'https://cysuo.com/model-market',
          defaultBaseUrl: 'https://api.cysuo.com/v1'
        })
      })
    )
  })

  it('includes Lazu as a disabled built-in OpenAI-compatible provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'lazu',
        name: 'Lazu',
        apiType: 'openai-completions',
        baseUrl: 'https://api.lazu.ai/v1',
        enable: false,
        websites: expect.objectContaining({
          official: 'https://lazu.ai',
          apiKey: 'https://lazu.ai/console/token',
          docs: 'https://lazu.ai/docs',
          models: 'https://lazu.ai/models',
          defaultBaseUrl: 'https://api.lazu.ai/v1'
        })
      })
    )
  })

  it('includes AtmoRouter as a disabled built-in OpenAI-compatible provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'atmorouter',
        name: 'AtmoRouter',
        apiType: 'openai-completions',
        baseUrl: 'https://atmorouter.dev/v1',
        enable: false,
        websites: expect.objectContaining({
          official: 'https://atmorouter.dev',
          apiKey: 'https://atmorouter.dev/dashboard/keys',
          docs: 'https://atmorouter.dev/docs',
          models: 'https://atmorouter.dev/models',
          defaultBaseUrl: 'https://atmorouter.dev/v1'
        })
      })
    )
  })

  it('includes Y-API as a disabled built-in OpenAI-compatible provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'yapi',
        name: 'Y-API',
        apiType: 'openai-completions',
        baseUrl: 'https://api.y-api.bestvirtualgoods.com/v1',
        enable: false,
        websites: expect.objectContaining({
          official: 'https://y-api.bestvirtualgoods.com/',
          apiKey: 'https://y-api.bestvirtualgoods.com/app/keys',
          docs: 'https://y-api.bestvirtualgoods.com/docs',
          models: 'https://y-api.bestvirtualgoods.com/models',
          defaultBaseUrl: 'https://api.y-api.bestvirtualgoods.com/v1'
        })
      })
    )
  })

  it('includes xxapi as a disabled built-in OpenAI-compatible provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'xxapi',
        name: 'xxapi',
        apiType: 'openai-completions',
        baseUrl: 'https://xxapi.ai/v1',
        enable: false,
        websites: expect.objectContaining({
          official: 'https://xxapi.ai/',
          apiKey: 'https://xxapi.ai/keys',
          docs: 'https://docs.xxapi.ai/getting-started',
          models: 'https://xxapi.ai/pricing',
          defaultBaseUrl: 'https://xxapi.ai/v1'
        })
      })
    )
  })

  it('includes WorldRouter as a disabled built-in OpenAI-compatible provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'worldrouter',
        name: 'WorldRouter',
        apiType: 'openai-completions',
        baseUrl: 'https://inference-api.worldrouter.ai/v1',
        enable: false,
        websites: expect.objectContaining({
          official: 'https://www.worldrouter.ai/',
          apiKey: 'https://www.worldrouter.ai/',
          docs: 'https://www.worldrouter.ai/docs/quickstart',
          models: 'https://www.worldrouter.ai/models',
          defaultBaseUrl: 'https://inference-api.worldrouter.ai/v1'
        })
      })
    )
  })

  it('includes AIGROW as a disabled built-in OpenAI-compatible provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'aigrow',
        name: 'AIGROW',
        apiType: 'openai-completions',
        baseUrl: 'https://aigrow.gg/v1',
        enable: false,
        websites: expect.objectContaining({
          official: 'https://aigrow.gg/ai-api',
          apiKey: 'https://aigrow.gg/dashboard/api',
          docs: 'https://aigrow.gg/ai-api/guide',
          models: 'https://aigrow.gg/ai-api',
          defaultBaseUrl: 'https://aigrow.gg/v1'
        })
      })
    )
  })

  it('includes llm.buzz as a disabled built-in OpenAI-compatible provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'llmbuzz',
        name: 'llm.buzz',
        apiType: 'openai-completions',
        baseUrl: 'https://api.llm.buzz/api/v1',
        enable: false,
        websites: expect.objectContaining({
          official: 'https://llm.buzz/',
          apiKey: 'https://app.llm.buzz',
          docs: 'https://llm.buzz',
          models: 'https://api.llm.buzz/api/v1/models',
          defaultBaseUrl: 'https://api.llm.buzz/api/v1'
        })
      })
    )
  })

  it('includes apimodels.app as a disabled built-in OpenAI-compatible provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'apimodels',
        name: 'apimodels.app',
        apiType: 'openai-completions',
        baseUrl: 'https://api.apimodels.app/v1',
        enable: false,
        websites: expect.objectContaining({
          official: 'https://apimodels.app/',
          apiKey: 'https://apimodels.app/console/api-keys',
          docs: 'https://apimodels.app/docs',
          models: 'https://apimodels.app/models',
          defaultBaseUrl: 'https://api.apimodels.app/v1'
        })
      })
    )
  })

  it('includes API Route as a disabled built-in OpenAI-compatible provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'api-route',
        name: 'API Route',
        apiType: 'openai-completions',
        baseUrl: 'https://global.api-route.com/v1',
        enable: false,
        websites: expect.objectContaining({
          official: 'https://www.api-route.com/',
          apiKey: 'https://www.api-route.com/api-keys',
          docs: 'https://www.api-route.com/docs/quickstart',
          models: 'https://www.api-route.com/pricing',
          defaultBaseUrl: 'https://global.api-route.com/v1'
        })
      })
    )
  })

  it('includes AMD GPU Cloud as a disabled built-in OpenAI-compatible provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'amd-developer',
        name: 'AMD GPU Cloud',
        apiType: 'openai-completions',
        baseUrl: 'https://developer.amd.com.cn/radeon/api/v1',
        enable: false,
        websites: expect.objectContaining({
          official: 'https://developer.amd.com.cn/radeon/',
          apiKey: 'https://developer.amd.com.cn/radeon/tokenfactory?source=deepchat',
          docs: 'https://developer.amd.com.cn/radeon/',
          models: 'https://developer.amd.com.cn/radeon/tokenfactory?source=deepchat',
          defaultBaseUrl: 'https://developer.amd.com.cn/radeon/api/v1'
        })
      })
    )
  })

  it('includes OrcaRouter as a disabled built-in OpenAI-compatible provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'orcarouter',
        name: 'OrcaRouter',
        apiType: 'openai-completions',
        baseUrl: 'https://api.orcarouter.ai/v1',
        enable: false,
        websites: expect.objectContaining({
          official: 'https://www.orcarouter.ai/',
          apiKey: 'https://www.orcarouter.ai/console/token',
          docs: 'https://docs.orcarouter.ai',
          models: 'https://www.orcarouter.ai/models',
          defaultBaseUrl: 'https://api.orcarouter.ai/v1'
        })
      })
    )
  })

  it('includes Synthorai as a disabled built-in OpenAI-compatible provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'synthorai',
        name: 'Synthorai',
        apiType: 'openai-completions',
        baseUrl: 'https://synthorai.io/v1',
        enable: false,
        websites: expect.objectContaining({
          official: 'https://synthorai.io/',
          apiKey: 'https://synthorai.io/console/api-keys',
          docs: 'https://synthorai.io/docs/',
          models: 'https://synthorai.io/models/',
          defaultBaseUrl: 'https://synthorai.io/v1'
        })
      })
    )
  })

  it('includes Modelsell as a disabled built-in OpenAI-compatible provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'modelsell',
        name: 'Modelsell',
        apiType: 'openai-completions',
        baseUrl: 'https://modelsell.com/v1',
        enable: false,
        websites: expect.objectContaining({
          official: 'https://modelsell.com/',
          apiKey: 'https://modelsell.com/console/token',
          docs: 'https://modelsell.com/docs/api-reference',
          models: 'https://modelsell.com/v1/models',
          defaultBaseUrl: 'https://modelsell.com/v1'
        })
      })
    )
  })

  it('includes GreenPT as a disabled built-in OpenAI-compatible provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'greenpt',
        name: 'GreenPT',
        apiType: 'openai-completions',
        baseUrl: 'https://api.greenpt.ai/v1',
        enable: false,
        websites: expect.objectContaining({
          apiKey: 'https://account.greenpt.ai/api/keys',
          docs: 'https://docs.greenpt.ai/get-started',
          models: 'https://api.greenpt.ai/v1/models',
          defaultBaseUrl: 'https://api.greenpt.ai/v1'
        })
      })
    )
  })

  it('includes Mistral as a disabled built-in OpenAI-compatible provider', () => {
    expect(DEFAULT_PROVIDERS).toContainEqual(
      expect.objectContaining({
        id: 'mistral',
        name: 'Mistral',
        apiType: 'mistral',
        baseUrl: 'https://api.mistral.ai/v1',
        enable: false,
        websites: expect.objectContaining({
          apiKey: 'https://console.mistral.ai/api-keys/',
          defaultBaseUrl: 'https://api.mistral.ai/v1'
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

  it('includes the basic API-key provider batch as disabled built-ins', () => {
    const providersById = new Map(DEFAULT_PROVIDERS.map((provider) => [provider.id, provider]))

    expect(providersById.get('nvidia')).toMatchObject({
      apiType: 'openai-completions',
      baseUrl: 'https://integrate.api.nvidia.com/v1',
      enable: false
    })
    expect(providersById.get('huggingface')).toMatchObject({
      apiType: 'openai-completions',
      baseUrl: 'https://router.huggingface.co/v1',
      enable: false
    })
    expect(providersById.get('moonshot-ai')).toMatchObject({
      apiType: 'openai-completions',
      baseUrl: 'https://api.moonshot.ai/v1',
      enable: false
    })
    expect(providersById.get('stepfun')).toMatchObject({
      name: 'StepFun',
      apiType: 'openai-completions',
      baseUrl: 'https://api.stepfun.com/v1',
      enable: false
    })
    expect(providersById.get('stepfun-step-plan')).toMatchObject({
      name: 'StepFun Token Plan',
      apiType: 'openai-completions',
      baseUrl: 'https://api.stepfun.com/step_plan/v1',
      enable: false,
      websites: expect.objectContaining({
        official: 'https://platform.stepfun.com/step-plan',
        docs: 'https://platform.stepfun.com/docs/zh/step-plan/quick-start',
        defaultBaseUrl: 'https://api.stepfun.com/step_plan/v1'
      })
    })
    expect(providersById.get('upstage')).toMatchObject({
      apiType: 'openai-completions',
      baseUrl: 'https://api.upstage.ai/v1/solar',
      enable: false
    })
    expect(providersById.get('alibaba-token-plan')).toMatchObject({
      apiType: 'openai-completions',
      baseUrl: 'https://token-plan.ap-southeast-1.maas.aliyuncs.com/compatible-mode/v1',
      enable: false
    })
    expect(providersById.get('alibaba-token-plan-cn')).toMatchObject({
      apiType: 'openai-completions',
      baseUrl: 'https://token-plan.cn-beijing.maas.aliyuncs.com/compatible-mode/v1',
      enable: false
    })
    expect(providersById.get('minimax-global')).toMatchObject({
      apiType: 'anthropic',
      baseUrl: 'https://api.minimax.io/anthropic/v1',
      enable: false
    })
    expect(providersById.get('opencode-go')).toMatchObject({
      name: 'OpenCode Go',
      apiType: 'openai-completions',
      baseUrl: 'https://opencode.ai/zen/go/v1',
      enable: false,
      websites: expect.objectContaining({
        official: 'https://opencode.ai/auth',
        apiKey: 'https://opencode.ai/auth',
        docs: 'https://opencode.ai/docs/zh-cn/go/',
        models: 'https://opencode.ai/zen/go/v1/models',
        defaultBaseUrl: 'https://opencode.ai/zen/go/v1'
      })
    })
    expect(providersById.get('daoxe')).toMatchObject({
      name: 'DaoXE',
      apiType: 'openai-completions',
      baseUrl: 'https://daoxe.com/v1',
      enable: false,
      websites: expect.objectContaining({
        official: 'https://daoxe.com/',
        apiKey: 'https://daoxe.com/token',
        docs: 'https://github.com/seven7763/DaoXE-AI',
        models: 'https://daoxe.com/pricing',
        defaultBaseUrl: 'https://daoxe.com/v1'
      })
    })
    expect(providersById.get('uncensoredlabs')).toMatchObject({
      name: 'UncensoredLabs',
      apiType: 'openai-completions',
      baseUrl: 'https://uncensoredlabs.dev/v1',
      enable: false,
      websites: expect.objectContaining({
        official: 'https://uncensoredlabs.dev',
        apiKey: 'https://uncensoredlabs.dev/dashboard/keys',
        docs: 'https://uncensoredlabs.dev/docs',
        models: 'https://uncensoredlabs.dev/models'
      })
    })
  })
})
