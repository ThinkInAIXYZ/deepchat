import { ProviderService } from '@/provider/providerService'

describe('ProviderService', () => {
  const createScheduler = () => ({
    sleep: vi.fn(),
    timeout: vi.fn(async <T>({ task }: { task: Promise<T> }) => await task),
    retry: vi.fn()
  })

  it('lists provider and custom models through the provider catalog port', async () => {
    const scheduler = createScheduler()
    const providerCatalogPort = {
      getProviderModels: vi.fn(() => [
        {
          id: 'gpt-5.4',
          name: 'GPT-5.4',
          group: 'default',
          providerId: 'openai'
        }
      ]),
      getCustomModels: vi.fn(() => [
        {
          id: 'gpt-5.4-mini-custom',
          name: 'GPT-5.4 Mini Custom',
          group: 'custom',
          providerId: 'openai',
          isCustom: true
        }
      ])
    }

    const service = new ProviderService({
      providerCatalogPort: providerCatalogPort as any,
      providerExecutionPort: {
        testConnection: vi.fn()
      },
      scheduler
    })

    await expect(service.listModels('openai')).resolves.toEqual({
      providerModels: [
        {
          id: 'gpt-5.4',
          name: 'GPT-5.4',
          group: 'default',
          providerId: 'openai'
        }
      ],
      customModels: [
        {
          id: 'gpt-5.4-mini-custom',
          name: 'GPT-5.4 Mini Custom',
          group: 'custom',
          providerId: 'openai',
          isCustom: true
        }
      ]
    })

    expect(providerCatalogPort.getProviderModels).toHaveBeenCalledWith('openai')
    expect(providerCatalogPort.getCustomModels).toHaveBeenCalledWith('openai')
    expect(scheduler.timeout).toHaveBeenCalledTimes(2)
  })
})
