import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { OfficeField } from '../../components/apps/office'
import type { AppClient, AppRecord, Field } from '../apps/installed'
import { columnName, deck, newTab, position, scene, setCell, workbook } from '../apps/office'
import { calculate, checkedValues, readCsv, writeCsv } from '../apps/office_sheet'

const field = (kind: string): Field => ({ name: 'body', type: 'doc', doc: { kind } })
const change = () => {
  throw new Error('Rendering attempted to write a document.')
}
const render = (kind: string, value: unknown, edit = false) =>
  renderToStaticMarkup(
    <OfficeField field={field(kind)} value={value} onChange={edit ? change : undefined} />
  )
const tab = newTab(
  [],
  [
    { at: 'A1', input: '6' },
    { at: 'A19', input: '4' },
    { at: 'B1', input: '=SUM(A1:A19)' },
  ]
)

test('canonical grid addresses and names agree with the storage format', () => {
  expect([1, 26, 27, 52, 703, 16384].map(columnName)).toEqual(['A', 'Z', 'AA', 'AZ', 'AAA', 'XFD'])
  expect(position('XFD1048576')).toEqual([1048576, 16384])
  for (const invalid of ['XFE1', 'A0', 'A01', 'a1', '$A$1', 'A1048577', '1', 'A1\n'])
    expect(position(invalid)).toBeNull()
  expect(newTab([tab, { name: 'sheet2', cells: [] }]).name).toBe('Sheet3')
  const valid = (tabs: unknown) => workbook.parse({ tabs }).ok
  expect(valid([tab])).toBe(true)
  for (const name of ["'", '', 'a:b', 'a[b]', 'a\u0000', 'sheet1'])
    expect(valid([tab, { name, cells: [] }])).toBe(false)
  expect(valid([{ ...tab, cells: [...tab.cells, tab.cells[0]] }])).toBe(false)
  expect(valid([{ ...tab, cells: [{ at: 'A1', input: 5 }] }])).toBe(false)
  expect(valid([{ ...tab, html: '<img>' }])).toBe(false)
})

test('edits recalculate across page boundaries without modifying the original tab', () => {
  const edited = setCell(tab, 'A19', '8')
  expect(calculate(tab).display('B1')).toBe('10')
  expect(calculate(edited).display('B1')).toBe('14')
  expect(calculate(setCell(edited, 'A19', '')).display('B1')).toBe('6')
  expect(calculate(tab).display('C1')).toBe('')
  expect(calculate(tab).inputs.get('B1')).toBe('=SUM(A1:A19)')
})

test('server calculations apply only to the matching revision and cell order, including CSV output', () => {
  const book = { tabs: [tab] }
  const result = { version: 4, values: [['6', '4', '=dangerous']] }
  const saved = checkedValues(book, 4, result)
  expect(calculate(tab, saved[0]).display('B1')).toBe('=dangerous')
  expect(writeCsv(tab, saved[0]).startsWith("6,'=dangerous")).toBe(true)
  expect(() => checkedValues(book, 5, result)).toThrow()
  expect(() => checkedValues(book, 4, { ...result, values: [] })).toThrow()
  expect(() => checkedValues(book, 4, { ...result, values: [['x']] })).toThrow()
  expect(() => checkedValues(book, 4, { ...result, values: [['x', 1, 'y'] as string[]] })).toThrow()
})

test('unavailable formulas, circular references and expanding strings cannot produce a guessed value', () => {
  const sheet = newTab(
    [],
    [
      { at: 'A1', input: '=IMAGE("https://example.invalid/")' },
      { at: 'B1', input: '=IFERROR(A1,42)' },
      { at: 'C1', input: '=C1' },
      { at: 'D1', input: '=1/0' },
      { at: 'E1', input: '=Other!A2' },
      { at: 'F1', input: 'word' },
      ...Array.from({ length: 60 }, (_, i) => ({
        at: 'F' + (i + 2),
        input: '=F' + (i + 1) + '&F' + (i + 1),
      })),
    ]
  )
  const grid = calculate(sheet)
  for (const at of ['A1', 'B1', 'C1', 'E1', 'F61'])
    expect(grid.display(at)).toBe('Needs WebAssembly')
  expect(grid.display('F2')).toBe('wordword')
  expect(grid.display('D1')).toBe('#DIV/0!')
  expect(() => writeCsv(sheet)).toThrow('server calculation')
})

test('independent formulas can reuse the same text without consuming a chain budget', () => {
  const cells = Array.from({ length: 100 }, (_, i) => ({ at: 'B' + (i + 1), input: '=A1&"!"' }))
  const grid = calculate(newTab([], [{ at: 'A1', input: 'Hello' }, ...cells]))
  expect(grid.display('B100')).toBe('Hello!')
})

test('CSV handles BOM, quotes, newlines, sparse and ragged rows, and fails closed on malformed data', () => {
  const csv = '\ufeff"1,2",,"two"" quotes"\r\n\r\n"line\nbreak",-12\r\n'
  expect(readCsv(csv)).toEqual([
    { at: 'A1', input: '1,2' },
    { at: 'C1', input: 'two" quotes' },
    { at: 'A3', input: 'line\nbreak' },
    { at: 'B3', input: '-12' },
  ])
  expect(readCsv(writeCsv(newTab([], readCsv(csv))))).toEqual(readCsv(csv))
  for (const bad of [
    '"open',
    '"ok"tail',
    'a"b',
    'a\0b',
    ','.repeat(16384) + 'bad',
    'x'.repeat(32768),
  ])
    expect(() => readCsv(bad)).toThrow()
  expect(() => writeCsv(newTab([], [{ at: 'XFD1048576', input: 'last' }]))).toThrow()
})

