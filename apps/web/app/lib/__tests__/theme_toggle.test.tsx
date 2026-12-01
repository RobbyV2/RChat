import { controlHasTip } from './helpers/control_markup'
import { afterEach, expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { ThemeToggle } from '../../components/status_clock'
import { resetSessionCaches, useStore } from '../store'

afterEach(resetSessionCaches)

test('the theme toggle is named for screen readers as it is on hover, in both themes', () => {
  for (const theme of ['dark', 'light'] as const) {
    // Server rendering reads the store's initial state.
    Object.assign(useStore.getInitialState(), { theme })
    expect(controlHasTip(renderToStaticMarkup(<ThemeToggle />), 'Toggle theme')).toBe(true)
  }
})
