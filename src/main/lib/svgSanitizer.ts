export interface SanitizeOptions {
  allowExternalResources?: boolean
  allowScripts?: boolean
  allowForeignObjects?: boolean
  maxSize?: number
}

const DEFAULT_OPTIONS: Required<SanitizeOptions> = {
  allowExternalResources: false,
  allowScripts: false,
  allowForeignObjects: false,
  maxSize: 1024 * 1024
}

const HTML_ENTITY_MAP: Record<string, string> = {
  amp: '&',
  apos: "'",
  colon: ':',
  commat: '@',
  gt: '>',
  lt: '<',
  newline: '\n',
  quot: '"',
  tab: '\t'
}

export class SVGSanitizer {
  private options: Required<SanitizeOptions>

  constructor(options: SanitizeOptions = {}) {
    this.options = { ...DEFAULT_OPTIONS, ...options }
  }

  sanitize(svgContent: string): string | null {
    try {
      if (!svgContent || typeof svgContent !== 'string') {
        return null
      }

      if (svgContent.length > this.options.maxSize) {
        console.warn('SVG content exceeds maximum size limit')
        return null
      }

      svgContent = this.stripProlog(svgContent)

      if (!this.isValidSVGStructure(svgContent)) {
        console.warn('Invalid SVG structure')
        return null
      }

      let sanitized = svgContent

      sanitized = this.removeComments(sanitized)

      sanitized = this.removeScriptTags(sanitized)

      if (!this.options.allowForeignObjects) {
        sanitized = this.removeForeignObjects(sanitized)
      }

      sanitized = this.removeDangerousAttributes(sanitized)

      sanitized = this.removeEventHandlers(sanitized)

      sanitized = this.sanitizeUrls(sanitized)

      if (!this.validateFinalOutput(sanitized)) {
        return null
      }

      return sanitized
    } catch (error) {
      console.error('SVG sanitization error:', error)
      return null
    }
  }

  private stripProlog(content: string): string {
    let index = 0

    while (index < content.length) {
      while (index < content.length && /\s/.test(content[index])) {
        index += 1
      }

      let end = -1
      if (content.startsWith('<?xml', index)) {
        end = this.findEnd(content, index, '?>')
      } else if (content.startsWith('<!--', index)) {
        end = this.findEnd(content, index + 4, '-->')
      } else if (content.slice(index, index + 9).toUpperCase() === '<!DOCTYPE') {
        end = this.findDoctypeEnd(content, index + 9)
      }

      if (end === -1) {
        break
      }
      index = end
    }

    return /^<svg/i.test(content.slice(index, index + 4)) ? content.slice(index) : content
  }

  private findEnd(content: string, from: number, terminator: string): number {
    const position = content.indexOf(terminator, from)
    return position === -1 ? -1 : position + terminator.length
  }

  private findDoctypeEnd(content: string, from: number): number {
    for (let index = from; index < content.length; index += 1) {
      const char = content[index]
      if (char === '"' || char === "'") {
        index = content.indexOf(char, index + 1)
        if (index === -1) return -1
      } else if (char === '[') {
        return -1
      } else if (char === '>') {
        return index + 1
      }
    }
    return -1
  }

  private isValidSVGStructure(content: string): boolean {
    const hasSvgTags = /<svg[^>]*>[\s\S]*<\/svg>/i.test(content)
    if (!hasSvgTags) return false

    const startsWithSvg = /^\s*<svg/i.test(content.trim())
    if (!startsWithSvg) return false

    return true
  }

  private removeComments(content: string): string {
    content = content.replace(/<!--[\s\S]*?-->/g, (match) => {
      if (
        /<script/i.test(match) ||
        /javascript:/i.test(match) ||
        /vbscript:/i.test(match) ||
        /on\w+\s*=/i.test(match)
      ) {
        console.warn('Dangerous comment removed from SVG')
        return ''
      }
      return match
    })

    content = content.replace(/<!\[CDATA\[[\s\S]*?\]\]>/g, (match) => {
      if (/<script/i.test(match) || /javascript:/i.test(match) || /vbscript:/i.test(match)) {
        console.warn('Dangerous CDATA section removed from SVG')
        return ''
      }
      return match
    })

    return content
  }

  private removeScriptTags(content: string): string {
    return content.replace(/<script[^>]*>[\s\S]*?<\/script>/gi, '')
  }

  private removeForeignObjects(content: string): string {
    return content.replace(/<foreignObject[^>]*>[\s\S]*?<\/foreignObject>/gi, '')
  }