test('CSV never runs imported expressions or exports formulas, including text computed by a formula', () => {
  const values = readCsv('=1+1,+SUM(A1),-1+2, @cmd,\tfoo,＝bad,-42')
  const grid = calculate(newTab([], values))
  expect(grid.display('A1')).toBe('=1+1')
  expect(values.slice(0, 6).every(cell => cell.input.startsWith("'"))).toBe(true)
  expect(values[6].input).toBe('-42')
  expect(
    writeCsv(
      newTab(
        [],
        [
          { at: 'A1', input: '=2+3' },
          { at: 'B1', input: '="=3+4"' },
          { at: 'C1', input: "' @test" },
          { at: 'D1', input: '-20' },
          { at: 'E1', input: "'α,β" },
        ]
      )
    )
  ).toBe('5,\'=3+4,\' @test,-20,"α,β"')
})

test('Markdown readers render words without loading external resources or interpreting supplied HTML', () => {
  const source =
    '# Heading\n\n**bold** [here](javascript:alert) ![alt](https://example.invalid/x)\n\n<script>bad()</script>'
  const markup = render('rich', source)
  expect(markup).toContain('<strong>bold</strong>')
  expect(markup).toContain('alt')
  expect(markup).not.toMatch(/<img|<script|<iframe|href=|src=|<textarea|Import Markdown/)
  expect(render('text', '<i>plain</i>')).toContain('&lt;i&gt;plain&lt;/i&gt;')
  expect(render('text', 'abc', true)).toContain('Import text')
  expect(render('rich', source, true)).toContain('Import Markdown')
  expect(render('rich', '>'.repeat(1000))).toContain('Preview unavailable')
})

test('sheets are navigable in read-only mode, and mutation controls require onChange', () => {
  const sheet = { tabs: [tab, newTab([tab])] }
  const reader = render('sheet', sheet)
  expect(reader).toContain('Sheet2')
  expect(reader).toContain('Filled cells (3)')
  expect(reader).toContain('>A19<')
  expect(reader).toContain('>10</div>')
  expect(reader).toContain('Export CSV')
  expect(reader).not.toMatch(/Add sheet|Import CSV|Rename sheet|<textarea/)
  const editor = render('sheet', sheet, true)
  expect(editor).toContain('Add sheet')
  expect(editor).toContain('Import CSV')
  expect(editor).toContain('aria-label="A1"')
  expect(render('sheet', null, true)).toContain('Sheet1')
})

test('decks and whiteboards render text, including accessible outlines, and reject malformed snapshots', () => {
  const slides = {
    slides: [
      { title: 'First', body: 'Intro' },
      { title: 'Last', body: 'Questions' },
    ],
  }
  const board = { shapes: [{ kind: 'oval', x: 40, y: 50, text: 'A < B' }] }
  expect(render('slides', slides)).toContain('Questions')
  expect(render('slides', slides)).not.toContain('Add slide')
  expect(render('slides', slides, true)).toContain('Add slide')
  expect(render('scene', board)).toContain('A &lt; B')
  expect(render('scene', board)).not.toContain('Add note')
  expect(render('scene', board, true)).toContain('Horizontal position')
  expect(scene.parse({ shapes: [{ kind: 'note', x: -1, y: 50, text: '' }] }).ok).toBe(false)
  expect(deck.parse({ slides: [{ title: 'test' }] }).ok).toBe(false)
  expect(render('sheet', { tabs: [{ name: 'Oops' }] }, true)).not.toContain('Add sheet')
  expect(render('engine.unknown', '<script>hi</script>', true)).not.toContain('<textarea')
})

test('an unsaved workbook stays editable locally when the app client is available', () => {
  const draft = renderToStaticMarkup(
    <OfficeField
      field={field('sheet')}
      value={{ tabs: [tab] }}
      appId={1}
      client={{} as AppClient}
      onChange={change}
      onSaved={change}
    />
  )
  expect(draft).toContain('aria-label="A1"')
  expect(draft).toContain('Import CSV')
  expect(draft).toContain('Export CSV')
  expect(draft).not.toMatch(/Import XLSX|Export saved XLSX|Calculate on server|Version history/)
})

test('saved workbook readers can inspect versions and export but cannot import or overwrite', () => {
  const book = { tabs: [tab] }
  const record: AppRecord = {
    id: 'record',
    collection: 'books',
    author: 'alice',
    version: 3,
    created_at: 0,
    updated_at: 0,
    values: { body: book },
  }
  const context = {
    record,
    field: field('sheet'),
    client: {} as AppClient,
    appId: 1,
    onSaved: change,
  }
  const reader = renderToStaticMarkup(<OfficeField {...context} value={book} />)
  expect(reader).toContain('Version history')
  expect(reader).toContain('Export saved XLSX')
  expect(reader).toContain('Calculate on server')
  expect(reader).not.toContain('Import XLSX')
  const editor = renderToStaticMarkup(<OfficeField {...context} value={book} onChange={change} />)
  expect(editor).toContain('Import XLSX')
  const unsaved = renderToStaticMarkup(
    <OfficeField {...context} value={{ tabs: [] }} onChange={change} />
  )
  expect(unsaved).toContain('Save your edits')
  expect(unsaved).not.toContain('Calculate on server')
})
