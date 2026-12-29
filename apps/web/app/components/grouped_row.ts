// Padding of a list row by its place in its group: the pane's side inset, the Display setting's
// space around a group, and almost none between rows of one group.
export const groupPadCls = (first: boolean, last: boolean) =>
  `px-(--space-md) ${first ? 'pt-(--app-message-group-gap)' : 'pt-(--space-3xs)'} ${last ? 'pb-(--app-message-group-gap)' : 'pb-(--space-3xs)'}`

export const gutterCls =
  'relative flex min-w-(--app-message-gutter) shrink-0 items-start justify-center'

export const rowFocusCls = '-outline-offset-2 focus-visible:outline-2 focus-visible:outline-primary'
export const rowAccentCls = 'before:absolute before:inset-y-0 before:left-0 before:w-0.5'

// Notices take the same column as the fixed-size avatar, including at app zoom.
export const noticeIconCls =
  'flex h-lh w-[36px] min-w-(--app-message-gutter) shrink-0 items-center justify-center text-message'

const shortTimeCls =
  'msg-first-line flex items-center text-2xs whitespace-nowrap text-on-surface-variant tabular-nums'

export const gutterTimeCls = `${shortTimeCls} absolute top-0 left-1/2 -translate-x-1/2 opacity-0 group-hover:opacity-100 pointer-fine:group-focus-within:opacity-100`

// Keep the name in one column as the hour gains a digit.
export const COMPACT_TIME = 48
export const compactGutterCls = 'min-w-12 shrink-0'
export const compactTimeCls = `${shortTimeCls} ${compactGutterCls}`
