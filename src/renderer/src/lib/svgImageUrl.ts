// Load untrusted SVG in image mode, never as part of the app document.
export function svgImageUrl(markup: string): string {
  const svg = markup.replace(
    /^<svg\b(?![^>]*\sxmlns\s*=)/i,
    '<svg xmlns="http://www.w3.org/2000/svg"'
  )
  return `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`
}
