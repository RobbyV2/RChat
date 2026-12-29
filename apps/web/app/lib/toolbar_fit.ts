// How much of a message's hover toolbar sits beside a header's name line, by the row's width in
// px. Each step leaves room for a ten-character name and a time of day. The thresholds follow
// the zoom of the name and controls. A tight toolbar keeps Add reaction, Reply and More.
export type ToolbarFit = 'full' | 'compact' | 'tight'

export const toolbarFit = (rowWidth: number, rem = 16): ToolbarFit => {
  // Zooming out leaves touch targets and avatars at their minimum pixel sizes.
  const unit = Math.max(16, rem)
  return rowWidth >= 36 * unit ? 'full' : rowWidth >= 29 * unit ? 'compact' : 'tight'
}

// The action a tight toolbar keeps besides Add reaction and More.
export const keptWhenTight = (key: string) => key === 'reply'
