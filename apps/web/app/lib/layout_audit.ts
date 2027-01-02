import { contrast, type Rgb } from './theme/color'

// Layout faults on a rendered screen, from boxes measured in the page (see
// scripts/layout_audit_browser.ts): a surface padded unevenly or off the spacing scale, a gap off
// the scale, inconsistent actions in a grid, children off the center of their row (one center per
// line in a wrapping row), a group heading that sits as close to the block above it as to its
// own rows, and a radio or check off the middle of the first line of its row's text. Lengths are
// CSS pixels; the scale is the `--space-*` steps of globals.css.

export const SCALE_PX = [0, 2, 4, 6, 8, 12, 16, 24, 32, 48] as const

export interface Sides {
  top: number
  right: number
  bottom: number
  left: number
}

export interface AuditNode {
  label: string
  // Has a surface of its own: a background, or a border on every side.
  surface: boolean
  padding: Sides
  // A flex or grid container's gaps (null when it is neither).
  gap: { row: number; column: number } | null
  // A flex row whose children are centered on one line: their vertical centers.
  centers: number[] | null
  // A centered flex row that wraps: the top and bottom of each child, whichever line it is on.
  wrapped?: Span[] | null
  // A group heading: the room between its text and the block above it, and the block under it
  // (null when nothing follows it).
  heading?: { above: number; below: number | null }
  // A radio or check that starts a row: its center less the middle of the row's first line.
  mark?: { offset: number }
  // Physical hit box of an action, including the label around a native choice.
  target?: { width: number; height: number }
  // Equal-track actions. A state or distinct intent can change the tone.
  actions?: (Span & { radius: string; size: string; icon: boolean; tone: string | null })[]
  field?: {
    ink: Rgb
    paper: Rgb
    placeholder?: Rgb
    option?: { ink: Rgb; paper: Rgb }
    // A transparent native select can paint a face the computed style doesn't describe.
    select?: { opaque: boolean; scheme: string; expected: 'dark' | 'light' }
    touch?: { width: number; height: number; font: number }
  }
}

export interface Span {
  top: number
  bottom: number
}

// The children of a wrapping row by line: children whose heights overlap share a line.
export function lines(spans: Span[]): Span[][] {
  const out: Span[][] = []
  for (const span of [...spans].sort((a, b) => a.top - b.top)) {
    const line = out[out.length - 1]
    if (line && span.top < Math.max(...line.map(s => s.bottom))) line.push(span)
    else out.push([span])
  }
  return out
}

const spreadOf = (centers: number[]) =>
  centers.length > 1 ? Math.max(...centers) - Math.min(...centers) : 0

export type AuditIssue =
  | { kind: 'uneven'; label: string; padding: Sides }
  | { kind: 'off-scale-padding'; label: string; value: number }
  | { kind: 'off-scale-gap'; label: string; value: number }
  | { kind: 'misaligned'; label: string; spread: number }
  | { kind: 'flush-heading'; label: string; above: number }
  | { kind: 'off-first-line'; label: string; offset: number }
  | { kind: 'field-contrast'; label: string; ratio: number }
  | { kind: 'select-surface'; label: string; scheme: string; expected: string; opaque: boolean }
  | { kind: 'field-touch'; label: string; width: number; height: number; font: number }
  | { kind: 'control-touch'; label: string; width: number; height: number }
  | { kind: 'inconsistent-actions'; label: string; property: string }

const onScale = (px: number, tolerance: number, zoom: number) =>
  SCALE_PX.some(step => Math.abs(step * zoom - px) <= tolerance)

// The least room above a group heading: a heading needs more room above it than under it, and
// never less than this.
export const HEADING_ROOM_PX = 12

