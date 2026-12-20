// The buttons and menus under an automation's post, read once at the edge from what the post (or
// its P2P doc) holds: a component that can't be read is left out, and a row left empty goes.

import { arr, choice, int, lit, obj, opt, str, union, type Schema } from './schema'

export type ButtonStyle = 'plain' | 'primary' | 'danger'

export type ButtonPress =
  | { do: 'role'; role: number | string }
  | { do: 'run' }
  | {
      do: 'moderation'
      action: 'unban' | 'let_in' | 'restore' | 'delete_message' | 'timeout'
      target: number | string
    }
  | { do: 'link'; url: string }
  | { do: 'jump'; channel: number | string }

export interface SelectOption {
  value: string
  label: string
  emoji?: string
  description?: string
  role?: number | string
}

export type Component =
  | ({
      type: 'button'
      cid: string
      label: string
      emoji?: string
      style?: ButtonStyle
    } & ButtonPress)
  | {
      type: 'select'
      cid: string
      placeholder?: string
      min?: number
      max?: number
      options: SelectOption[]
    }

const id = union(int(), str({ min: 1, max: 128 }))
const base = {
  type: lit('button'),
  cid: str({ min: 1, max: 32 }),
  label: str({ max: 80 }),
  emoji: opt(str({ max: 64 })),
  style: opt(choice('plain', 'primary', 'danger')),
}
const button = union(
  obj({ ...base, do: lit('role'), role: id }),
  obj({ ...base, do: lit('run') }),
  obj({
    ...base,
    do: lit('moderation'),
    action: choice('unban', 'let_in', 'restore', 'delete_message', 'timeout'),
    target: id,
  }),
  obj({ ...base, do: lit('link'), url: str({ min: 1, max: 2000 }) }),
  obj({ ...base, do: lit('jump'), channel: id })
)
const select = obj({
  type: lit('select'),
  cid: str({ min: 1, max: 32 }),
  placeholder: opt(str({ max: 150 })),
  min: opt(int()),
  max: opt(int()),
  options: arr(
    obj({
      value: str({ min: 1, max: 100 }),
      label: str({ max: 100 }),
      emoji: opt(str({ max: 64 })),
      description: opt(str({ max: 100 })),
      role: opt(id),
    }),
    { max: 25 }
  ),
})
const component: Schema<Component> = union(button, select) as Schema<Component>

// The rows of `raw`, each with the components that read.
export const componentsOf = (raw: unknown): Component[][] =>
  (Array.isArray(raw) ? raw : [])
    .map(row =>
      (Array.isArray(row) ? row : []).flatMap(c => {
        const read = component.parse(c)
        return read.ok ? [read.value] : []
      })
    )
    .filter(row => row.length > 0)

// Which role buttons a member holding `held` sees pressed, and which options of each role menu
// they see picked.
export const heldState = (rows: Component[][], held: readonly string[]) => {
  const has = (role: number | string | undefined) =>
    role !== undefined && held.includes(String(role))
  const pressed = new Set<string>()
  const picks: Record<string, string[]> = {}
  for (const c of rows.flat()) {
    if (c.type === 'button' && c.do === 'role' && has(c.role)) pressed.add(c.cid)
    if (c.type === 'select') picks[c.cid] = c.options.filter(o => has(o.role)).map(o => o.value)
  }
  return { pressed, picks }
}
