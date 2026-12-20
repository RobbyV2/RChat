// The rows of the site administration page's Proof of work section. They come from the settings
// registry.

import { POW_ROWS } from './admin/rows.gen'
import type { AdminRow } from './admin_rows'
import { costs } from '../../../../assets/trust_classes.json'
import type { PowAdmin, PowStats } from './api/gen'
import { estimateMs, RATES, words } from './trust/estimate'
import { bool, int, jsonOr, obj, opt, record } from './schema'

type Shown = Extract<AdminRow, { kind: 'switch' | 'choice' | 'number' | 'text' }>

export type PowRow = Shown extends infer Row
  ? Row extends Shown
    ? Omit<Row, 'group' | 'under'>
    : never
  : never

export { POW_ROWS }

export const powRow = (key: string) => POW_ROWS.find(r => r.key === key)

export const GROUPS = [
  { label: 'Who solves', keys: ['pow_who', 'pow_signin'] },
  {
    label: 'Puzzle strength',
    keys: ['pow_work_general', 'pow_work_signin', 'pow_work_max', 'pow_k'],
  },
  {
    label: 'Trust tokens',
    keys: [
      'pow_guest_life_secs',
      'pow_guest_budget',
      'pow_account_life_secs',
      'pow_account_budget',
      'pow_signin_life_secs',
      'pow_signin_attempts',
    ],
  },
  { label: 'Action classes', keys: ['pow_classes'] },
  {
    label: 'Exemptions and networks',
    keys: ['pow_exempt_ranges', 'pow_exempt_account_days', 'pow_exempt_sso', 'pow_suspect_ranges'],
  },
  { label: 'Page check', keys: ['pow_page_days', 'pow_page_bind_address'] },
]

export const powSearch = [
  ...POW_ROWS.map(row => ({
    ...row,
    id: row.key,
    section: 'pow',
    group: GROUPS.find(g => g.keys.includes(row.key))?.label,
  })),
  {
    section: 'pow',
    id: 'network_check',
    label: 'Network check',
    line: 'Review your address and proxy configuration.',
  },
  {
    section: 'pow',
    id: 'pow_rotate',
    label: 'End all trust tokens',
    line: 'Rotate the keys used for proof of work.',
  },
  {
    section: 'pow',
    id: 'pow_stats',
    label: 'Last hour',
    line: 'Puzzle requests, results and solve times.',
  },
]

export const CLASSES = {
  read: 'Read',
  write: 'Write',
  create: 'Create',
  search: 'Search',
  upload: 'Upload',
  media: 'Media',
  realtime: 'Live connection',
  bulk: 'Bulk download',
  signin: 'Sign-in',
} satisfies Record<keyof typeof costs, string>

export type ClassName = keyof typeof CLASSES
export type Rate = (typeof costs)[ClassName]
const classChanges = record(
  obj({
    guests: opt(bool),
    accounts: opt(bool),
    cost: opt(int({ min: 0, max: 10000 })),
  })
)

export function classEditor(value: string) {
  const changes = jsonOr(value.trim() || '{}', classChanges, null)
  if (!changes) return null
  return {
    rows: (Object.keys(CLASSES) as ClassName[]).map(key => ({
      key,
      label: CLASSES[key],
      rate: { ...costs[key], ...changes[key] },
    })),
    update: (key: ClassName, field: Partial<Rate>) =>
      JSON.stringify({ ...changes, [key]: { ...changes[key], ...field } }),
  }
}

export function workHint(work: number, slowRate: number) {
  const duration = (rate: number) => words(estimateMs(work, rate, 1))
  return `Estimated time on one core is ${duration(RATES.laptop)} on a laptop, ${duration(RATES.phone)} on a phone and ${duration(slowRate)} on a slow phone.`
}

export function changedValues(saved: PowAdmin, draft: Record<string, string>) {
  return Object.fromEntries(
    Object.entries(draft).filter(
      ([key, value]) => powRow(key) && saved.values[key] !== value && !saved.pinned.includes(key)
    )
  )
}

export function hourTotals(stats: PowStats) {
  const sum = (key: Exclude<keyof PowStats['minutes'][number], 'minute'>) =>
    stats.minutes.reduce((total, minute) => total + minute[key], 0).toLocaleString()
  return [
    ['Challenges', sum('challenges')],
    ['Tokens issued', sum('tokens')],
    ['Failed attempts', sum('failed')],
    ['Waits', sum('waits')],
    ['Requests refused', sum('refused')],
    [
      'Median solve time',
      stats.solve_ms_median === null
        ? 'No data'
        : `${(stats.solve_ms_median / 1000).toLocaleString()} s`,
    ],
  ]
}
