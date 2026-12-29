import { describe, expect, test } from 'bun:test'
import {
  DISPLAY_DEFAULT,
  EARLY_ZOOM,
  GAPS,
  SATURATION,
  TEXT,
  ZOOM,
  animatedName,
  clampTo,
  gifPlays,
  displayValue,
  displayVars,
  themeVars,
  messageLook,
  parseDisplay,
  pickerTab,
  percent,
  saturated,
  zoomKey,
  zoomed,
} from '../display'
import { hex } from '../theme/color'
import { hctOf } from '../theme/hct'
import { conflicts } from '../shortcuts'

const key = (over: Partial<KeyboardEvent>) =>
  ({ key: '', code: '', ctrlKey: false, metaKey: false, altKey: false, ...over }) as KeyboardEvent

describe('display ranges', () => {
  test('a value is kept inside its range and on its steps', () => {
    expect(clampTo(ZOOM, 0.1)).toBe(0.5)
    expect(clampTo(ZOOM, 9)).toBe(2)
    expect(clampTo(ZOOM, 1.26)).toBe(1.3)
    expect(clampTo(ZOOM, 0.7000000001)).toBe(0.7)
    expect(clampTo(TEXT, 13.4)).toBe(13)
    expect(clampTo(SATURATION, 0.33)).toBe(0.35)
  })

  test('what is not a number reads as the initial value', () => {
    for (const bad of ['1.2', null, undefined, NaN, Infinity, {}, true])
      expect(clampTo(ZOOM, bad)).toBe(ZOOM.initial)
  })

  test('zoom steps stop at the ends and reset to 100%', () => {
    expect(zoomed(1, 'in')).toBe(1.1)
    expect(zoomed(1, 'out')).toBe(0.9)
    expect(zoomed(2, 'in')).toBe(2)
    expect(zoomed(0.5, 'out')).toBe(0.5)
    expect(zoomed(1.7, 'reset')).toBe(1)
    expect(percent(1.1)).toBe('110%')
  })
})

describe('the stored record', () => {
  test('nothing stored, text that is not JSON and another version read as the defaults', () => {
    expect(parseDisplay(null)).toEqual(DISPLAY_DEFAULT)
    expect(parseDisplay('{')).toEqual(DISPLAY_DEFAULT)
    expect(parseDisplay('[1]')).toEqual(DISPLAY_DEFAULT)
    expect(parseDisplay(JSON.stringify({ zoom: 1.5 }))).toEqual(DISPLAY_DEFAULT)
    expect(parseDisplay(JSON.stringify({ v: 2, zoom: 1.5 }))).toEqual(DISPLAY_DEFAULT)
  })

  test('a record writes and reads back the same', () => {
    const d = {
      zoom: 1.3,
      text: 18,
      gap: 'md' as const,
      compact: true,
      compactAvatars: true,
      underline: false,
      picker: 'gifs' as const,
      sendButton: false,
      showOwnCamera: false,
      mirrorOwnCamera: false,
      watchStreams: true,
      mutedUnread: false,
      announce: true,
      toolbarReactions: false,
      toolbarMoreOnly: true,
      doubleClick: false,
      channelTyping: 'avatars' as const,
      saturation: 0.4,
      gifs: 'still' as const,
      accent: '#6750a4',
      outline: { kind: 'preset' as const, id: 'neutral' as const },
    }
    expect(parseDisplay(displayValue(d))).toEqual(d)
  })

  test('one picker preserves the old hidden and GIF shortcuts and learns the new choice', () => {
    const legacy = (emojiButton: boolean, gifButton: boolean) =>
      parseDisplay(JSON.stringify({ v: 1, emojiButton, gifButton })).picker
    expect(legacy(true, false)).toBe('auto')
    expect(legacy(true, true)).toBe('auto')
    expect(legacy(false, true)).toBe('gifs')
    expect(legacy(false, false)).toBe('hidden')
    expect(parseDisplay('{"v":1,"picker":"emoji","emojiButton":false}').picker).toBe('emoji')
    expect(parseDisplay('{"v":1,"picker":"bogus"}').picker).toBe('auto')
  })

  test('the shortcut follows the draft only when automatic and GIFs are available', () => {
    expect(pickerTab('auto', true, false)).toBe('gifs')
    expect(pickerTab('auto', true, true)).toBe('emoji')
    expect(pickerTab('auto', false, false)).toBe('emoji')
    expect(pickerTab('emoji', true, false)).toBe('emoji')
    expect(pickerTab('gifs', true, true)).toBe('gifs')
    expect(pickerTab('gifs', false, false)).toBe('emoji')
    expect(pickerTab('hidden', true, true)).toBeNull()
  })

  test('each field is read on its own: values out of range clamp, a bad field takes its default', () => {
    const read = parseDisplay(
      JSON.stringify({
        v: 1,
        zoom: 3,
        text: 6,
        gap: 'huge',
        compact: 'yes',
        channelTyping: 'unknown',
        compactAvatars: true,
        underline: 0,
        saturation: -1,
        gifs: 'sometimes',
        later: 'a field from a newer client',
      })
    )
    expect(read).toEqual({
      ...DISPLAY_DEFAULT,
      zoom: 2,
      text: 12,
      compactAvatars: true,
      saturation: 0,
    })
  })

  test('the gap is one step of the spacing scale', () => {
    for (const gap of GAPS) expect(parseDisplay(JSON.stringify({ v: 1, gap })).gap).toBe(gap)
    expect(displayVars({ ...DISPLAY_DEFAULT, gap: 'none' })['--app-message-group-gap']).toBe('0px')
    expect(displayVars({ ...DISPLAY_DEFAULT, gap: 'lg' })['--app-message-group-gap']).toBe(
      'var(--space-lg)'
    )
  })

  test('message text is in rem, so zoom scales it too', () => {
    const vars = displayVars({ ...DISPLAY_DEFAULT, zoom: 1.5, text: 20 })
    expect(vars['--app-zoom']).toBe('1.5')
    expect(vars['--app-message-text']).toBe('1.25rem')
  })
})

