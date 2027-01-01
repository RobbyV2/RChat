import type { RoleSum, SeparatorSum } from '../acl/summary'
import { answer, core } from '../core_load'
import { MOVED_TEXT, MOVING_TEXT } from '../dm'
import type { ServerCtx } from './context'
import { RetryableServerError } from './types'

export async function author(cx: ServerCtx) {
  const author = cx.deps.node.author()
  if (!author) throw new RetryableServerError(MOVED_TEXT)
  if (await cx.deps.node.sendingPaused()) throw new RetryableServerError(MOVING_TEXT)
  return author
}

export const separatorContent = (id: string, sep: SeparatorSum) =>
  answer<Record<string, unknown>>(core().serverSeparator(id, JSON.stringify(sep)))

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
  return answer<Record<string, unknown>>(
    core().serverRoleMeta(role, JSON.stringify(r), JSON.stringify(patch), nameMax)
  )
}
