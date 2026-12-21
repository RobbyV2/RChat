import { afterEach, beforeEach, describe, expect, test } from 'bun:test'
import {
  ACTIVE_THEME_CSS_KEY,
  ACTIVE_THEME_ID_KEY,
  ACTIVE_THEME_KEY,
  getActiveThemeId,
  getThemes,
  installTheme,
  removeTheme,
  setActiveTheme,
  THEME_LIBRARY_KEY,
} from '../theme/library'

const real = {
  localStorage: globalThis.localStorage,
  window: (globalThis as { window?: unknown }).window,
  document: (globalThis as { document?: unknown }).document,
}

const theme = {
  id: 'library-test',
  label: 'Library test',
  appearance: 'dark' as const,
  colors: {
    '--color-primary': '#d0bcff',
    '--color-surface': '#141218',
    '--color-outline': '#938f99',
  },
}

describe('local VS Code theme library', () => {
  beforeEach(() => {
    const values = new Map<string, string>()
    const localStorage = {
      getItem: (key: string) => values.get(key) ?? null,
      setItem: (key: string, value: string) => void values.set(key, value),
      removeItem: (key: string) => void values.delete(key),
      clear: () => values.clear(),
      key: (index: number) => [...values.keys()][index] ?? null,
      get length() {
        return values.size
      },
    }
    const styles = new Map<string, { id: string; textContent: string }>()
    const documentElement = {
      dataset: {} as Record<string, string>,
      removeAttribute: (name: string) => delete documentElement.dataset[name.replace('data-', '')],
    }
    const document = {
      documentElement,
      getElementById: (id: string) => styles.get(id) ?? null,
      createElement: () => ({ id: '', textContent: '' }),
      head: {
        appendChild: (element: { id: string; textContent: string }) =>
          styles.set(element.id, element),
      },
    }
    const window = {
      dispatchEvent: () => true,
    }
    Object.assign(globalThis, { localStorage, window, document })
  })

  afterEach(() => {
    Object.assign(globalThis, real)
  })

  test('removing an active theme clears its prepaint state', () => {
    installTheme(theme)
    setActiveTheme(theme.id, 'dark')
    expect(getActiveThemeId()).toBe(theme.id)
    expect(getThemes()).toHaveLength(1)

    removeTheme(theme.id, 'dark')

    expect(getThemes()).toEqual([])
    expect(getActiveThemeId()).toBeNull()
    expect(globalThis.localStorage.getItem(ACTIVE_THEME_KEY)).toBeNull()
    expect(globalThis.localStorage.getItem(ACTIVE_THEME_CSS_KEY)).toBeNull()
    expect(globalThis.localStorage.getItem(ACTIVE_THEME_ID_KEY)).toBeNull()
    expect(globalThis.localStorage.getItem(THEME_LIBRARY_KEY)).not.toBeNull()
  })
})
