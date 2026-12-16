// The rows of the site administration page's Proof of work section. They come from the settings
// registry.

import { POW_ROWS } from './admin/rows.gen'
import type { AdminRow } from './admin_rows'

type Shown = Extract<AdminRow, { kind: 'switch' | 'choice' | 'number' | 'text' }>

export type PowRow = Shown extends infer Row
  ? Row extends Shown
    ? Omit<Row, 'group' | 'under'>
    : never
  : never

export { POW_ROWS }

export const powRow = (key: string) => POW_ROWS.find(r => r.key === key)
