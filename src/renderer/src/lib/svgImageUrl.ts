// Load untrusted SVG in image mode, never as part of the app document.
export function svgImageUrl(markup: string): string {
  const svg = markup.replace(/^<svg\b(?:[^"'>]|"[^"]*"|'[^']*')*>/i, (root) => {
    // Quoted values can contain both ">" and text resembling a namespace declaration.
    const attributes = root.replace(/"[^"]*"|'[^']*'/g, '')
    let namespaces = ''
    if (!/\sxmlns\s*=/.test(attributes)) namespaces += ' xmlns="http://www.w3.org/2000/svg"'
    if (/\sxlink:/.test(markup) && !/\sxmlns:xlink\s*=/.test(attributes)) {
      namespaces += ' xmlns:xlink="http://www.w3.org/1999/xlink"'
    }
    return root.slice(0, 4) + namespaces + root.slice(4)
  })
  return `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`
}
