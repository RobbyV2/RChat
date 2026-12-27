import { addr, FallbackSheet, NEEDS_WASM, show } from './sheet/formula'
import { columnName, MAX_CELLS, MAX_INPUT, workbook, type Cell, type Tab } from './office'

// Results are positional. Reject the whole response if an address could refer
// to another revision, and never merge server values into a local draft.
export function checkedValues(
  value: unknown,
  version: number,
  result: { version: number; values: string[][] }
) {
  const parsed = workbook.parse(value)
  if (
    result.version !== version ||
    !parsed.ok ||
    !Array.isArray(result.values) ||
    parsed.value.tabs.length !== result.values.length ||
    parsed.value.tabs.some((tab, i) => {
      const row = result.values[i]
      return (
        !Array.isArray(row) ||
        tab.cells.length !== row.length ||
        row.some(v => typeof v !== 'string')
      )
    })
  )
    throw new Error('Workbook changed. Reload the record to calculate again.')
  return result.values
}

// The fallback already bounds recursion and rejects unknown functions. Also cap
// total range work and string growth across cells, e.g. repeated =A1&A1. Substitute
// an unsupported formula, never a blank that a dependent SUM might silently ignore.
export function calculate({ cells }: Tab, saved?: string[]) {
  const inputs = new Map<string, string>()
  if (saved) {
    const values = new Map<string, string>()
    cells.forEach(({ at, input }, i) => {
      inputs.set(at, input)
      values.set(at, saved[i])
    })
    return { inputs, display: (at: string) => values.get(at) ?? '' }
  }
  const engine = new FallbackSheet()
  let scans = 1_000_000
  let expressionSize = 256 * 1024
  let longestInput = 32
  let directGrowth = 1
  let chainedGrowth = 1
  for (const { at, input } of cells) {
    inputs.set(at, input)
    longestInput = Math.max(longestInput, input.length)
  }
  // Repeated independent text formulas (one per row) do not multiply each
  // other's output. A range can include a formula, so count it conservatively.
  const readsFormula = (input: string) => {
    for (const m of input.matchAll(/\$?([a-z]{1,3})\$?(\d{1,7})/gi)) {
      if (inputs.get(m[1].toUpperCase() + Number(m[2]))?.startsWith('=')) return true
    }
    return false
  }
  const withinBudget = (input: string) => {
    if (input.length > 8192 || input.length > expressionSize) return false
    const expression = input.replace(/"[^"]*"/g, '')
    const ranges = expression.split(':').length - 1
    const visits = ranges * cells.length
    if (visits > scans) return false
    let growth = expression.split('&').length
    if (/CONCAT\(/i.test(expression)) growth += visits + expression.split(',').length
    growth *= 3 ** (expression.match(/(?:UPPER|LOWER)\(/gi)?.length ?? 0)
    if (growth > 1) {
      const chained = ranges > 0 || readsFormula(expression)
      const direct = chained ? directGrowth : Math.max(directGrowth, growth)
      const chain = chained ? chainedGrowth * growth : chainedGrowth
      if (longestInput * direct * chain > 128 * 1024) return false
      directGrowth = direct
      chainedGrowth = chain
    }
    scans -= visits
    expressionSize -= input.length
    return true
  }

  for (const { at, input } of cells) {
    const [row, col] = addr(at)
    engine.set(row, col, input.startsWith('=') && !withinBudget(input) ? '=NA()' : input)
  }

  const display = (at: string, exporting = false) => {
    const input = inputs.get(at)
    if (input === undefined) return ''
    const value = engine.value(...addr(at))
    if (value && typeof value === 'object' && value.err === NEEDS_WASM) {
      if (!input.startsWith('=')) return input
      if (exporting) throw new Error('Some formulas need server calculation before CSV export.')
      return 'Needs WebAssembly'
    }
    return show(value)
  }
  return { inputs, display }
}

// CSV is values only in both directions. Quoting alone does not stop spreadsheet
// software from interpreting a cell as a formula. Preserve ordinary signed numbers.
const literal = (text: string) => {
  if (/^[+-]?(?:\d+(?:\.\d*)?|\.\d+)(?:[eE][+-]?\d+)?$/.test(text)) return text
  return /^(?:[\t\r\n]|[\s\p{Cc}\p{Cf}]*[=+@＝＋＠－-])/u.test(text) ? "'" + text : text
}

const BAD_CSV = 'Check the quotes and separators in the CSV file.'
const TOO_LARGE = 'This CSV is too large. Choose a smaller range of cells.'

// Read quoted fields (including CRLF, commas and doubled quotes) without
// constructing a dense grid or assuming every row is the same width.
export function readCsv(source: string): Cell[] {
  if (source.includes('\0')) throw new Error('Choose a UTF-8 CSV file.')
  const cells: Cell[] = []
  let row = 1
  let col = 1
  let i = source.charCodeAt(0) === 0xfeff ? 1 : 0
  while (i < source.length) {
    if (row > 1048576 || col > 16384) throw new Error(TOO_LARGE)
    let value = ''
    if (source[i] === '"') {
      i++
      for (;;) {
        const end = source.indexOf('"', i)
        if (end < 0) throw new Error(BAD_CSV)
        value += source.slice(i, end)
        i = end + 1
        if (source[i] !== '"') break
        value += '"'
        i++
      }
    } else {
      const start = i
      while (i < source.length && !',\r\n"'.includes(source[i])) i++
      value = source.slice(start, i)
    }
    if (value) {
      const input = value.startsWith("'") ? "'" + value : literal(value)
      if (cells.length >= MAX_CELLS || input.length > MAX_INPUT) throw new Error(TOO_LARGE)
      cells.push({ at: columnName(col) + row, input })
    }
    if (i === source.length) break
    const separator = source[i++]
    if (separator === ',') {
      if (++col > 16384) throw new Error(TOO_LARGE)
    } else if (separator === '\r' || separator === '\n') {
      if (separator === '\r' && source[i] === '\n') i++
      row++
      col = 1
    } else throw new Error(BAD_CSV)
  }
  return cells
}

export function writeCsv(tab: Tab, saved?: string[]) {
  const { display } = calculate(tab, saved)
  let rows = 0
  let cols = 0
  for (const { at } of tab.cells) {
    const [r, c] = addr(at)
    rows = Math.max(rows, r)
    cols = Math.max(cols, c)
  }
  // One cell at XFD1048576 cannot be allowed to allocate a whole grid.
  if (rows * cols > 1_000_000) throw new Error(TOO_LARGE)
  const lines: string[] = []
  let remaining = 16 * 1024 * 1024
  for (let r = 1; r <= rows; r++) {
    const line: string[] = []
    for (let c = 1; c <= cols; c++) {
      const value = literal(display(columnName(c) + r, true))
      const field = /[",;\r\n]/.test(value) ? '"' + value.replaceAll('"', '""') + '"' : value
      remaining -= field.length + 1
      if (remaining < 0) throw new Error(TOO_LARGE)
      line.push(field)
    }
    lines.push(line.join(','))
  }
  return lines.join('\r\n')
}