describe('message look', () => {
  test('cozy rows keep their pictures; compact ones show one only when asked', () => {
    const d = { compact: false, compactAvatars: false }
    expect(messageLook(d)).toEqual({ compact: false, avatar: 36 })
    expect(messageLook(d, true)).toEqual({ compact: false, avatar: 30 })
    expect(messageLook({ compact: true, compactAvatars: false })).toEqual({
      compact: true,
      avatar: null,
    })
    expect(messageLook({ compact: true, compactAvatars: true }, true)).toEqual({
      compact: true,
      avatar: 20,
    })
  })
})

describe('saturation', () => {
  test('full saturation leaves the stylesheet colors', () => {
    expect(saturated('dark', 1)).toEqual({})
    expect(saturated('light', 1)).toEqual({})
  })

  test('no saturation grays every color but the error ones', () => {
    for (const theme of ['dark', 'light'] as const) {
      const colors = saturated(theme, 0)
      expect(hctOf(hex(colors['--color-primary'])).chroma).toBeLessThan(4)
      expect(hctOf(hex(colors['--color-surface'])).chroma).toBeLessThan(4)
      expect(hctOf(hex(colors['--color-error'])).chroma).toBeGreaterThan(15)
    }
  })

  test('half saturation sits between', () => {
    const half = hctOf(hex(saturated('dark', 0.5)['--color-primary'])).chroma
    const full = hctOf(hex('#d0bcff')).chroma
    expect(half).toBeGreaterThan(5)
    expect(half).toBeLessThan(full)
  })
})

describe('zoom keys', () => {
  test('Ctrl zooms elsewhere and Cmd on Apple devices', () => {
    expect(zoomKey(key({ key: '=', ctrlKey: true }), false)).toBe('in')
    expect(zoomKey(key({ key: '+', ctrlKey: true }), false)).toBe('in')
    expect(zoomKey(key({ key: '-', ctrlKey: true }), false)).toBe('out')
    expect(zoomKey(key({ key: '0', ctrlKey: true }), false)).toBe('reset')
    expect(zoomKey(key({ key: '=', metaKey: true }), true)).toBe('in')
    expect(zoomKey(key({ key: '=', metaKey: true }), false)).toBeNull()
    expect(zoomKey(key({ key: '=', ctrlKey: true }), true)).toBeNull()
  })

  test('other layouts zoom by the physical key; Alt and plain keys do nothing', () => {
    expect(zoomKey(key({ key: 'ß', code: 'Minus', ctrlKey: true }), false)).toBe('out')
    expect(zoomKey(key({ key: '´', code: 'Equal', ctrlKey: true }), false)).toBe('in')
    expect(zoomKey(key({ key: 'à', code: 'Digit0', ctrlKey: true }), false)).toBe('reset')
    expect(zoomKey(key({ key: '=', ctrlKey: true, altKey: true }), false)).toBeNull()
    expect(zoomKey(key({ key: '=' }), false)).toBeNull()
    expect(zoomKey(key({ key: 'k', ctrlKey: true }), false)).toBeNull()
  })

  test('the zoom keys are listed and share no keys with another shortcut', () => {
    expect(conflicts()).toEqual([])
  })
})

