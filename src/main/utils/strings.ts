// Between the pages in the content of a PDF
export const PDF_PAGE_SEPARATOR = '\n\n--- Page Separator ---\n\n'

export function sanitizeText(text: string) {
  if (typeof text !== 'string') {
    throw new Error('Input must be a string')
  }
  if (text.length === 0) {
    return text
  }
  return text
    .replace(/\\/g, '')
    .replace(/#/g, ' ')
    .replace(/\. \./g, '.')
    .replace(/(\r\n|\r)/g, '\n')
    .replace(/[ \t]+/g, ' ')
    .trim()
}
