// The text of a table cell. A line break or tab in it would start another row or column
export function tableCellText(lines: string[]): string {
  const text = lines
    .filter((line) => line.trim())
    .join(' ')
    .replace(/[\t\r\n]+/g, ' ')
  return text.trim() ? text : ''
}
