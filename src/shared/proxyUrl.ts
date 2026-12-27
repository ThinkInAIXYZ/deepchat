const HOSTNAME_LABEL_PATTERN =
  /^[a-zA-Z0-9](?:[a-zA-Z0-9-]*[a-zA-Z0-9])?(?:\.[a-zA-Z0-9](?:[a-zA-Z0-9-]*[a-zA-Z0-9])?)*$/

export function isValidProxyUrl(url: string): boolean {
  if (!url || url.trim() === '' || /\s/.test(url)) {
    return false
  }

  try {
    const parsedUrl = new URL(url)
    if (parsedUrl.protocol !== 'http:' && parsedUrl.protocol !== 'https:') {
      return false
    }

    const { hostname, port } = parsedUrl
    if (!hostname) {
      return false
    }

    const isBracketedIpv6 = hostname.startsWith('[') && hostname.endsWith(']')
    if (!isBracketedIpv6 && !HOSTNAME_LABEL_PATTERN.test(hostname)) {
      return false
    }

    if (port) {
      const portNumber = Number(port)
      if (!Number.isInteger(portNumber) || portNumber < 1 || portNumber > 65535) {
        return false
      }
    }

    return true
  } catch {
    return false
  }
}
