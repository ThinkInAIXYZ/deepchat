import { execFileSync } from 'node:child_process'
import ts from 'typescript'

const defaults = 'src/main/provider/defaults.ts'
const runtime = [
  'src/main/agent/dim/',
  'native/dim-host/',
  'resources/dim-sdk/',
  'scripts/prepare-dim-source.mjs',
  'resources/dim-runtime-lock.json',
  'resources/dim-native-host-lock.json'
]

const git = (...args) => execFileSync('git', args, { encoding: 'utf8' }).trimEnd()

// Read only top-level presets. Nested built-in model IDs can change independently.
function presetIds(ref) {
  const source = ts.createSourceFile(
    defaults,
    git('show', ref + ':' + defaults),
    ts.ScriptTarget.Latest
  )
  const presets = source.statements
    .filter(ts.isVariableStatement)
    .flatMap((statement) => statement.declarationList.declarations)
    .find((declaration) => declaration.name.getText(source) === 'PROVIDER_DEFAULTS')?.initializer
  if (!presets || !ts.isArrayLiteralExpression(presets)) {
    throw new Error('Expected a PROVIDER_DEFAULTS array in ' + defaults)
  }

  return new Set(
    presets.elements.map((entry) => {
      const id =
        ts.isObjectLiteralExpression(entry) &&
        entry.properties.find(
          (property) => ts.isPropertyAssignment(property) && property.name.text === 'id'
        )?.initializer
      if (!id || !ts.isStringLiteralLike(id))
        throw new Error('Expected a literal provider preset ID')
      return id.text
    })
  )
}

const [base, head] = process.argv.slice(2)
const start = git('merge-base', base, head)
const files = git(
  'diff',
  '--name-only',
  '--no-renames',
  '-z',
  start,
  head,
  '--',
  defaults,
  ...runtime
)
  .split('\0')
  .filter(Boolean)
if (files.includes(defaults) && files.length > 1) {
  const existing = presetIds(start)
  const added = [...presetIds(head)].filter((id) => !existing.has(id))
  if (added.length) {
    console.error(
      'New provider presets must use the shipped Dim runtime. Submit runtime support in a separate PR first.'
    )
    console.error('New presets:', added.join(', '))
    console.error('Runtime files:', files.filter((path) => path !== defaults).join(', '))
    process.exitCode = 1
  }
}
