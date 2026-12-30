import fs from 'fs/promises'
import os from 'os'
import path from 'path'
import { zipSync, strToU8 } from 'fflate'
import sharp from 'sharp'
import { afterEach, describe, expect, it } from 'vitest'
import * as XLSX from 'xlsx'
import { CodeFileAdapter } from '../../../src/main/file/adapters/CodeFileAdapter'
import { CsvFileAdapter } from '../../../src/main/file/adapters/CsvFileAdapter'
import { DocFileAdapter } from '../../../src/main/file/adapters/DocFileAdapter'
import { ExcelFileAdapter } from '../../../src/main/file/adapters/ExcelFileAdapter'
import { ImageFileAdapter } from '../../../src/main/file/adapters/ImageFileAdapter'
import { OpenDocumentFileAdapter } from '../../../src/main/file/adapters/OpenDocumentFileAdapter'
import { PptFileAdapter } from '../../../src/main/file/adapters/PptFileAdapter'
import { RtfFileAdapter } from '../../../src/main/file/adapters/RtfFileAdapter'
import { TextFileAdapter } from '../../../src/main/file/adapters/TextFileAdapter'
import { getMarkdownCodeFence } from '../../../src/main/file/adapters/markdownFence'

describe('file adapters', () => {
  const tempDirs: string[] = []

  afterEach(async () => {
    await Promise.all(tempDirs.map((dir) => fs.rm(dir, { recursive: true, force: true })))
    tempDirs.length = 0
  })

  async function createTempFile(name: string, content: string | Buffer): Promise<string> {
    const tempDir = await fs.mkdtemp(path.join(os.tmpdir(), 'deepchat-file-adapter-'))
    tempDirs.push(tempDir)
    const filePath = path.join(tempDir, name)
    await fs.writeFile(filePath, content)
    return filePath
  }

  describe('text encoding', () => {
    const text = 'Name,City\r\n张三,北京 😀\r\n'
    const utf16le = Buffer.from(`\uFEFF${text}`, 'utf16le')
    const utf16be = Buffer.from(utf16le).swap16()

    it.each([
      ['notes.txt', TextFileAdapter],
      ['people.csv', CsvFileAdapter],
      ['script.ts', CodeFileAdapter]
    ])('reads %s in UTF-16 with a byte order mark', async (name, Adapter) => {
      for (const bytes of [utf16le, utf16be]) {
        const adapter = new Adapter(await createTempFile(name, bytes), 1024 * 1024)
        expect(await adapter.getContent()).toBe(text)
        expect(await adapter.getLLMContent()).toContain('张三')
      }
    })

    it('keeps the text before a cut UTF-16 character and reads a lone mark as empty', async () => {
      const read = async (bytes: Buffer) =>
        new TextFileAdapter(await createTempFile('cut.txt', bytes), 1024 * 1024).getContent()
      const emoji = Buffer.from('\uFEFF好😀', 'utf16le')

      expect(await read(emoji.subarray(0, 5))).toBe('好\uFFFD')
      expect(await read(emoji.subarray(0, 6))).toBe('好\uFFFD')
      expect(await read(emoji.subarray(0, 2))).toBe('')
    })

    it('reads every other file as UTF-8, as before', async () => {
      for (const bytes of [
        Buffer.from(text),
        Buffer.from(`\uFEFF${text}`),
        Buffer.from(text).subarray(0, 13),
        utf16le.subarray(2),
        // UTF-32 LE starts with the UTF-16 LE mark
        Buffer.from([0xff, 0xfe, 0, 0, 0x41, 0, 0, 0])
      ]) {
        const adapter = new TextFileAdapter(await createTempFile('other.txt', bytes), 1024 * 1024)
        expect(await adapter.getContent()).toBe(bytes.toString('utf-8'))
      }
    })
  })

  it('generates table previews for TSV files', async () => {
    const filePath = await createTempFile(
      'people.tsv',
      'Name\tRole\nAda\tEngineer\nGrace\tAdmiral\n'
    )
    const adapter = new CsvFileAdapter(filePath, 1024 * 1024)

    const content = await adapter.getLLMContent()

    expect(content).toContain('* **Total Columns:** 2')
    expect(content).toContain('1. Name')
    expect(content).toContain('| Name | Role |')
    expect(content).toContain('| Ada | Engineer |')
  })

  it('keeps quoted CSV fields with commas, quotes and line breaks in one cell', async () => {
    const filePath = await createTempFile(
      'people.csv',
      '\uFEFFName,Notes,Age\r\n"Smith, John","said ""hi""\r\nthen left",42\r\nAda,plain,36\r\n'
    )
    const adapter = new CsvFileAdapter(filePath, 1024 * 1024)

    const content = await adapter.getLLMContent()

    expect(content).toContain('* **Total Rows:** 3')
    expect(content).toContain('* **Total Columns:** 3')
    expect(content).toContain('1. Name')
    expect(content).toContain('| Smith, John | said "hi" then left | 42 |')
    expect(content).toContain('| Ada | plain | 36 |')
  })

  it('keeps the whitespace inside quoted cells and counts a row whose only cell is a space', async () => {
    const filePath = await createTempFile('spaces.csv', 'Id,Note\n1,"  x  " \n2,plain \n" "\n')
    const adapter = new CsvFileAdapter(filePath, 1024 * 1024)

    const content = await adapter.getLLMContent()

    expect(content).toContain('* **Total Rows:** 4')
    expect(content).toContain('| 1 |   x   |')
    expect(content).toContain('| 2 | plain |')
  })

  it('escapes pipes so that a cell stays in its column', async () => {
    const filePath = await createTempFile(
      'commands.csv',
      'Name|Id,Mode a\\|b,Note\ncount,ps aux | wc -l,daily\nescaped,a\\|b,C:\\dir\nplain,ls,\n'
    )
    const adapter = new CsvFileAdapter(filePath, 1024 * 1024)

    const content = await adapter.getLLMContent()

    expect(content).toContain('* **Total Columns:** 3')
    expect(content).toContain('| Name\\|Id | Mode a\\\\\\|b | Note |\n| --- | --- | --- |')
    expect(content).toContain('| count | ps aux \\| wc -l | daily |')
    expect(content).toContain('| escaped | a\\\\\\|b | C:\\dir |')
    expect(content).toContain('| plain | ls |  |')
  })

  it.each([
    [
      'Produkt;Preis;Notiz\nKaffee;4,50;"stark; heiß, frisch"\nTee;3,20;\n',
      '| Produkt | Preis | Notiz |\n| --- | --- | --- |\n| Kaffee | 4,50 | stark; heiß, frisch |\n| Tee | 3,20 |  |\n'
    ],
    [
      '\n"Preis, netto";Menge\r\n1,5;2\r\n',
      '| Preis, netto | Menge |\n| --- | --- |\n| 1,5 | 2 |\n'
    ],
    ['Name,"a;b;c"\nx;y,2\n', '| Name | a;b;c |\n| --- | --- |\n| x;y | 2 |\n'],
    ['Name\na;b\n', '| Name |\n| --- |\n| a;b |\n'],
    ['"Name"\na;b\n', '| Name |\n| --- |\n| a;b |\n'],
    ['\n\n"Na""me;x"\na;b\n', '| Na"me;x |\n| --- |\n| a;b |\n'],
    // A quote inside unquoted text does not hide the commas after it
    [
      'A"x,y,z",B;C;D\n1,2,3,4\n',
      '| A"x | y | z" | B;C;D |\n| --- | --- | --- | --- |\n| 1 | 2 | 3 | 4 |\n'
    ],
    // A quote that is never closed is data, and so are the commas after it
    [
      'A;B;C,"D,E,F\n1,2,3,4\n',
      '| A;B;C | "D | E | F |\n| --- | --- | --- | --- |\n| 1 | 2 | 3 | 4 |\n'
    ],
    // Rows without any text are skipped, so they are not the header
    ['""\n;;\nName;Role\nAda;Engineer\n', '| Name | Role |\n| --- | --- |\n| Ada | Engineer |\n'],
    [
      ',,\nName;Role\nAda;Engineer\n,,;,\n',
      '| Name | Role |\n| --- | --- |\n| Ada | Engineer |\n| ,, | , |\n'
    ],
    [
      ' ;;\r\nName,Role\r\nAda,Engineer\r\n;;,;\r\n',
      '| Name | Role |\n| --- | --- |\n| Ada | Engineer |\n| ;; | ; |\n'
    ],
    [
      '\uFEFF,""\nName;Role\nAda;Engineer\n',
      '| Name | Role |\n| --- | --- |\n| Ada | Engineer |\n'
    ],
    // The quoted name ends past the part of the header that is read
    [
      `Name,"${';'.repeat(65530)}"\nx,1\n`,
      `| Name | ${';'.repeat(65530)} |\n| --- | --- |\n| x | 1 |\n`
    ]
  ])('takes the separator of a CSV file from its header row: %j', async (text, table) => {
    const adapter = new CsvFileAdapter(await createTempFile('prices.csv', text), 1024 * 1024)

    expect(await adapter.getLLMContent()).toContain(table)
  })

  it('keeps reading TSV rows after a quote that is never closed', async () => {
    const filePath = await createTempFile(
      'people.tsv',
      'Name\tNotes\nAda\t"unfinished\nGrace\tEngineer\nAlan\t"two\nlines"\n'
    )
    const adapter = new CsvFileAdapter(filePath, 1024 * 1024)

    const content = await adapter.getLLMContent()

    expect(content).toContain('* **Total Rows:** 4')
    expect(content).toContain('* **Total Columns:** 2')
    expect(content).toContain('| Ada | "unfinished |')
    expect(content).toContain('| Grace | Engineer |')
    expect(content).toContain('| Alan | two lines |')
  })

  it('keeps an Excel cell with line breaks or tabs in its row and column', async () => {
    const workbook = XLSX.utils.book_new()
    const sheet = XLSX.utils.aoa_to_sheet([
      ['Name', 'Address', 'City'],
      ['Ada', '1 Main St\nFloor 2\r\nDoor\t3', 'London'],
      ...Array.from({ length: 8 }, (_, i) => [`Person ${i + 3}`, `Street ${i + 3}`, 'Paris'])
    ])
    XLSX.utils.book_append_sheet(workbook, sheet, 'People')
    const bytes = XLSX.write(workbook, { type: 'buffer', bookType: 'xlsx' }) as Buffer
    const adapter = new ExcelFileAdapter(await createTempFile('people.xlsx', bytes), 1024 * 1024)

    const lines = (await adapter.getContent())?.split('\n')
    expect(lines).toHaveLength(11)
    expect(lines?.[2]).toBe('Ada\t1 Main St Floor 2 Door 3\tLondon')
    // The preview holds ten rows, so the last one must still be there
    expect(await adapter.getLLMContent()).toContain('Person 10\tStreet 10\tParis')
  })

  describe('PowerPoint files', () => {
    const xml = (body: string) => strToU8(`<?xml version="1.0" encoding="UTF-8"?>${body}`)
    const run = (text: string) => `<a:r><a:rPr b="1"/><a:t>${text}</a:t></a:r>`
    const shape = (...paragraphs: string[]) =>
      `<p:sp><p:txBody>${paragraphs.map((text) => `<a:p>${text}</a:p>`).join('')}</p:txBody></p:sp>`
    const slide = (body: string, attributes = '') =>
      xml(
        `<p:sld xmlns:a="a" xmlns:p="p"${attributes}><p:cSld><p:spTree>${body}</p:spTree></p:cSld></p:sld>`
      )
    // Slide parts in the order PowerPoint shows them, by part number
    const presentation = (partNumbers: number[]) => ({
      'ppt/presentation.xml': xml(
        `<p:presentation xmlns:p="p" xmlns:r="r"><p:sldIdLst>${partNumbers
          .map((part) => `<p:sldId id="${255 + part}" r:id="rId${part}"/>`)
          .join('')}</p:sldIdLst></p:presentation>`
      ),
      'ppt/_rels/presentation.xml.rels': xml(
        `<Relationships>${Array.from(
          { length: 10 },
          (_, index) =>
            `<Relationship Id="rId${index + 1}" Target="${index % 2 ? '/ppt/' : ''}slides/slide${index + 1}.xml"/>`
        ).join('')}</Relationships>`
      )
    })
    // Stored in name order, so slide10.xml comes before slide2.xml
    const slides = Object.fromEntries(
      [1, 10, 2, 3, 4, 5, 6, 7, 8, 9].map((part) => [
        `ppt/slides/slide${part}.xml`,
        slide(shape(run(`Part ${part}`)), part === 3 ? ' show="0"' : '')
      ])
    )
    const read = async (files: Record<string, Uint8Array>) => {
      const filePath = await createTempFile('deck.pptx', Buffer.from(zipSync(files)))
      return new PptFileAdapter(filePath, 1024 * 1024)
    }
    const partOrder = (content?: string) =>
      [...(content ?? '').matchAll(/Part (\d+)/g)].map((match) => Number(match[1]))

    it('reads slides in presentation order and keeps hidden ones', async () => {
      const order = [10, 1, 2, 3, 4, 5, 6, 7, 9]
      const adapter = await read({ ...slides, ...presentation(order) })

      const content = await adapter.getContent()
      expect(partOrder(content)).toEqual(order)
      expect(content).toMatch(/^Slide 1:\nPart 10\n\nSlide 2:\nPart 1\n/)

      const llmContent = await adapter.getLLMContent()
      expect(partOrder(llmContent)).toEqual(order)
      expect(llmContent).toContain('* **Total Slides:** 9')
    })

    it('falls back to the stored order when the slide list cannot be used', async () => {
      const stored = [1, 10, 2, 3, 4, 5, 6, 7, 8, 9]
      for (const extra of [
        {},
        { 'ppt/presentation.xml': xml('<p:presentation/>') },
        { ...presentation([2, 1]), 'ppt/_rels/presentation.xml.rels': xml('<broken') },
        presentation([2, 1, 11])
      ]) {
        const adapter = await read({ ...slides, ...extra })
        expect(partOrder(await adapter.getContent())).toEqual(stored)
      }
    })

    it('keeps the runs of a paragraph on one line and shapes in slide order', async () => {
      const cell = (text: string) => `<a:tc><a:txBody><a:p>${run(text)}</a:p></a:txBody></a:tc>`
      const body = [
        shape(
          run('Revenue was') + run(' ') + run('not') + run(' down'),
          run('First') + '<a:br/>' + run('second'),
          ''
        ),
        `<p:graphicFrame><a:graphic><a:graphicData><a:tbl><a:tr>${cell('Desk')}${cell('40')}</a:tr></a:tbl></a:graphicData></a:graphic></p:graphicFrame>`,
        `<p:grpSp>${shape(run('Grouped'))}</p:grpSp>`,
        shape(run('Closing'))
      ].join('')
      const adapter = await read({ 'ppt/slides/slide1.xml': slide(body) })

      expect((await adapter.getContent())?.split('\n')).toEqual([
        'Slide 1:',
        'Revenue was not down',
        'First',
        'second',
        'Desk\t40',
        'Grouped',
        'Closing'
      ])
    })

    it('keeps the cells of a table row on one line, also when one is empty', async () => {
      const cell = (paragraphs: string[], attributes = '') =>
        `<a:tc${attributes}><a:txBody>${paragraphs.map((text) => `<a:p>${text}</a:p>`).join('')}</a:txBody></a:tc>`
      const table = (...rows: string[][]) =>
        `<p:graphicFrame><a:graphic><a:graphicData><a:tbl><a:tblGrid/>${rows
          .map((cells) => `<a:tr h="1">${cells.join('')}</a:tr>`)
          .join('')}</a:tbl></a:graphicData></a:graphic></p:graphicFrame>`
      const body =
        table(
          [cell([run('Item')], ' gridSpan="2"'), cell([''], ' hMerge="1"'), cell([run('Note')])],
          [cell([run('Tea')]), cell([run('2 EUR')]), cell([run('hot') + '<a:br/>' + run('now')])],
          [cell([run('Cake')]), cell(['']), cell([run('fresh'), run('da\tily')])],
          [cell([run('a   b')]), cell([run('  c')]), cell(['', run('d')])]
        ) + table([cell([run('Tip'), run('Drink water')])], [cell([run('Rest')])])
      const adapter = await read({ 'ppt/slides/slide1.xml': slide(body) })

      expect((await adapter.getContent())?.split('\n')).toEqual([
        'Slide 1:',
        'Item\t\tNote',
        'Tea\t2 EUR\thot now',
        'Cake\t\tfresh da ily',
        'a   b\t  c\td',
        'Tip',
        'Drink water',
        'Rest'
      ])
    })
  })

  it('extracts readable text from RTF files', async () => {
    const filePath = await createTempFile('note.rtf', '{\\rtf1\\ansi Hello\\par World}')
    const adapter = new RtfFileAdapter(filePath, 1024 * 1024)

    const content = await adapter.getContent()

    expect(content).toBe('Hello\nWorld')
  })

  it('keeps values in separate cells and rows when reading an RTF table', async () => {
    const rtf = String.raw`{\rtf1\ansi
\trowd\cellx1800\cellx3600\pard\intbl Qty\cell Price\cell\row
\trowd\cellx1800\cellx3600\pard\intbl 2\cell 10\cell\row}`
    const adapter = new RtfFileAdapter(await createTempFile('prices.rtf', rtf), 1024)

    expect(await adapter.getContent()).toBe('Qty\tPrice\n2\t10')
    expect(await adapter.getLLMContent()).toContain('Qty\tPrice\n2\t10')
  })

  it('keeps the column of a value after an empty first cell in an RTF table', async () => {
    const rtf = String.raw`{\rtf1\ansi Before\par
\trowd\cellx1800\cellx3600\pard\intbl\cell Price\cell\row
\trowd\cellx1800\cellx3600\pard\intbl Qty\cell\cell\row
\trowd\cellx1800\cellx3600\pard\intbl\cell 10\cell\row
\pard  After}`
    const adapter = new RtfFileAdapter(await createTempFile('gaps.rtf', rtf), 1024)

    expect(await adapter.getContent()).toBe('Before\n\tPrice\nQty\n\t10\nAfter')
  })

  it('keeps line breaks and tabs inside their RTF table cell', async () => {
    const rtf = String.raw`{\rtf1\ansi
\trowd\cellx1800\cellx3600\pard\intbl\cell Price\cell\row
\trowd\cellx1800\cellx3600\pard\intbl 2\cell\line 10\cell\row
\trowd\cellx1800\cellx3600\pard\intbl 2\line 10\cell 20\cell\row
\trowd\cellx1800\cellx3600\pard\intbl 3\tab 15\cell 30\cell\row
\pard Total\tab 60\par}`
    const adapter = new RtfFileAdapter(await createTempFile('breaks.rtf', rtf), 1024)

    const expected = '\tPrice\n2\t10\n2 10\t20\n3 15\t30\nTotal\t60'
    expect(await adapter.getContent()).toBe(expected)
    expect(await adapter.getLLMContent()).toBe(
      `\n    ## File Content\n\`\`\`\n${expected}\n\`\`\`\n`
    )
  })

  it('reads an RTF table cell with long padding in one pass', async () => {
    const padding = ' '.repeat(100_000)
    const rtf = String.raw`{\rtf1\ansi\trowd\cellx1800\cellx3600\pard\intbl Qty${padding}\cell 10\cell\row}`
    const adapter = new RtfFileAdapter(await createTempFile('padded.rtf', rtf), 1024 * 1024)

    // Takes milliseconds, or many seconds if every space starts a new scan
    expect(await adapter.getContent()).toBe('Qty\t10')
  }, 2000)

  // Header block as written by macOS TextEdit: \pardirnatural and \partightenfactor
  // start with "par", and every paragraph ends with a backslash before the newline.
  it('extracts RTF written by TextEdit without control-word residue', async () => {
    const rtf = [
      String.raw`{\rtf1\ansi\ansicpg1252\cocoartf2761`,
      String.raw`\cocoatextscaling0\cocoaplatform0{\fonttbl\f0\fswiss\fcharset0 Helvetica;\f1\fnil\fcharset0 Menlo;}`,
      String.raw`{\colortbl;\red255\green255\blue255;}`,
      String.raw`{\*\expandedcolortbl;;}`,
      String.raw`\paperw11900\paperh16840\margl1440\margr1440\vieww11520\viewh8400\viewkind0`,
      String.raw`\pard\tx720\tx1440\pardirnatural\partightenfactor0`,
      '',
      '\\f0\\fs24 \\cf0 Hello world\\',
      'Second line\\',
      String.raw`\f1 caf\'e9 \u1593?\u1585?}`
    ].join('\n')
    const filePath = await createTempFile('textedit.rtf', rtf)
    const adapter = new RtfFileAdapter(filePath, 1024 * 1024)

    const content = await adapter.getContent()

    expect(content).toBe('Hello world\nSecond line\ncafé عر')
  })

  it('skips every entry of a multi-font table and keeps escaped braces', async () => {
    const rtf = String.raw`{\rtf1\ansi{\fonttbl{\f0\fswiss Arial;}{\f1\froman Times;}}\f0 Use \{x\} and C:\\tmp\par Bye}`
    const filePath = await createTempFile('word.rtf', rtf)
    const adapter = new RtfFileAdapter(filePath, 1024 * 1024)

    const content = await adapter.getContent()

    expect(content).toBe('Use {x} and C:\\tmp\nBye')
  })

  it('keeps the text after a Unicode escape whose fallback length is not one', async () => {
    const cases: Array<[string, string]> = [
      [String.raw`{\rtf1\ansi\uc0\u1575 Hello}`, 'اHello'],
      [String.raw`{\rtf1\ansi\uc2\u1575?? Hello}`, 'ا Hello'],
      [String.raw`{\rtf1\ansi\uc2\u1575\'3f\'3f Hello}`, 'ا Hello'],
      // Control symbols and long control words count as one fallback unit each
      [String.raw`{\rtf1\uc2\u945\~?X}`, 'αX'],
      [String.raw`{\rtf1\abcdefghijklmnopqrstuvwxyzabcdef0000000001 Hello}`, 'Hello'],
      // The fallback count belongs to its group and the default of one comes back after it
      [String.raw`{\rtf1\ansi{\uc0\u945 A}\u946?B}`, 'αAβB']
    ]
    for (const [i, [rtf, expected]] of cases.entries()) {
      const filePath = await createTempFile(`unicode-fallback-${i}.rtf`, rtf)
      const content = await new RtfFileAdapter(filePath, 1024 * 1024).getContent()
      expect(content).toBe(expected)
    }
  })

  it('measures a binary payload in bytes and keeps raw UTF-8 text', async () => {
    const cases: Array<[string, string]> = [
      // "é" is two bytes in the file, so \bin2 covers exactly that character
      [String.raw`{\rtf1{\pict\bin2 é}Hello world}`, 'Hello world'],
      // \bin as the fallback unit of \u takes its payload with it
      [String.raw`{\rtf1\uc1\u945\bin3 abcX}`, 'αX'],
      // Raw line breaks inside the fallback are not units
      ['{\\rtf1\\uc1\\u945\r\n?X}', 'αX'],
      // Raw non-ASCII text outside escapes is decoded as UTF-8
      [String.raw`{\rtf1 Héllo wörld \par Ünï}`, 'Héllo wörld\nÜnï']
    ]
    for (const [i, [rtf, expected]] of cases.entries()) {
      const filePath = await createTempFile(`bin-bytes-${i}.rtf`, rtf)
      const content = await new RtfFileAdapter(filePath, 1024 * 1024).getContent()
      expect(content).toBe(expected)
    }
  })

  it('does not read the bytes of a binary payload as groups', async () => {
    const rtf = String.raw`{\rtf1{\pict\bin1 {}Hi\par Body}`
    const filePath = await createTempFile('bin.rtf', rtf)

    const content = await new RtfFileAdapter(filePath, 1024 * 1024).getContent()

    expect(content).toBe('Hi\nBody')
  })

  it('keeps the text after a malformed hex escape', async () => {
    const cases: Array<[string, string]> = [
      [String.raw`{\rtf1{\b bad\'}Next}`, 'badNext'],
      [String.raw`{\rtf1{\uc1\u945\'}X}`, 'αX'],
      [String.raw`{\rtf1 a\'zz b}`, 'azz b']
    ]
    for (const [i, [rtf, expected]] of cases.entries()) {
      const filePath = await createTempFile(`bad-hex-${i}.rtf`, rtf)
      const content = await new RtfFileAdapter(filePath, 1024 * 1024).getContent()
      expect(content).toBe(expected)
    }
  })

  it('decodes escaped RTF bytes with the code page of the document or font', async () => {
    const cases: Array<[string, string]> = [
      [
        String.raw`{\rtf1\ansi\ansicpg1252 \'93Don\'92t\'94 \'96 5 \'80, caf\'e9}`,
        '“Don’t” – 5 €, café'
      ],
      [String.raw`{\rtf1\ansi\ansicpg1251 \'cf\'f0\'e8\'e2\'e5\'f2}`, 'Привет'],
      [String.raw`{\rtf1\ansi\ansicpg936 Hi \'c4\'e3\'ba\'c3, ok}`, 'Hi 你好, ok'],
      // The second byte of ア is "A", written as a plain character
      [String.raw`{\rtf1\ansi\ansicpg932 \'83A\'83\'43}`, 'アイ'],
      // ... also as an escaped symbol
      [String.raw`{\rtf1\ansi\ansicpg932 \'83\\\'81\{\'81\} \\ \{\}}`, 'ソ＋± \\ {}'],
      // A first byte without its second one does not take a character of the next font
      [
        String.raw`{\rtf1\ansi{\fonttbl{\f0\fcharset0 Arial;}{\f1\fcharset134 SimSun;}{\f2\fcharset128 MS Gothic;}}` +
          String.raw`{\f1 \'c4}ABC \f1\'c4\f2 ABC \'c4\plain ABC}`,
        '\ufffdABC \ufffdABC ﾄABC'
      ],
      // ... but it goes on when the font stays the same, named or as the default
      [
        String.raw`{\rtf1\ansi\deff0{\fonttbl{\f0\fcharset134 SimSun;}}` +
          String.raw`\'c4\f0\'e3 \'c4\plain\'e3 {\f0\'c4}\'e3}`,
        '你 你 你'
      ],
      // The code page of a font counts when its character set does not give one
      [
        String.raw`{\rtf1\ansi\ansicpg1252{\fonttbl{\f0\cpg1251 Arial;}{\f1\fcharset1\cpg1253 Arial;}{\f2\fcharset204\cpg1252 Arial;}` +
          String.raw`{\f3{\*\fontemb\ftruetype{\*\fontfile\cpg1251 a.ttf}}Arial;}}` +
          String.raw`\f0 \'cf\'f0 \f1 \'e1 \f2 \'cf\'f0 \f3 \'e9}`,
        'Пр α Пр é'
      ],
      // The font wins over the document, only inside its group and until \plain
      [
        String.raw`{\rtf1\ansi\ansicpg1252\deff0{\fonttbl{\f0\fswiss\fcharset0 Arial;}{\f1\fnil\fcharset134 SimSun;}}` +
          String.raw`\f0 caf\'e9 {\f1 \'c4\'e3}\'e9 \f1\'ba\'c3\plain \'e9}`,
        'café 你é 好é'
      ],
      // A list bullet in a symbol font does not swallow the text after it
      [
        String.raw`{\rtf1\ansi\ansicpg936\deff0{\fonttbl\f0\fnil\fcharset134 SimSun;\f1\ftech\fcharset2 Symbol;}` +
          String.raw`{\f1 \'b7}One \'c4\'e3}`,
        '·One 你'
      ],
      // Half a character at the end of a paragraph leaves the next one alone
      [String.raw`{\rtf1\ansi\ansicpg936 a\'c4\par b}`, 'a\uFFFD\nb']
    ]
    for (const [i, [rtf, expected]] of cases.entries()) {
      const filePath = await createTempFile(`code-page-${i}.rtf`, rtf)
      const content = await new RtfFileAdapter(filePath, 1024 * 1024).getContent()
      expect(content).toBe(expected)
    }
  })

  it('keeps RTF characters that are written as control words', async () => {
    const rtf = String.raw`{\rtf1\ansi \ldblquote Don\rquote t\rdblquote  \endash  10\~km\emdash\lquote x\rquote \bullet  e\_mail}`
    const filePath = await createTempFile('special.rtf', rtf)

    const content = await new RtfFileAdapter(filePath, 1024 * 1024).getContent()

    expect(content).toBe('“Don’t” – 10\u00a0km—‘x’• e\u2011mail')
  })

  it('extracts text from OpenDocument content.xml', async () => {
    const archive = Buffer.from(
      zipSync({
        'content.xml': strToU8(`<?xml version="1.0" encoding="UTF-8"?>
          <office:document-content
            xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
            xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0">
            <office:body>
              <office:text>
                <text:h>Quarterly Notes</text:h>
                <text:p>Revenue increased.</text:p>
              </office:text>
            </office:body>
          </office:document-content>`)
      })
    )
    const filePath = await createTempFile('notes.odt', archive)
    const adapter = new OpenDocumentFileAdapter(filePath, 1024 * 1024)

    const content = await adapter.getContent()

    expect(content).toContain('Quarterly Notes')
    expect(content).toContain('Revenue increased.')
  })

  it('keeps OpenDocument paragraphs whole and in document order', async () => {
    const archive = Buffer.from(
      zipSync({
        'content.xml': strToU8(`<?xml version="1.0" encoding="UTF-8"?>
          <office:document-content
            xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
            xmlns:dc="http://purl.org/dc/elements/1.1/"
            xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0"
            xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0">
            <office:body>
              <office:text>
                <text:h>Summary</text:h>
                <text:p>Revenue was <text:span>not</text:span><text:s/>down<office:annotation><dc:creator>Ada</dc:creator><text:p>Check this</text:p></office:annotation> in <text:span>March</text:span>.</text:p>
                <text:list>
                  <text:list-item><text:p>First risk</text:p></text:list-item>
                  <text:list-item><text:p>Second risk</text:p></text:list-item>
                </text:list>
                <text:h>Costs</text:h>
                <table:table><table:table-row>
                  <table:table-cell><text:p>Desk</text:p></table:table-cell>
                  <table:table-cell><text:p>40</text:p></table:table-cell>
                </table:table-row></table:table>
                <text:p>Closing note</text:p>
              </office:text>
            </office:body>
          </office:document-content>`)
      })
    )
    const filePath = await createTempFile('report.odt', archive)

    const content = await new OpenDocumentFileAdapter(filePath, 1024 * 1024).getContent()

    expect(content?.split('\n')).toEqual([
      'Summary',
      'Revenue was not down in March.',
      'Ada',
      'Check this',
      'First risk',
      'Second risk',
      'Costs',
      'Desk\t40',
      'Closing note'
    ])
  })

  const readOdt = async (body: string) => {
    const archive = zipSync({
      'content.xml': strToU8(
        `<office:document-content xmlns:office="o" xmlns:text="t" xmlns:table="b" xmlns:draw="d"><office:body><office:text>${body}</office:text></office:body></office:document-content>`
      )
    })
    const filePath = await createTempFile('table.odt', Buffer.from(archive))
    const content = await new OpenDocumentFileAdapter(filePath, 1024 * 1024).getContent()
    return content?.split('\n')
  }

  it('keeps the cells of an OpenDocument table row on one line', async () => {
    const cell = (...paragraphs: string[]) =>
      `<table:table-cell>${paragraphs.map((text) => `<text:p>${text}</text:p>`).join('')}</table:table-cell>`
    const table = (...rows: string[]) =>
      `<table:table><table:table-column table:number-columns-repeated="3"/>${rows.join('')}</table:table>`
    const row = (...cells: string[]) => `<table:table-row>${cells.join('\n')}</table:table-row>`
    const body = [
      table(
        `<table:table-header-rows>${row(cell('Item'), '<table:covered-table-cell/>', cell('Note'))}</table:table-header-rows>`,
        row(cell('Tea'), cell('2 EUR'), cell('hot<text:line-break/>now')),
        row(cell('Cake'), cell(''), cell('fresh', 'da<text:tab/>ily')),
        row(cell(''), cell(''), cell(''))
      ),
      table(row(cell('Tip', 'Drink water'))),
      table(
        row(
          cell('Side'),
          `<table:table-cell>${table(row(cell('a'), cell('b')))}</table:table-cell>`
        )
      ),
      `<text:p>Boxed<draw:text-box>${table(row(cell('c'), cell('d')))}</draw:text-box></text:p>`
    ].join('')

    expect(await readOdt(body)).toEqual([
      'Item\t\tNote',
      'Tea\t2 EUR\thot now',
      'Cake\t\tfresh da ily',
      'Tip',
      'Drink water',
      'Side',
      'a\tb',
      'Boxed',
      'c\td'
    ])
  })

  it('expands the repeated cells and rows of an OpenDocument table', async () => {
    const cell = (text: string, attributes = '') =>
      `<table:table-cell ${attributes}><text:p>${text}</text:p></table:table-cell>`
    const repeated = (count: number) => `table:number-columns-repeated="${count}"`

    expect(
      await readOdt(
        '<table:table>' +
          `<table:table-row>${cell('Tea')}<table:table-cell ${repeated(2)}/>${cell('2 EUR')}</table:table-row>` +
          `<table:table-row>${cell('Total')}<table:covered-table-cell ${repeated(2)}/>${cell('4 EUR')}</table:table-row>` +
          `<table:table-row table:number-rows-repeated="2">${cell('0', repeated(3))}${cell('1')}</table:table-row>` +
          `<table:table-row table:number-rows-repeated="999999999"><table:table-cell ${repeated(4)}/></table:table-row>` +
          `<table:table-row>${cell('End')}<table:table-cell ${repeated(999999999)}/></table:table-row>` +
          '</table:table>'
      )
    ).toEqual(['Tea\t\t\t2 EUR', 'Total\t\t\t4 EUR', '0\t0\t0\t1', '0\t0\t0\t1', 'End\t'])
  })

  it.each([
    ['columns', '', 'table:number-columns-repeated="999999999"'],
    ['rows', 'table:number-rows-repeated="999999999"', '']
  ])('keeps the paragraphs of a table with too many repeated %s', async (_name, row, cell) => {
    expect(
      await readOdt(
        `<table:table><table:table-row ${row}><table:table-cell ${cell}><text:p>a</text:p></table:table-cell><table:table-cell><text:p>b</text:p></table:table-cell></table:table-row></table:table>`
      )
    ).toEqual(['a', 'b'])
  })

  it('does not count repeated cells that are not written', async () => {
    const table = (repeats: number, ...cells: string[]) =>
      `<table:table><table:table-row table:number-rows-repeated="${repeats}">${cells.map((text) => `<table:table-cell><text:p>${text}</text:p></table:table-cell>`).join('')}</table:table-row></table:table>`

    expect(
      await readOdt(table(500001, 'z') + table(900001, 'a', 'b') + table(2, 'c', 'd'))
    ).toEqual(['z', 'a', 'b', 'c\td', 'c\td'])
  })

  it('keeps the title and the spaces of an OpenDocument table', async () => {
    const cell = (text: string) => `<table:table-cell><text:p>${text}</text:p></table:table-cell>`

    expect(
      await readOdt(
        '<table:table><table:title>Prices</table:title><table:desc>Per cup</table:desc>' +
          `<table:table-row>${cell('a<text:s text:c="3"/>b')}${cell('<text:s text:c="2"/>c')}</table:table-row></table:table>`
      )
    ).toEqual(['Prices', 'Per cup', 'a   b\t  c'])
  })

  it('keeps indentation and repeated spaces of OpenDocument text', async () => {
    const archive = Buffer.from(
      zipSync({
        'content.xml': strToU8(`<?xml version="1.0" encoding="UTF-8"?>
          <office:document-content
            xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
            xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0">
            <office:body>
              <office:text>
                <text:p>
                  def total(rows):</text:p>
                <text:p><text:s text:c="4"/>for row in rows:</text:p>
                <text:p><text:span><text:s text:c="8"/></text:span>add(row)</text:p>
                <text:p><text:line-break/><text:tab/>done()</text:p>
                <text:p><text:line-break/>
                  first</text:p>
                <text:p>
                  <text:span><text:line-break/> <text:line-break/> </text:span> <text:s text:c="2"/>second<text:line-break/> third</text:p>
                <text:p>Desk <text:s text:c="3"/>40<text:s/><text:span> EUR</text:span><text:s text:c="2"/></text:p>
                <text:p>a<text:s text:c="0"/>b<text:s text:c="x"/>c</text:p>
                <text:p>a<text:s text:c="999999999999"/>b</text:p>
              </office:text>
            </office:body>
          </office:document-content>`)
      })
    )
    const filePath = await createTempFile('code.odt', archive)

    const content = await new OpenDocumentFileAdapter(filePath, 1024 * 1024).getContent()

    expect(content?.split('\n')).toEqual([
      'def total(rows):',
      '    for row in rows:',
      '        add(row)',
      '\tdone()',
      'first',
      '  second',
      ' third',
      'Desk    40  EUR',
      'ab c',
      `a${' '.repeat(1000)}b`
    ])
  })

  it('flattens transparent PNG pixels onto white when converting to JPEG', async () => {
    const pngBuffer = await sharp({
      create: {
        width: 16,
        height: 16,
        channels: 4,
        background: { r: 0, g: 0, b: 0, alpha: 0 }
      }
    })
      .png()
      .toBuffer()

    const filePath = await createTempFile('transparent.png', pngBuffer)
    const adapter = new ImageFileAdapter(filePath, 1024 * 1024)

    for (const dataUrl of [await adapter.getThumbnail(), await adapter.getLLMContent()]) {
      expect(dataUrl).toBeDefined()
      expect(dataUrl!.startsWith('data:image/jpeg;base64,')).toBe(true)

      const jpegBuffer = Buffer.from(dataUrl!.slice('data:image/jpeg;base64,'.length), 'base64')
      const { data } = await sharp(jpegBuffer).raw().toBuffer({ resolveWithObject: true })

      expect(data[0]).toBeGreaterThan(240)
      expect(data[1]).toBeGreaterThan(240)
      expect(data[2]).toBeGreaterThan(240)
    }
  })

  describe('Word documents', () => {
    const xml = (body: string) =>
      strToU8(`<?xml version="1.0" encoding="UTF-8" standalone="yes"?>${body}`)
    const paragraph = ({ text, style }: { text: string; style?: string }) => {
      const pPr = style ? `<w:pPr><w:pStyle w:val="${style}"/></w:pPr>` : ''
      return `<w:p>${pPr}<w:r><w:t>${text}</w:t></w:r></w:p>`
    }
    const makeDocx = async (content: string | Array<{ text: string; style?: string }>) => {
      const body = typeof content === 'string' ? content : content.map(paragraph).join('')
      const files: Record<string, Uint8Array> = {
        '[Content_Types].xml': xml(
          '<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">' +
            '<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>' +
            '<Default Extension="xml" ContentType="application/xml"/>' +
            '<Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>' +
            '<Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>' +
            '</Types>'
        ),
        '_rels/.rels': xml(
          '<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">' +
            '<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>' +
            '</Relationships>'
        ),
        'word/_rels/document.xml.rels': xml(
          '<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">' +
            '<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>' +
            '</Relationships>'
        ),
        'word/styles.xml': xml(
          '<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">' +
            '<w:style w:type="paragraph" w:styleId="Heading1"><w:name w:val="heading 1"/></w:style>' +
            '<w:style w:type="paragraph" w:styleId="Heading2"><w:name w:val="heading 2"/></w:style>' +
            '</w:styles>'
        ),
        'word/document.xml': xml(
          `<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>${body}</w:body></w:document>`
        )
      }
      const filePath = await createTempFile('sample.docx', Buffer.from(zipSync(files)))
      return new DocFileAdapter(filePath, 1024 * 1024)
    }

    it('keeps heading markers on their own pages when text precedes the first heading', async () => {
      const adapter = await makeDocx([
        { text: 'Intro paragraph' },
        { text: 'First Section', style: 'Heading1' },
        { text: 'Body one' },
        { text: 'Second Section', style: 'Heading2' },
        { text: 'Body two' }
      ])

      const content = await adapter.getLLMContent()

      expect(content).toContain('* **Total Pages:** 3')
      const pages = content!.split(/### Page \d+/).slice(1)
      expect(pages).toHaveLength(3)
      expect(pages[0]).toContain('Intro paragraph')
      expect(pages[0]).not.toMatch(/^#\s*$/m)
      expect(pages[1]).toContain('# First Section')
      expect(pages[1]).toContain('Body one')
      expect(pages[1]).not.toMatch(/^##\s*$/m)
      expect(pages[2]).toContain('## Second Section')
      expect(pages[2]).toContain('Body two')
    })

    it('splits normally when the document begins with a heading', async () => {
      const adapter = await makeDocx([
        { text: 'Opening', style: 'Heading1' },
        { text: 'Details' },
        { text: 'Next', style: 'Heading2' },
        { text: 'More details' }
      ])

      const content = await adapter.getLLMContent()

      expect(content).toContain('* **Total Pages:** 2')
      const pages = content!.split(/### Page \d+/).slice(1)
      expect(pages).toHaveLength(2)
      expect(pages[0]).toContain('# Opening')
      expect(pages[0]).toContain('Details')
      expect(pages[1]).toContain('## Next')
      expect(pages[1]).toContain('More details')
    })

    describe('tables', () => {
      const text = (value: string) => paragraph({ text: value })
      const cell = (content: string, properties = '') =>
        `<w:tc><w:tcPr>${properties}</w:tcPr>${content}</w:tc>`
      const table = (...rows: string[][]) =>
        `<w:tbl>${rows.map((cells) => `<w:tr>${cells.join('')}</w:tr>`).join('')}</w:tbl>`

      it('keeps the cells of a row together, also when one is empty', async () => {
        const adapter = await makeDocx(
          text('Before') +
            table(
              ['Item', 'Price', 'Note'].map((value) => cell(text(value))),
              [cell(text('Tea')), cell(text('2 EUR')), cell(text('a|b'))],
              [cell(text('Cake')), cell('<w:p/>'), cell(text('fresh') + text('daily'))]
            ) +
            text('After')
        )

        expect(await adapter.getContent()).toBe(
          [
            'Before',
            '',
            '| Item | Price | Note |',
            '| --- | --- | --- |',
            '| Tea | 2 EUR | a\\|b |',
            '| Cake |  | fresh<br>daily |',
            '',
            'After'
          ].join('\n')
        )
      })

      it('keeps the columns after merged cells in place', async () => {
        const adapter = await makeDocx(
          table(
            [cell(text('Name'), '<w:gridSpan w:val="2"/>'), cell(text('Age'))],
            [cell(text('Ann'), '<w:vMerge w:val="restart"/>'), cell(text('Lee')), cell(text('30'))],
            [cell('<w:p/>', '<w:vMerge/>'), cell(text('Ray')), cell(text('31'))]
          )
        )

        expect(await adapter.getContent()).toBe(
          [
            '| Name |  | Age |',
            '| --- | --- | --- |',
            '| Ann | Lee | 30 |',
            '|  | Ray | 31 |'
          ].join('\n')
        )
      })

      it('leaves the tables as paragraphs when a row starts after the first column', async () => {
        const adapter = await makeDocx(
          table(
            ['Day', 'Name', 'Amount'].map((value) => cell(text(value))),
            ['<w:trPr><w:gridBefore w:val="1"/></w:trPr>', cell(text('Alice')), cell(text('5'))]
          )
        )

        expect(await adapter.getContent()).toBe('Day\n\nName\n\nAmount\n\nAlice\n\n5')
      })

      it.each(['-1', '0', 'x'])('keeps the text of a cell with the width %s', async (width) => {
        const adapter = await makeDocx(
          table([cell(text('Keep'), `<w:gridSpan w:val="${width}"/>`), cell(text('Next'))])
        )

        expect(await adapter.getContent()).toBe('| Keep | Next |\n| --- | --- |')
      })

      it('leaves a table that is wider than Word allows as paragraphs', async () => {
        const wide = (columns: number) => cell(text('Wide'), `<w:gridSpan w:val="${columns}"/>`)

        const one = await makeDocx(table([wide(999999999)], [cell(text('Next'))]))
        expect(await one.getContent()).toBe('Wide\n\nNext')
        const several = await makeDocx(table([wide(40), wide(24)], [cell(text('Next'))]))
        expect(await several.getContent()).toBe('Wide\n\nWide\n\nNext')
        const widest = await makeDocx(table([wide(40), wide(23)], [cell(text('Next'))]))
        expect((await widest.getContent())!.split('\n')[0]).toBe(
          `| Wide |${'  |'.repeat(39)} Wide |${'  |'.repeat(22)}`
        )
      })

      it('leaves tables used as a text box or for page layout as paragraphs', async () => {
        const inner = table([cell(text('a')), cell(text('b'))])
        const adapter = await makeDocx(
          table([cell(text('Tip') + text('Drink water'))]) +
            text('Between') +
            table([cell(text('Side')), cell(inner + text('End'))])
        )

        expect(await adapter.getContent()).toBe(
          ['Tip', 'Drink water', 'Between', 'Side', '| a | b |\n| --- | --- |', 'End'].join('\n\n')
        )
      })
    })
  })

  describe('code fence wrapping', () => {
    const fence = (length: number) => '`'.repeat(length)
    // Backtick runs that open or close a fence at column zero, with an optional info string
    // such as ```js. Indented lines are ignored so that leading spaces on a fence are caught.
    const fenceRuns = (output: string | undefined) =>
      (output ?? '')
        .split('\n')
        .map((line) => line.match(/^(`{3,})[^`]*$/)?.[1])
        .filter((run): run is string => run !== undefined)
    // The outer fence is the first and last fence line; everything between is file content.
    // With fewer than two fence lines the runs are returned as they are, so the assertion fails.
    const outerFences = (output: string | undefined) => {
      const runs = fenceRuns(output)
      return runs.length < 2 ? runs : [runs[0], runs[runs.length - 1]]
    }

    const plain = 'const a = 1\n'
    const withTriple = '# Title\n\n```js\nconsole.log(1)\n```\n'
    const withQuad = 'outer\n````\n```js\nconsole.log(1)\n```\n````\n'
    const rtf = (lines: string[]) => `{\\rtf1\\ansi ${lines.join('\\par ')}}`

    it('sizes the fence from the longest backtick run in the content', () => {
      expect(getMarkdownCodeFence(undefined)).toBe('```')
      expect(getMarkdownCodeFence('')).toBe('```')
      expect(getMarkdownCodeFence('plain `text` with ``runs``')).toBe('```')
      expect(getMarkdownCodeFence(withTriple)).toBe('````')
      expect(getMarkdownCodeFence(withQuad)).toBe('`````')
      expect(getMarkdownCodeFence('``````')).toBe('```````')
    })

    const textCases = [
      ['plain', plain, 3],
      ['triple backticks', withTriple, 4],
      ['longer backtick runs', withQuad, 5]
    ] as const

    describe.each([
      ['notes.txt', TextFileAdapter, (content: string) => content],
      ['readme.md', CodeFileAdapter, (content: string) => content],
      ['note.rtf', RtfFileAdapter, (content: string) => rtf(content.trimEnd().split('\n'))]
    ] as const)('%s', (name, Adapter, encode) => {
      it.each(textCases)(
        'wraps content with %s in a matching fence',
        async (_case, content, length) => {
          const adapter = new Adapter(await createTempFile(name, encode(content)), 1024 * 1024)
          const output = await adapter.getLLMContent()

          expect(outerFences(output)).toEqual([fence(length), fence(length)])
          expect(output).toContain(content.trimEnd().split('\n')[0])
        }
      )
    })

    it('keeps the exact text and code output for plain content', async () => {
      const text = new TextFileAdapter(await createTempFile('notes.txt', plain), 1024 * 1024)
      const code = new CodeFileAdapter(await createTempFile('script.ts', plain), 1024 * 1024)

      expect(await text.getLLMContent()).toBe('\n    ## File Content\n```\nconst a = 1\n\n```\n')
      expect(await code.getLLMContent()).toBe('\n```typescript\nconst a = 1\n\n```')
    })

    it('keeps the language tag on a longer code fence', async () => {
      const code = new CodeFileAdapter(await createTempFile('readme.md', withTriple), 1024 * 1024)

      expect(await code.getLLMContent()).toBe(
        '\n````markdown\n# Title\n\n```js\nconsole.log(1)\n```\n\n````'
      )
    })

    describe('multiline attachment with a nested code block and a trailing heading', () => {
      const content = 'Intro\n\n```js\nlet x = 1\n```\n\n# Still file text'
      const wrapped = '````\n' + content + '\n````'

      it.each([
        ['notes.txt', TextFileAdapter, (text: string) => text],
        ['readme.md', CodeFileAdapter, (text: string) => text],
        ['note.rtf', RtfFileAdapter, (text: string) => rtf(text.split('\n'))]
      ] as const)('keeps all of %s inside one code block', async (name, Adapter, encode) => {
        const adapter = new Adapter(await createTempFile(name, encode(content)), 1024 * 1024)
        const output = (await adapter.getLLMContent())!
        const lines = output.split('\n')
        const start = lines.findIndex((line) => /^`{4}[^`]*$/.test(line))

        // The outer fences sit at column zero and enclose the attachment verbatim
        expect(start).toBeGreaterThanOrEqual(0)
        const block = lines.slice(start, start + wrapped.split('\n').length)
        block[0] = block[0].replace(/[a-z]+$/, '')
        expect(block.join('\n')).toBe(wrapped)
        expect(outerFences(output)).toEqual(['````', '````'])
      })
    })

    const makeOdt = async (lines: string[]) => {
      const archive = Buffer.from(
        zipSync({
          'content.xml': strToU8(`<?xml version="1.0" encoding="UTF-8"?>
            <office:document-content
              xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
              xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0">
              <office:body><office:text>
                ${lines.map((line) => `<text:p>${line}</text:p>`).join('')}
              </office:text></office:body>
            </office:document-content>`)
        })
      )
      return new OpenDocumentFileAdapter(await createTempFile('notes.odt', archive), 1024 * 1024)
    }

    const makeDocx = async (lines: string[]) => {
      const body = lines.map((line) => `<w:p><w:r><w:t>${line}</w:t></w:r></w:p>`).join('')
      const archive = Buffer.from(
        zipSync({
          'word/document.xml': strToU8(
            `<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>${body}</w:body></w:document>`
          )
        })
      )
      return new DocFileAdapter(await createTempFile('sample.docx', archive), 1024 * 1024)
    }

    const makePptx = async (lines: string[]) => {
      const paragraphs = lines.map((line) => `<a:p><a:r><a:t>${line}</a:t></a:r></a:p>`).join('')
      const archive = Buffer.from(
        zipSync({
          'ppt/slides/slide1.xml': strToU8(
            `<?xml version="1.0" encoding="UTF-8"?><p:sld xmlns:a="a" xmlns:p="p"><p:cSld><p:spTree><p:sp><p:txBody>${paragraphs}</p:txBody></p:sp></p:spTree></p:cSld></p:sld>`
          )
        })
      )
      return new PptFileAdapter(await createTempFile('deck.pptx', archive), 1024 * 1024)
    }

    const makeXlsx = async (lines: string[]) => {
      const workbook = XLSX.utils.book_new()
      XLSX.utils.book_append_sheet(
        workbook,
        XLSX.utils.aoa_to_sheet([['Snippet'], ...lines.map((line) => [line])]),
        'Sheet1'
      )
      const bytes = XLSX.write(workbook, { type: 'buffer', bookType: 'xlsx' }) as Buffer
      return new ExcelFileAdapter(await createTempFile('sheet.xlsx', bytes), 1024 * 1024)
    }

    const documentCases = [
      ['plain', ['Hello', 'World'], 3],
      ['triple backticks', ['Hello', fence(3), 'World', fence(3)], 4],
      ['longer backtick runs', ['Hello', fence(4), fence(3), fence(4)], 5]
    ] as const

    describe.each([
      ['OpenDocument', makeOdt],
      ['PowerPoint', makePptx],
      ['Excel', makeXlsx]
    ] as const)('%s documents', (_kind, make) => {
      it.each(documentCases)(
        'wraps content with %s in a matching fence',
        async (_name, lines, length) => {
          const adapter = await make([...lines])

          expect(outerFences(await adapter.getLLMContent())).toEqual([fence(length), fence(length)])
        }
      )
    })

    // Turndown escapes backticks in Word text, so the escaped runs cannot close the fence
    it('keeps the three-backtick fence for Word documents whose backticks are escaped', async () => {
      const adapter = await makeDocx(['Hello', fence(4), fence(3), fence(4)])
      const output = await adapter.getLLMContent()

      expect(output).toContain('\\`')
      expect(outerFences(output)).toEqual(['```', '```'])
    })
  })
})
