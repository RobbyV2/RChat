// The widths of the resizable panes beside the messages, per account: the channel list, the
// member list and the side panel (threads, search, friends). Kept as `{ v: 1, ...widths }`; each
// width is read on its own and clamped, and one left out is the pane's default.

import { clampSize, type Bounds } from './resize'
import { fitting, jsonOr, num } from './schema'
import { defineSetting } from './settings'

export const PANES = ['channels', 'members', 'panel'] as const
export type Pane = (typeof PANES)[number]

export const PANE_BOUNDS: Record<Pane, Bounds> = {
  channels: { min: 200, max: 420, initial: 240 },
  members: { min: 200, max: 420, initial: 240 },
  panel: { min: 280, max: 640, initial: 320 },
}

export type PaneWidths = Partial<Record<Pane, number>>

const paneSizes = fitting(num())

export const parsePaneWidths = (raw: string | null): PaneWidths => {
  const data = jsonOr(raw, paneSizes, null)
  if (data?.v !== 1) return {}
  const out: PaneWidths = {}
  for (const pane of PANES)
    if (data[pane] !== undefined) out[pane] = clampSize(PANE_BOUNDS[pane], data[pane])
  return out
}

export const paneWidthsValue = (w: PaneWidths) => JSON.stringify({ v: 1, ...w })

export const paneKey = (username: string | null) => `rchat_panes:${username ?? 'guest'}`

export const paneSetting = defineSetting<PaneWidths, [string | null]>({
  scope: 'account',
  key: paneKey,
  decode: parsePaneWidths,
  encode: paneWidthsValue,
})

export const paneWidth = (w: PaneWidths, pane: Pane) => w[pane] ?? PANE_BOUNDS[pane].initial

// `w` with `pane` at `width`, clamped; the default width is left out.
export const withPaneWidth = (w: PaneWidths, pane: Pane, width: number): PaneWidths => {
  const rest: PaneWidths = Object.fromEntries(Object.entries(w).filter(([k]) => k !== pane))
  const n = clampSize(PANE_BOUNDS[pane], width)
  return n === PANE_BOUNDS[pane].initial ? rest : { ...rest, [pane]: n }
}

// The custom properties the shell takes: each pane's width in px.
export const paneVars = (w: PaneWidths): Record<`--app-pane-${Pane}`, string> => ({
  '--app-pane-channels': `${paneWidth(w, 'channels')}px`,
  '--app-pane-members': `${paneWidth(w, 'members')}px`,
  '--app-pane-panel': `${paneWidth(w, 'panel')}px`,
})
