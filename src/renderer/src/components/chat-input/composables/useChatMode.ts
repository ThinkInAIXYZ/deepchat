import { ref, computed, watch } from 'vue'
import { useI18n } from 'vue-i18n'

import { createConfigClient } from '@api/ConfigClient'
import { createModelClient } from '@api/ModelClient'
import { notifyRenderer } from '@renderer-notifications/rendererNotificationPort'

export type ChatMode = 'agent' | 'acp agent'

const MODE_ICONS = {
  agent: 'lucide:bot',
  'acp agent': 'lucide:bot-message-square'
} as const

const currentMode = ref<ChatMode>('agent')
const hasAcpAgents = ref<boolean>(false)
let hasLoaded = false
let loadPromise: Promise<void> | null = null
let modeUpdateVersion = 0
let hasAcpListener = false
const configClient = createConfigClient()
const modelClient = createModelClient()

export function useChatMode() {
  const { t } = useI18n()

  const currentIcon = computed(() => MODE_ICONS[currentMode.value])
  const currentLabel = computed(() => {
    if (currentMode.value === 'agent') return t('chat.mode.agent')
    return t('chat.mode.acpAgent')
  })
  const modes = computed(() => {
    const allModes = [
      { value: 'agent' as ChatMode, label: t('chat.mode.agent'), icon: MODE_ICONS.agent },
      {
        value: 'acp agent' as ChatMode,
        label: t('chat.mode.acpAgent'),
        icon: MODE_ICONS['acp agent']
      }
    ]
    if (!hasAcpAgents.value) {
      return allModes.filter((mode) => mode.value !== 'acp agent')
    }
    return allModes
  })

  const setMode = async (mode: ChatMode) => {
    if (mode === 'acp agent' && !hasAcpAgents.value) {
      console.warn('Cannot set acp agent mode: no ACP agents configured')
      return
    }

    const previousValue = currentMode.value
    const updateVersion = ++modeUpdateVersion
    currentMode.value = mode

    try {
      await configClient.setSetting('input_chatMode', mode)
    } catch (error) {
      if (modeUpdateVersion === updateVersion) {
        currentMode.value = previousValue
        notifyRenderer({
          kind: 'error',
          code: 'chat.mode.saveFailed',
          title: t('common.error.operationFailed'),
          description: t('chat.mode.saveFailed')
        })
      }
      console.error('Failed to save chat mode:', error)
    }
  }

  const checkAcpAgents = async () => {
    try {
      const acpEnabled = await configClient.getAcpEnabled()
      if (!acpEnabled) {
        hasAcpAgents.value = false
        return
      }
      const agents = await configClient.getAcpAgents()
      hasAcpAgents.value = agents.length > 0
    } catch (error) {
      console.warn('Failed to check ACP agents:', error)
      hasAcpAgents.value = false
    }
  }

  const loadMode = async () => {
    const loadVersion = modeUpdateVersion
    try {
      await checkAcpAgents()

      const saved = await configClient.getSetting('input_chatMode')
      if (modeUpdateVersion === loadVersion) {
        let savedMode: ChatMode = saved === 'acp agent' ? 'acp agent' : 'agent'

        if (saved === 'chat') {
          savedMode = 'agent'
          await configClient.setSetting('input_chatMode', 'agent')
        }

        if (savedMode === 'acp agent' && !hasAcpAgents.value) {
          currentMode.value = 'agent'
          await configClient.setSetting('input_chatMode', 'agent')
        } else {
          currentMode.value = savedMode
        }
      }
    } catch (error) {
      if (modeUpdateVersion === loadVersion) {
        currentMode.value = 'agent'
      }
      console.error('Failed to load chat mode, using default:', error)
    } finally {
      hasLoaded = true
    }
  }

  const ensureLoaded = () => {
    if (hasLoaded) return
    if (!loadPromise) {
      loadPromise = loadMode().finally(() => {
        loadPromise = null
      })
    }
  }

  ensureLoaded()

  if (!hasAcpListener) {
    hasAcpListener = true
    modelClient.onModelsChanged(({ providerId }) => {
      if (!providerId || providerId === 'acp') {
        void checkAcpAgents()
      }
    })
    configClient.onAgentsChanged(() => {
      void checkAcpAgents()
    })
  }

  watch(
    () => hasAcpAgents.value,
    (hasAgents) => {
      if (!hasAgents && currentMode.value === 'acp agent') {
        setMode('agent')
      }
    }
  )

  const refreshAcpAgents = async () => {
    await checkAcpAgents()
  }

  return {
    currentMode,
    currentIcon,
    currentLabel,
    modes,
    setMode,
    loadMode,
    refreshAcpAgents
  }
}
