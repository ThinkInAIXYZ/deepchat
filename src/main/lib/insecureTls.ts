import { getHostPorts } from '@/host/runtime'

export function isInsecureTlsAllowed(): boolean {
  return getHostPorts().paths.isDev() || process.env.DEEPCHAT_ALLOW_INSECURE_TLS === '1'
}
