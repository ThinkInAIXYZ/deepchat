import fs from 'fs/promises'

// Reads UTF-16 when the file starts with its byte order mark, and UTF-8 otherwise
export async function readTextFile(filePath: string): Promise<string> {
  const bytes = await fs.readFile(filePath)
  // FF FE 00 00 is the mark of UTF-32 LE, not of UTF-16 LE
  if (bytes[0] === 0xff && bytes[1] === 0xfe && !(bytes[2] === 0 && bytes[3] === 0)) {
    return new TextDecoder('utf-16le').decode(bytes)
  }
  if (bytes[0] === 0xfe && bytes[1] === 0xff) {
    return new TextDecoder('utf-16be').decode(bytes)
  }
  return bytes.toString('utf-8')
}
