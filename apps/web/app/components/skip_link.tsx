'use client'

import { focusMessages } from '../lib/row_focus'
import { Button } from './controls'
import { Surface } from './layout'

// The first tab stop of the app: it shows while it has the focus and moves the focus into the
// conversation on screen, past the rails and sidebars.
export function SkipLink() {
  return (
    <div data-skip-link className="sr-only focus-within:not-sr-only">
      <Surface pad="sm" tone="high" radius="none" align="start">
        <Button variant="tonal" onClick={() => focusMessages()}>
          Skip to messages
        </Button>
      </Surface>
    </div>
  )
}
