import { ref, onMounted } from 'vue'

import { createDeviceClient } from '@api/DeviceClient'

export function useDeviceVersion() {
  const isWinMacOS = ref(false)
  const isMacOS = ref(false)
  const deviceClient = createDeviceClient()

  onMounted(() => {
    deviceClient.getDeviceInfo().then((deviceInfo) => {
      const isMacOSPlatform = deviceInfo.platform === 'darwin'
      isMacOS.value = isMacOSPlatform

      let isWin11Plus = false
      if (deviceInfo.platform === 'win32') {
        const buildNumber = parseInt(deviceInfo.osVersion.split('.')[2] || '0', 10)
        const win11Metadata = deviceInfo.osVersionMetadata.find((v) => v.name === 'Windows 11')
        isWin11Plus = win11Metadata ? buildNumber >= win11Metadata.build : false
      }

      isWinMacOS.value = isMacOSPlatform || isWin11Plus
    })
  })

  return {
    isWinMacOS,
    isMacOS
  }
}
