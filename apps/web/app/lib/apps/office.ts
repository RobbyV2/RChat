import { arr, choice, exactObject, int, obj, str, type Infer } from '../schema'
import { addr } from './sheet/formula'

export const MAX_TABS = 64
export const MAX_CELLS = 200_000
export const MAX_INPUT = 32_767
export const MAX_SLIDES = 500
export const MAX_SHAPES = 250
export const MAX_TEXT = 16 * 1024 * 1024

export const columnName = (column: number) => {
  let name = ''
  for (let n = column; n > 0; n = Math.floor((n - 1) / 26)) {
    name = String.fromCharCode(65 + ((n - 1) % 26)) + name
  }
  return name
}

// The evaluator accepts absolute references and leading zeroes inside formulas.
// The stored address has a single spelling so two cells cannot name the same spot.
export const position = (at: string) => {
  if (!/^[A-Z]{1,3}[1-9]\d{0,6}$/.test(at)) return null
  try {
    return addr(at)
  } catch {
    return null
  }
}

const cell = exactObject(
  obj({
    at: str().refine(at => !!position(at), 'a cell address'),
    input: str({ max: MAX_INPUT }),
  })
)
export const validName = (name: string) =>
  name.trim().length > 0 && name.length <= 31 && !/[\\/:?*[\]\p{Cc}]|^'|'$/u.test(name)

const tab = exactObject(
  obj({
    name: str().refine(validName, 'a sheet name'),
    cells: arr(cell, { max: MAX_CELLS }).refine(
      cells => new Set(cells.map(c => c.at)).size === cells.length,
      'unique cells'
    ),
  })
)
export const workbook = exactObject(
  obj({
    tabs: arr(tab, { max: MAX_TABS })
      .refine(
        tabs => new Set(tabs.map(t => t.name.toLowerCase())).size === tabs.length,
        'unique sheet names'
      )
      .refine(
        tabs => tabs.reduce((n, t) => n + t.cells.length, 0) <= MAX_CELLS,
        'workbook cell limit'
      ),
  })
)
export type Tab = Infer<typeof tab>
export type Cell = Infer<typeof cell>

export const newTab = (tabs: Tab[], cells: Cell[] = []): Tab => {
  let i = 1
  while (tabs.some(t => t.name.toLowerCase() === `sheet${i}`)) i++
  return { name: `Sheet${i}`, cells }
}

export const setCell = (tab: Tab, at: string, input: string): Tab => {
  const cells = tab.cells.filter(c => c.at !== at)
  if (input) cells.push({ at, input })
  return { ...tab, cells }
}

export const deck = exactObject(
  obj({
    slides: arr(exactObject(obj({ title: str(), body: str() })), { max: MAX_SLIDES }),
  })
)
export type Slide = Infer<typeof deck>['slides'][number]

// Positions are percentages of the available travel, including for keyboard movement.
const percent = int({ min: 0, max: 100 })
const shape = exactObject(
  obj({ kind: choice('box', 'oval', 'note'), x: percent, y: percent, text: str({ max: 500 }) })
)
export const scene = exactObject(obj({ shapes: arr(shape, { max: MAX_SHAPES }) }))
export type Shape = Infer<typeof shape>
