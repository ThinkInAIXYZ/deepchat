import { getHostPorts } from '@/host/runtime'

export function ensureRegularAppOnMac(): void {
  if (process.platform !== 'darwin') {
    return
  }

  getHostPorts().lifecycle.setActivationPolicy('regular')
  getHostPorts().lifecycle.showDock?.()
}

export function activateAppOnMac(): void {
  if (process.platform !== 'darwin') {
    return
  }

  ensureRegularAppOnMac()
  getHostPorts().lifecycle.focus({ steal: true })
}
