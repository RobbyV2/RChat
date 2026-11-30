// Padding of a list row by its place in its group: the pane's side inset, the Display setting's
// space around a group, and almost none between rows of one group.
export const groupPadCls = (first: boolean, last: boolean) =>
  `px-(--space-lg) ${first ? 'pt-(--app-message-group-gap)' : 'pt-(--space-3xs)'} ${last ? 'pb-(--app-message-group-gap)' : 'pb-(--space-3xs)'}`

export const gutterTimeCls =
  'absolute top-0 left-1/2 -translate-x-1/2 text-2xs leading-(--app-message-line) whitespace-nowrap text-on-surface-variant tabular-nums opacity-0 group-hover:opacity-100 pointer-fine:group-focus-within:opacity-100'

// A compact row's time, before the name on every row; a quote's line starts beside it.
export const COMPACT_TIME = 44
export const compactTimeCls =
  'w-11 shrink-0 text-2xs whitespace-nowrap text-on-surface-variant tabular-nums'
