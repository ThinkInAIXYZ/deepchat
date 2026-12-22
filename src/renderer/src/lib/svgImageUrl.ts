// Load untrusted SVG in image mode, never as part of the app document.
export function svgImageUrl(markup: string): string {
  let svg = markup.replace(
    /^<svg\b(?![^>]*\sxmlns\s*=)/i,
    '<svg xmlns="http://www.w3.org/2000/svg"'
  )
  if (/\sxlink:/.test(svg)) {
    svg = svg.replace(
      /^<svg\b(?![^>]*\sxmlns:xlink\s*=)/i,
      '<svg xmlns:xlink="http://www.w3.org/1999/xlink"'
    )
  }
  return `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`
}