  private removeDangerousAttributes(content: string): string {
    const dangerousAttrPatterns = [
      /\son[a-z]+\s*=\s*["'][^"']*["']/gi,
      /\sjavascript\s*:\s*[^"'\s>]*/gi,
      /\svbscript\s*:\s*[^"'\s>]*/gi,
      /\sdata\s*:\s*text\/html[^"'\s>]*/gi,
      /\sstyle\s*=\s*["'][^"']*expression\s*\([^"']*["']/gi,
      /\sstyle\s*=\s*["'][^"']*javascript\s*:[^"']*["']/gi
    ]

    let result = content
    for (const pattern of dangerousAttrPatterns) {
      result = result.replace(pattern, '')
    }

    return result
  }

  private removeEventHandlers(content: string): string {
    const eventHandlers = [
      'onclick',
      'onload',
      'onerror',
      'onmouseover',
      'onmouseout',
      'onfocus',
      'onblur',
      'onchange',
      'onsubmit',
      'onreset',
      'onselect',
      'onkeydown',
      'onkeypress',
      'onkeyup',
      'onabort',
      'oncanplay',
      'oncanplaythrough',
      'ondurationchange',
      'onemptied',
      'onended',
      'onloadeddata',
      'onloadedmetadata',
      'onloadstart',
      'onpause',
      'onplay',
      'onplaying',
      'onprogress',
      'onratechange',
      'onseeked',
      'onseeking',
      'onstalled',
      'onsuspend',
      'ontimeupdate',
      'onvolumechange',
      'onwaiting'
    ]

    let result = content
    for (const handler of eventHandlers) {
      const pattern = new RegExp(`\\s${handler}\\s*=\\s*["'][^"']*["']`, 'gi')
      result = result.replace(pattern, '')
    }

    return result
  }

  private sanitizeUrls(content: string): string {
    let result = content

    result = result.replace(
      /(\s)(xlink:href|href|src)\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'=<>`]+))/gi,
      (
        match,
        prefix: string,
        _attrName: string,
        doubleValue?: string,
        singleValue?: string,
        unquotedValue?: string
      ) => {
        const value = doubleValue ?? singleValue ?? unquotedValue ?? ''
        return this.shouldRemoveUrlAttribute(value) ? prefix : match
      }
    )

    return result
  }

  private decodeHtmlEntities(value: string): string {
    let decoded = value

    for (let i = 0; i < 5; i++) {
      const next = decoded.replace(
        /&(?:#(\d+)|#x([0-9a-f]+)|([a-z][a-z0-9]+));?/gi,
        (
          match,
          decimal: string | undefined,
          hex: string | undefined,
          named: string | undefined
        ) => {
          if (decimal) {
            return this.decodeCodePoint(Number.parseInt(decimal, 10), match)
          }

          if (hex) {
            return this.decodeCodePoint(Number.parseInt(hex, 16), match)
          }

          if (named) {
            return HTML_ENTITY_MAP[named.toLowerCase()] ?? match
          }

          return match
        }
      )

      if (next === decoded) {
        return decoded
      }

      decoded = next
    }

    return decoded
  }

  private decodeCodePoint(codePoint: number, fallback: string): string {
    if (!Number.isFinite(codePoint) || codePoint < 0 || codePoint > 0x10ffff) {
      return fallback
    }

    try {
      return String.fromCodePoint(codePoint)
    } catch {
      return fallback
    }
  }

  private normalizeUrlProtocol(value: string): string {
    return this.removeUrlControlChars(this.decodeHtmlEntities(value).trim()).toLowerCase()
  }

  private removeUrlControlChars(value: string): string {
    let result = ''

    for (const char of value) {
      const codePoint = char.codePointAt(0)

      if (
        codePoint === undefined ||
        codePoint <= 0x20 ||
        (codePoint >= 0x7f && codePoint <= 0x9f)
      ) {
        continue
      }

      result += char
    }

    return result
  }

  private shouldRemoveUrlAttribute(value: string): boolean {
    const normalized = this.normalizeUrlProtocol(value)

    if (
      normalized.startsWith('javascript:') ||
      normalized.startsWith('vbscript:') ||
      normalized.startsWith('data:text/html')
    ) {
      return true
    }

    return !this.options.allowExternalResources && /^https?:/.test(normalized)
  }

  private containsDangerousContent(content: string): boolean {
    if (/<(?:[\w.-]+:)?(?:animate(?:Color|Motion|Transform)?|set|discard)\b/i.test(content))
      return true

    const decodedContent = this.decodeHtmlEntities(content)
    const dangerousPatterns = [
      /<script/i,
      /javascript:/i,
      /vbscript:/i,
      /on\w+\s*=/i,
      /expression\s*\(/i,
      /import\s*['"]/i,
      /@import/i,
      /<!\[CDATA\[[\s\S]*?<script/i,
      /<!\[CDATA\[[\s\S]*?javascript:/i,
      /<foreignObject/i,
      /<iframe/i,
      /<object/i,
      /<embed/i
    ]

    for (const pattern of dangerousPatterns) {
      if (pattern.test(content) || pattern.test(decodedContent)) {
        return true
      }
    }

    const commentPattern = /<!--[\s\S]*?-->/g
    let match
    while ((match = commentPattern.exec(content)) !== null) {
      const commentContent = this.decodeHtmlEntities(match[0])
      if (/<script/i.test(commentContent) || /javascript:/i.test(commentContent)) {
        return true
      }
    }

    return false
  }

  private validateFinalOutput(output: string): boolean {
    if (!output.trim().startsWith('<svg')) {
      return false
    }

    if (this.containsDangerousContent(output)) {
      return false
    }

    if (!output.trim().endsWith('</svg>')) {
      return false
    }

    return true
  }
}

export const svgSanitizer = new SVGSanitizer({
  maxSize: 1024 * 1024
})

export const createSVGSanitizer = (options?: SanitizeOptions) => new SVGSanitizer(options)
