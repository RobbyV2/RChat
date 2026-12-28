// Padding of a list row by its place in its group: the pane's side inset, the Display setting's
// space around a group, and almost none between rows of one group.
export const groupPadCls = (first: boolean, last: boolean) =>
  `px-(--space-lg) ${first ? 'pt-(--app-message-group-gap)' : 'pt-(--space-3xs)'} ${last ? 'pb-(--app-message-group-gap)' : 'pb-(--space-3xs)'}`

export const gutterCls =
  'relative flex min-w-(--app-message-gutter) shrink-0 items-start justify-center'

const shortTimeCls =
  'msg-first-line flex items-center text-2xs whitespace-nowrap text-on-surface-variant tabular-nums'

export const gutterTimeCls = `${shortTimeCls} absolute top-0 left-1/2 -translate-x-1/2 opacity-0 group-hover:opacity-100 pointer-fine:group-focus-within:opacity-100`

// Keep the name in one column as the hour gains a digit. A quote starts beside
// the time, so its connector uses the same width at the default zoom.
export const COMPACT_TIME = 48
export const compactTimeCls = `${shortTimeCls} min-w-12 shrink-0`