export function auditIssues(nodes: AuditNode[], tolerance = 0.5, zoom = 1): AuditIssue[] {
  const out: AuditIssue[] = []
  for (const n of nodes) {
    if (n.actions) {
      const actions = n.actions
      const mismatch = (property: string) =>
        out.push({ kind: 'inconsistent-actions', label: n.label, property })
      for (const key of ['radius', 'size', 'icon', 'tone'] as const)
        if (new Set(actions.map(a => a[key]).filter(value => value !== null)).size > 1)
          mismatch(key)
      if (spreadOf(actions.map(a => a.bottom - a.top)) > 1 + tolerance) mismatch('height')
    }
    if (n.target && (n.target.width < 44 || n.target.height < 44))
      out.push({ kind: 'control-touch', label: n.label, ...n.target })
    if (n.field) {
      const { ink, paper, select, touch, placeholder, option } = n.field
      const readable = (label: string, text: Rgb, background: Rgb) => {
        const ratio = contrast(text, background)
        if (ratio < 4.5) out.push({ kind: 'field-contrast', label, ratio })
      }
      readable(n.label, ink, paper)
      if (placeholder) readable(n.label + ' placeholder', placeholder, paper)
      if (option) readable(n.label + ' option', option.ink, option.paper)
      if (select && (!select.opaque || select.scheme !== select.expected))
        out.push({ kind: 'select-surface', label: n.label, ...select })
      if (touch && (touch.width < 44 || touch.height < 44 || touch.font < 16))
        out.push({ kind: 'field-touch', label: n.label, ...touch })
    }
    const p = n.padding
    if (n.surface && p.top + p.right + p.bottom + p.left > 0) {
      // Even on every side, or a bar: the same at both sides and the same above and below.
      if (Math.abs(p.left - p.right) > tolerance || Math.abs(p.top - p.bottom) > tolerance)
        out.push({ kind: 'uneven', label: n.label, padding: p })
      for (const value of new Set([p.top, p.right, p.bottom, p.left]))
        if (!onScale(value, tolerance, zoom))
          out.push({ kind: 'off-scale-padding', label: n.label, value })
    }
    if (n.gap)
      for (const value of new Set([n.gap.row, n.gap.column]))
        if (!onScale(value, tolerance, zoom))
          out.push({ kind: 'off-scale-gap', label: n.label, value })
    // Each line of a wrapping row has its own center line.
    const wrapped = n.actions ?? n.wrapped
    const spread = wrapped
      ? Math.max(0, ...lines(wrapped).map(line => spreadOf(line.map(s => (s.top + s.bottom) / 2))))
      : spreadOf(n.centers ?? [])
    if (spread > 1 + tolerance) out.push({ kind: 'misaligned', label: n.label, spread })
    if (n.heading) {
      const { above, below } = n.heading
      if (
        above + tolerance < HEADING_ROOM_PX * zoom ||
        (below !== null && above <= below + tolerance)
      )
        out.push({ kind: 'flush-heading', label: n.label, above })
    }
    if (n.mark && Math.abs(n.mark.offset) > 1 + tolerance)
      out.push({ kind: 'off-first-line', label: n.label, offset: n.mark.offset })
  }
  return out
}

const px = (n: number) => `${Math.round(n * 10) / 10}px`

export const describeAudit = (i: AuditIssue) => {
  switch (i.kind) {
    case 'field-contrast':
      return `${i.label} has ${i.ratio.toFixed(2)}:1 text contrast (needs 4.5:1)`
    case 'select-surface':
      return `${i.label} needs an opaque ${i.expected} face (got ${i.opaque ? 'opaque' : 'transparent'} with color-scheme ${i.scheme})`
    case 'field-touch':
      return `${i.label} measures ${px(i.width)} by ${px(i.height)} with ${px(i.font)} text on touch`
    case 'control-touch':
      return `${i.label} measures ${px(i.width)} by ${px(i.height)} on touch (needs 44px each way)`
    case 'inconsistent-actions':
      return `${i.label} has inconsistent action ${i.property}`
    case 'uneven':
      return `${i.label} is padded unevenly (${px(i.padding.top)} ${px(i.padding.right)} ${px(i.padding.bottom)} ${px(i.padding.left)})`
    case 'off-scale-padding':
      return `${i.label} has padding ${px(i.value)}, off the spacing scale`
    case 'off-scale-gap':
      return `${i.label} has a gap of ${px(i.value)}, off the spacing scale`
    case 'misaligned':
      return `${i.label} has children ${px(i.spread)} off one center line`
    case 'flush-heading':
      return `${i.label} is a group heading ${px(i.above)} under the block above it`
    case 'off-first-line':
      return `${i.label} has its control ${px(Math.abs(i.offset))} ${i.offset < 0 ? 'above' : 'below'} the middle of its first line`
  }
}