describe('the early zoom script', () => {
  const run = (stored: string | null) => {
    const set: Record<string, string> = {}
    const storage = { getItem: () => stored }
    const document = {
      documentElement: { style: { setProperty: (k: string, v: string) => (set[k] = v) } },
    }
    new Function('localStorage', 'document', EARLY_ZOOM)(storage, document)
    return set
  }

  test('a kept zoom is on the page before the app starts; anything else is left alone', () => {
    expect(run(JSON.stringify({ v: 1, zoom: 1.5 }))).toEqual({ '--app-zoom': '1.5' })
    expect(run(JSON.stringify({ v: 1, zoom: 7 }))).toEqual({})
    expect(run('{')).toEqual({})
    expect(run(null)).toEqual({})
  })
})

describe('GIFs', () => {
  test('with full motion every GIF plays, and a picture that never moves always draws', () => {
    for (const mode of ['play', 'hover', 'still'] as const) {
      expect(gifPlays(true, 'full', mode, false)).toBe(true)
      expect(gifPlays(true, 'full', mode, false, false)).toBe(false)
      expect(gifPlays(true, 'full', mode, true, false)).toBe(true)
      expect(gifPlays(false, 'off', mode, false)).toBe(true)
    }
  })

  test('with motion reduced or off, the choice decides', () => {
    for (const motion of ['reduced', 'off'] as const) {
      expect(gifPlays(true, motion, 'play', false)).toBe(true)
      expect(gifPlays(true, motion, 'hover', false)).toBe(false)
      expect(gifPlays(true, motion, 'hover', true)).toBe(true)
      expect(gifPlays(true, motion, 'still', true)).toBe(false)
      expect(gifPlays(true, motion, 'play', false, false)).toBe(false)
      expect(gifPlays(true, motion, 'play', true, false)).toBe(true)
      expect(gifPlays(true, motion, 'still', true, false)).toBe(false)
    }
  })

  test('a GIF file is one by its name', () => {
    expect(animatedName('party.GIF')).toBe(true)
    expect(animatedName('party.gif.png')).toBe(false)
    expect(animatedName('photo.jpg')).toBe(false)
  })

  test('the choice defaults to playing when pointed at', () => {
    expect(DISPLAY_DEFAULT.gifs).toBe('hover')
    expect(parseDisplay(JSON.stringify({ v: 1, gifs: 'still' })).gifs).toBe('still')
  })
})

describe('theme controls', () => {
  test('default colors leave the built-in palette untouched', () => {
    expect(themeVars('dark', DISPLAY_DEFAULT)).toEqual({})
    expect(themeVars('black', DISPLAY_DEFAULT)).toEqual({})
  })

  test('a custom accent derives the page tokens and Black outline is applied', () => {
    const accent = themeVars('light', {
      accent: '#008577',
      outline: { kind: 'preset', id: 'neutral' },
      saturation: 1,
    })
    expect(accent['--color-primary']).not.toBeUndefined()
    expect(accent['--color-surface']).not.toBeUndefined()
    expect(accent['--color-error']).not.toBeUndefined()

    const black = themeVars('black', {
      accent: '#6750a4',
      outline: { kind: 'custom', color: '#ff00ff' },
      saturation: 1,
    })
    expect(black['--color-outline']).not.toBeUndefined()
    expect(black['--color-focus']).toBe(black['--color-primary'])
  })

  test('a custom Black accent and reduced saturation keep panels seamless and controls visible', () => {
    const colors = themeVars('black', {
      accent: '#008577',
      outline: { kind: 'preset', id: 'accent' },
      saturation: 0.5,
    })
    for (const name of [
      'surface',
      'surface-container-lowest',
      'surface-container-low',
      'surface-container',
    ])
      expect(colors[`--color-${name}`]).toBe('#000000')
    for (const name of ['surface-raised-low', 'surface-raised', 'surface-container-high']) {
      expect(colors[`--color-${name}`]).toBeDefined()
      expect(colors[`--color-${name}`]).not.toBe('#000000')
    }
  })

  test('custom accents honor saturation', () => {
    const full = themeVars('dark', {
      accent: '#008577',
      outline: { kind: 'preset', id: 'neutral' },
      saturation: 1,
    })
    const muted = themeVars('dark', {
      accent: '#008577',
      outline: { kind: 'preset', id: 'neutral' },
      saturation: 0.5,
    })
    expect(muted['--color-primary']).not.toBe(full['--color-primary'])
  })
})
