'use client'
import { useRef } from 'react'
import { ListFilter } from 'lucide-react'
import { useAccount } from '../lib/client/react'
import { useStore } from '../lib/store'
import { filtersOn, holdOrder, type DmListPrefs, type DmRows } from '../lib/dm_list'
import { openActionMenu } from '../lib/actions/menu'
import { labelWith } from '../lib/names'
import type { P2pApp } from '../lib/p2p/app/runtime'
import { IconButton } from './controls'

export function DmListControl({ prefs, peer }: { prefs: DmListPrefs; peer?: P2pApp }) {
  const acct = useAccount()

  const owner = peer ? `dm-list:${peer.localId}` : 'dm-list'
  const open = useStore(s => s.contextMenu?.owner === owner)
  const on = filtersOn(prefs)
  const label =
    on === 0
      ? 'Sort and filter'
      : on === 1
        ? 'Sort and filter, 1 filter on'
        : labelWith`Sort and filter, ${on} filters on`
  return (
    <IconButton
      icon={ListFilter}
      label={label}
      tone={on ? 'primary' : 'plain'}
      size="sm"
      aria-haspopup="menu"
      aria-expanded={open}
      onClick={e => {
        const r = e.currentTarget.getBoundingClientRect()
        openActionMenu(
          r.left,
          r.bottom + 4,
          { kind: 'dm_list', ...(peer && { peer: true }) },
          {
            owner: owner,
            header: (
              <span className="text-xs font-medium text-on-surface-variant">Sort and filter</span>
            ),
          },
          acct,
          peer
        )
      }}
    >
      {on > 0 && (
        <span
          aria-hidden
          data-filter-mark
          className="absolute top-0 right-0 size-2 rounded-full bg-primary ring-2 ring-surface-container-low"
        />
      )}
    </IconButton>
  )
}

// Rows keep their places while the pointer or the keyboard focus is in the list; a layout change
// (a drop, a pin, another sort) shows the new order at once. `tail` is never held.
export function useHeldOrder<K>(
  next: DmRows<K>,
  hold: boolean,
  reset: unknown,
  alive: ReadonlySet<K>
): K[] {
  const last = useRef<{ rows: DmRows<K>; reset: unknown } | null>(null)
  const prev = last.current
  const rows = hold && prev && prev.reset === reset ? holdOrder(prev.rows, next, alive) : next
  last.current = { rows, reset }
  return rows.ids
}
