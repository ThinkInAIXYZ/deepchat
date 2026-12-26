import { describe, expect, it } from 'vitest'
import { SVGSanitizer } from '@/lib/svgSanitizer'

describe('SVGSanitizer', () => {
  it('keeps escaped animation names as visible text', () => {
    const svg = '<svg><text>&#60;set&#62; &lt;animate&gt;</text></svg>'
    expect(new SVGSanitizer().sanitize(svg)).toBe(svg)
  })

  it.each(['animate', 'set', 'animateTransform'])('rejects SVG mutations via %s', (tag) => {
    expect(
      new SVGSanitizer().sanitize(`<svg><${tag} attributeName="href" to="#target" /></svg>`)
    ).toBeNull()
  })

  it.each([
    ['numeric entity in href', 'href="j&#x61;vascript:alert(1)"'],
    ['named colon entity in href', 'href="javascript&colon;alert(1)"'],
    ['named tab entity in href', 'href="java&Tab;script:alert(1)"'],
    ['numeric entity in xlink:href', 'xlink:href="j&#97;vascript:alert(1)"']
  ])('removes browser-decoded javascript URLs from %s', (_label, attribute) => {
    const sanitizer = new SVGSanitizer()
    const result = sanitizer.sanitize(
      `<svg xmlns="http://www.w3.org/2000/svg"><a ${attribute}><rect width="10" height="10"/></a></svg>`
    )

    expect(result).not.toBeNull()
    expect(result).not.toMatch(/href\s*=/i)
    expect(result).not.toMatch(/javascript/i)
  })

  it('accepts an XML declaration, DOCTYPE and comments before the svg element', () => {
    const sanitizer = new SVGSanitizer()
    const result = sanitizer.sanitize(
      '\uFEFF<?xml version="1.0" encoding="UTF-8" standalone="no"?>\n' +
        '<?xml-stylesheet type="text/css" href="icon.css"?>\n' +
        '<!DOCTYPE svg PUBLIC "-//W3C//DTD SVG 1.1//EN" "http://www.w3.org/Graphics/SVG/1.1/DTD/svg11.dtd">\n' +
        '<!-- Created with Inkscape -->\n' +
        '<svg xmlns="http://www.w3.org/2000/svg"><rect width="10" height="10"/></svg>'
    )

    expect(result).toBe(
      '<svg xmlns="http://www.w3.org/2000/svg"><rect width="10" height="10"/></svg>'
    )
  })

  it('ignores DOCTYPE delimiters inside quoted identifiers', () => {
    const sanitizer = new SVGSanitizer()

    expect(sanitizer.sanitize('<!DOCTYPE svg SYSTEM "http://[::1]/svg.dtd"><svg></svg>')).toBe(
      '<svg></svg>'
    )
    expect(sanitizer.sanitize('<!DOCTYPE svg SYSTEM "a>b.dtd"><svg></svg>')).toBe('<svg></svg>')
    expect(
      sanitizer.sanitize("<!DOCTYPE svg PUBLIC '-//[x]//EN' 'http://[::1]/a>b.dtd'><svg></svg>")
    ).toBe('<svg></svg>')
    expect(
      sanitizer.sanitize('<!DOCTYPE svg SYSTEM "a.dtd" [<!ENTITY x "y">]><svg></svg>')
    ).toBeNull()
  })
})
