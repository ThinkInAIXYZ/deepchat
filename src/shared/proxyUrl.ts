const EXPLICIT_HTTP_SCHEME_PATTERN = /^https?:\/\//
const HOSTNAME_LABEL_PATTERN =
  /^[a-zA-Z0-9](?:[a-zA-Z0-9-]*[a-zA-Z0-9])?(?:\.[a-zA-Z0-9](?:[a-zA-Z0-9-]*[a-zA-Z0-9])?)*$/
const PORT_SEGMENT_PATTERN = /^:\d+$/

export function isValidProxyUrl(url: string): boolean {
  if (!url || url.trim() === '' || /\s/.test(url) || url.includes('\\')) {
    return false
  }

  const schemeMatch = EXPLICIT_HTTP_SCHEME_PATTERN.exec(url)
  if (!schemeMatch) {
    return false
  }

  const rest = url.slice(schemeMatch[0].length)
  const authorityEnd = rest.search(/[/?#]/)
  const authority = authorityEnd === -1 ? rest : rest.slice(0, authorityEnd)
  if (!authority) {
    return false
  }

  const atIndex = authority.lastIndexOf('@')
  if (atIndex === 0) {
    return false
  }
  const hostPort = atIndex === -1 ? authority : authority.slice(atIndex + 1)
  if (!hostPort) {
    return false
  }

  let rawHost: string
  let portPart = ''
  if (hostPort.startsWith('[')) {
    const closingBracketIndex = hostPort.indexOf(']')
    if (closingBracketIndex === -1) {
      return false
    }
    rawHost = hostPort.slice(0, closingBracketIndex + 1)
    portPart = hostPort.slice(closingBracketIndex + 1)
  } else {
    const colonIndex = hostPort.indexOf(':')
    if (colonIndex === -1) {
      rawHost = hostPort
    } else {
      rawHost = hostPort.slice(0, colonIndex)
      portPart = hostPort.slice(colonIndex)
    }
  }

  if (!rawHost) {
    return false
  }

  if (portPart !== '') {
    if (!PORT_SEGMENT_PATTERN.test(portPart)) {
      return false
    }
    const portNumber = Number(portPart.slice(1))
    if (!Number.isInteger(portNumber) || portNumber < 1 || portNumber > 65535) {
      return false
    }
  }

  try {
    const parsedUrl = new URL(url)
    if (parsedUrl.protocol !== 'http:' && parsedUrl.protocol !== 'https:') {
      return false
    }

    const { hostname } = parsedUrl
    if (!hostname) {
      return false
    }

    const isBracketedIpv6 = hostname.startsWith('[') && hostname.endsWith(']')
    if (
      !isBracketedIpv6 &&
      (!HOSTNAME_LABEL_PATTERN.test(rawHost) || !HOSTNAME_LABEL_PATTERN.test(hostname))
    ) {
      return false
    }

    return true
  } catch {
    return false
  }
}
