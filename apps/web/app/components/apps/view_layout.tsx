import type { ReactNode } from 'react'
import { Grid } from '../layout'

// The builder can share a narrow settings pane with a preview, even on a wide screen.
// Measure the space left for the fields after any card insets.
export function FieldGrid({
  children,
  align = 'end',
  as,
}: {
  children: ReactNode
  align?: 'start' | 'end'
  as?: 'div' | 'dl'
}) {
  return (
    <div className="@container min-w-0">
      <Grid as={as} cols={1} gap="sm" align={align} look="@sm:grid-cols-2 *:only:col-span-full">
        {children}
      </Grid>
    </div>
  )
}

// The preview and live record browser both clip painting at the panel edge.
export const appFocus =
  'rounded-sm -outline-offset-2 focus-visible:outline-2 focus-visible:outline-primary'
export const appSummary = `app-target min-h-8 cursor-pointer text-sm font-medium wrap-anywhere text-primary ${appFocus}`
