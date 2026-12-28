import { controlHasTip } from './helpers/control_markup'
import { afterEach, expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { ThemeToggle } from '../../components/status_clock'
import { resetSessionCaches, useStore } from '../store'

afterEach(resetSessionCaches)

test('the theme toggle has the same screen-reader name and tooltip in every built-in theme', () => {
  const initial = useStore.getInitialState()
  const previous = initial.theme
  try {
    for (const theme of ['black', 'dark', 'light'] as const) {
      initial.theme = theme
      expect(controlHasTip(renderToStaticMarkup(<ThemeToggle />), 'Toggle theme')).toBe(true)
    }
  } finally {
    initial.theme = previous
  }
})
