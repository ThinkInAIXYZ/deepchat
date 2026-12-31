import { mount, signal, Text, View } from 'nsh'
import type { DeepchatBridge } from '@shared/contracts/bridge'
import { coreStatus } from './api'
import { setDeepchatBridge } from './api/clients/core'
import { ProvidersPage } from './features/settings/pages/ProvidersPage'
import { catalogLoaded, providerSummaries } from './stores/modelCatalogStore'
import { Button } from './ui'

const providers = ['first', 'aiapi-network', 'tokendance'].map((id) => ({
  id,
  name: id,
  apiType: 'openai-completions',
  enable: false,
  models: []
}))
const updated = signal('')
let loadFields!: () => void
let loadModels!: () => void
const fields = new Promise<void>((resolve) => {
  loadFields = resolve
})
const models = new Promise<void>((resolve) => {
  loadModels = resolve
})
let firstRead = true
let saved = false

setDeepchatBridge({
  invoke: (async (route: string, input: { providerId: string; modelId: string }) => {
    switch (route) {
      case 'providers.list':
        if (!firstRead) await fields
        firstRead = false
        // The new provider's model list arrives after the post-save credential read.
        if (saved) loadModels()
        return { providers }
      case 'providers.updateRateLimit':
        saved = true
        return {}
      case 'providers.listSummaries':
        return { providers }
      case 'onboarding.getState':
        return { state: { status: 'completed', lastActiveAt: 0, steps: [] } }
      case 'models.getProviderCatalog':
        if (input.providerId !== 'first') await models
        return { catalog: { dbProviderModels: [{ id: `${input.providerId}-model` }] } }
      case 'models.setStatus':
        updated.set(`${input.providerId}/${input.modelId}`)
    }
    return {}
  }) as DeepchatBridge['invoke'],
  on: () => () => {}
})
providerSummaries.set(providers)
coreStatus.set({ state: 'ready', pid: 1, socketPath: null, userDataPath: null, error: null })
catalogLoaded.set(true)
mount(() => (
  <View class="flex-1">
    <Button testID="load-fields" label="Load fields" onPress={() => loadFields()} />
    <Text>{updated()}</Text>
    <ProvidersPage />
  </View>
))
