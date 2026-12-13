import { ROLE_LOOKS, type RoleSum, type SeparatorSum } from '../acl/summary'
import { MOVED_TEXT, MOVING_TEXT } from '../dm'
import { clip } from '../rate'
import type { ServerCtx } from './context'
import { ServerError } from './types'

export async function author(cx: ServerCtx) {
  const author = cx.deps.node.author()
  if (!author) throw new ServerError(MOVED_TEXT)
  if (await cx.deps.node.sendingPaused()) throw new ServerError(MOVING_TEXT)
  return author
}

export const separatorContent = (id: string, sep: SeparatorSum) => ({
  ...sep.extra,
  id,
  label: sep.label,
  cat: sep.cat,
  pos: sep.pos,
  ...(sep.style ? { style: sep.style } : {}),
})

// A change to how a role shows: its name, color, icon ('' or null for none), whether its
// members show separately, whether it colors their names, and its display position (null
// follows its position).
export interface RoleMetaPatch {
  name?: string
  color?: number | null
  icon?: string | null
  hoist?: boolean
  tint?: boolean
  ment?: boolean
  disappear_seconds?: number
  dpos?: number | null
}

// The next `role_meta` of `r`: every field it has now, the fields this version doesn't know
// included, with `patch` applied.
export const roleMetaContent = (
  role: string,
  r: RoleSum,
  patch: RoleMetaPatch,
  nameMax: number
): Record<string, unknown> => {
  const name = clip((patch.name ?? r.name ?? '').trim(), nameMax)
  const color = patch.color === undefined ? r.color : patch.color
  const looks: Record<string, unknown> = {}
  for (const k of ROLE_LOOKS) if (r[k] !== undefined) looks[k] = r[k]
  if (patch.icon !== undefined) looks.icon = patch.icon ?? ''
  if (patch.hoist !== undefined) looks.hoist = patch.hoist
  if (patch.tint !== undefined) looks.tint = patch.tint
  if (patch.dpos !== undefined) looks.dpos = patch.dpos
  return {
    ...(r.extra ?? {}),
    role,
    ...(patch.disappear_seconds !== undefined
      ? { disappear_seconds: patch.disappear_seconds }
      : {}),
    ...(patch.ment !== undefined || r.ment !== undefined ? { ment: patch.ment ?? r.ment } : {}),
    ...(name ? { name } : {}),
    ...(typeof color === 'number' ? { color } : {}),
    ...looks,
  }
}
