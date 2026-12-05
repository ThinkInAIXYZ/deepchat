import fs from 'fs'
import path from 'path'
import { fileURLToPath, pathToFileURL } from 'url'

const __filename = fileURLToPath(import.meta.url)
const __dirname = path.dirname(__filename)

const i18nDir = path.resolve(__dirname, '../src/renderer/src/i18n/zh-CN')
const outputFile = path.resolve(__dirname, '../src/types/i18n.d.ts')

function main() {
  const files = fs.readdirSync(i18nDir).filter((file) => file.endsWith('.json'))
  const imports = files.map((file) => {
    JSON.parse(fs.readFileSync(path.join(i18nDir, file), 'utf-8'))
    return `      typeof import('../renderer/src/i18n/zh-CN/${file}')`
  })
  const typeDef = `declare module 'vue-i18n' {
  type Messages = import('./merge-locale-messages').MergeLocaleMessages<
    [
${imports.join(',\n')}
    ]
  >

  interface DefineLocaleMessage extends Messages {}
  export type { DefineLocaleMessage }
}
`

  fs.writeFileSync(outputFile, typeDef, 'utf-8')
  console.log('i18n types file generated:', outputFile)
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  main()
}
