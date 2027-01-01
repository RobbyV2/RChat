import { describe, expect, test } from 'bun:test'
import {
  autoFocus,
  callTone,
  endedShares,
  screenKey,
  stageTiles,
  fitGrid,
  gridPages,
  fmtDuration,
  keepFocus,
  lastSpeakers,
  tileQuality,
  linkQuality,
  maxColumns,
  spokenDuration,
  toggleFocus,
} from '../voice_layout'
import { keepPins, readPins, togglePin, writePins } from '../tile_pins'

describe('voice grid layout', () => {
  test('column caps follow the participant tiers', () => {
    expect([1, 2, 3, 4, 5, 9, 10, 25].map(maxColumns)).toEqual([1, 2, 2, 2, 3, 3, 4, 4])
  })

  test('touch pages keep four seats in portrait and six in landscape', () => {
    const portrait = { width: 390, height: 660 }
    const landscape = { width: 800, height: 290 }
    expect([0, 4, 5, 8, 9].map(n => gridPages(n, portrait))).toEqual([
      { size: 4, count: 0 },
      { size: 4, count: 1 },
      { size: 4, count: 2 },
      { size: 4, count: 2 },
      { size: 4, count: 3 },
    ])
    expect(gridPages(6, landscape)).toEqual({ size: 6, count: 1 })
    expect(gridPages(7, landscape)).toEqual({ size: 6, count: 2 })
  })

  test('one participant fills the stage at 16:9', () => {
    expect(fitGrid(1, 960, 540, 8)).toEqual({ cols: 1, width: 960, height: 540 })
    expect(fitGrid(1, 960, 270, 8)).toEqual({ cols: 1, width: 480, height: 270 })
  })

  test('two side by side on a wide stage, stacked on a tall phone', () => {
    expect(fitGrid(2, 1000, 500, 8).cols).toBe(2)
    expect(fitGrid(2, 360, 700, 8).cols).toBe(1)
  })

  test('three or four make a two by two grid', () => {
    const fit = fitGrid(4, 1000, 600, 8)
    expect(fit.cols).toBe(2)
    expect(fit.width).toBe(496)
    expect(fit.height).toBe(279)
  })

  test('three spread over two columns when that is nearly as large as one column', () => {
    expect(fitGrid(3, 696, 620, 8).cols).toBe(2)
    expect(fitGrid(3, 360, 900, 8).cols).toBe(1)
  })

  test('five to nine use three columns on a wide stage', () => {
    expect(fitGrid(7, 1200, 700, 8).cols).toBe(3)
  })

  test('ten or more never exceed four columns', () => {
    expect(fitGrid(16, 1600, 900, 8).cols).toBe(4)
    expect(fitGrid(30, 4000, 900, 8).cols).toBe(4)
  })

  test('a wider tile that fits takes priority over spreading into undersized columns', () => {
    expect(fitGrid(6, 460, 300)).toEqual({ cols: 2, width: 168, height: 94 })
    expect(fitGrid(6, 460, 300, 8, 148)).toEqual({ cols: 3, width: 148, height: 83 })
  })

  test('tiles never shrink below the minimum width; the grid scrolls instead', () => {
    const fit = fitGrid(12, 360, 200, 8, 150)
    expect(fit.cols).toBe(2)
    expect(fit.width).toBe(176)
    expect(fit.height).toBe(99)
  })

  test('an unmeasured stage does not blow up', () => {
    expect(fitGrid(3, 0, 0).width).toBe(0)
    expect(fitGrid(0, 800, 450).cols).toBe(1)
  })
})

describe('focus state', () => {
  test('clicking a tile focuses it, clicking it again returns to the grid', () => {
    expect(toggleFocus(null, 'alice')).toBe('alice')
    expect(toggleFocus('alice', 'alice')).toBeNull()
    expect(toggleFocus('alice', 'bob')).toBe('bob')
  })

  test('focus is dropped when the participant leaves', () => {
    expect(keepFocus('bob', ['alice', 'bob'])).toBe('bob')
    expect(keepFocus('bob', ['alice'])).toBeNull()
    expect(keepFocus(null, ['alice'])).toBeNull()
  })
})

describe('personal tile pins', () => {
  test('keeps up to four pins in the order they were selected', () => {
    expect(togglePin([], 'alice')).toEqual(['alice'])
    expect(togglePin(['alice', 'bob'], 'alice')).toEqual(['bob'])
    expect(togglePin(['alice', 'bob', 'carol', 'dave'], 'erin')).toEqual([
      'bob',
      'carol',
      'dave',
      'erin',
    ])
  })

  test('drops pins for seats that left and rejects malformed saved data', () => {
    expect(keepPins(['alice', 'alice', 'gone'], ['alice', 'bob'])).toEqual(['alice'])
    expect(readPins('{bad')).toEqual([])
    expect(readPins(JSON.stringify(['alice', 3, 'bob']))).toEqual([])
  })

  test('serializes only the bounded pin list', () => {
    expect(writePins(['alice', 'alice', 'bob'])).toBe('["alice","bob"]')
  })
})

describe('link quality', () => {
  test('any failure is bad, any pending link is connecting, otherwise good', () => {
    expect(linkQuality([])).toBe('good')
    expect(linkQuality(['connected', 'connected'])).toBe('good')
    expect(linkQuality(['connected', 'connecting'])).toBe('connecting')
    expect(linkQuality(['new'])).toBe('connecting')
    expect(linkQuality(['connecting', 'disconnected'])).toBe('bad')
    expect(linkQuality(['failed'])).toBe('bad')
  })
})

describe('call log', () => {
  const log = (answered: number | null, ended: number | null, outcome: string | null) => ({
    from: 'alice',
    answered_at: answered,
    ended_at: ended,
    outcome: outcome as 'missed' | 'declined' | 'completed' | null,
    p2p: null,
    video: null,
  })

  test('tones', () => {
    expect(callTone(log(null, null, null))).toBe('ringing')
    expect(callTone(log(10, null, null))).toBe('active')
    expect(callTone(log(10, 70, 'completed'))).toBe('ended')
    expect(callTone(log(null, 30, 'declined'))).toBe('declined')
    expect(callTone(log(null, 30, 'missed'))).toBe('missed')
    expect(callTone(log(null, 30, 'completed'))).toBe('missed')
  })

  test('durations', () => {
    expect(fmtDuration(5)).toBe('0:05')
    expect(fmtDuration(3725)).toBe('1:02:05')
    expect(spokenDuration(12)).toBe('a few seconds')
    expect(spokenDuration(60)).toBe('1 minute')
    expect(spokenDuration(150)).toBe('2 minutes')
    expect(spokenDuration(3600)).toBe('1 hour')
    expect(spokenDuration(3720)).toBe('1 hour 2 minutes')
  })
})

describe('screen tiles', () => {
  const tiles = (sharing: string[]) =>
    stageTiles(['alice', 'bob', 'carol'], u => (sharing.includes(u) ? screenKey(u) : null))

  test('a share is a tile of its own ahead of the people', () => {
    expect(tiles([])).toEqual(['alice', 'bob', 'carol'])
    expect(tiles(['bob'])).toEqual(['bob:screen', 'alice', 'bob', 'carol'])
    expect(tiles(['carol', 'alice'])).toEqual([
      'alice:screen',
      'carol:screen',
      'alice',
      'bob',
      'carol',
    ])
  })
})

describe('shares that ended while watched', () => {
  const call = { sharing: [] as string[], present: ['ann', 'bob', 'cy'] }

  test('a watched share that ends is listed, one that was not watched is not', () => {
    expect(endedShares([], ['bob'], call)).toEqual(['bob'])
    expect(endedShares([], [], call)).toEqual([])
    expect(endedShares([], ['bob'], { ...call, sharing: ['bob'] })).toEqual([])
  })

  test('someone stays listed until they share again or leave', () => {
    expect(endedShares(['bob'], [], call)).toEqual(['bob'])
    expect(endedShares(['bob'], ['bob', 'cy'], call)).toEqual(['bob', 'cy'])
    expect(endedShares(['bob', 'cy'], [], { ...call, sharing: ['bob'] })).toEqual(['cy'])
    expect(endedShares(['bob'], [], { ...call, present: ['ann'] })).toEqual([])
  })
})

describe('auto-focus', () => {
  test('a new share takes the focus once', () => {
    const first = autoFocus(new Set(), [{ key: 'bob:screen', id: 'r1', own: false }])
    expect(first.focus).toBe('bob:screen')
    const again = autoFocus(first.seen, [{ key: 'bob:screen', id: 'r1', own: false }])
    expect(again.focus).toBe(null)
    expect(again.seen).toBe(first.seen)
  })

  test('the newest of several fresh shares wins, and a restarted share is new', () => {
    const both = autoFocus(new Set(), [
      { key: 'alice:screen', id: 'r1', own: false },
      { key: 'bob:screen', id: 'r2', own: false },
    ])
    expect(both.focus).toBe('bob:screen')
    expect(autoFocus(both.seen, []).focus).toBe(null)
    expect(autoFocus(both.seen, [{ key: 'bob:screen', id: 'r3', own: false }]).focus).toBe(
      'bob:screen'
    )
  })

  test('a share that ended and is seen again does not take the focus', () => {
    const one = autoFocus(new Set(), [{ key: 'bob:screen', id: 'r1', own: false }])
    const gone = autoFocus(one.seen, [])
    expect(autoFocus(gone.seen, [{ key: 'bob:screen', id: 'r1', own: false }]).focus).toBe(null)
  })

  test('your own share never takes the focus, but a share that starts while you share does', () => {
    const mine = { key: 'alice:screen', id: 'r1', own: true }
    const alone = autoFocus(new Set(), [mine])
    expect(alone.focus).toBe(null)
    const joined = autoFocus(alone.seen, [mine, { key: 'bob:screen', id: 'r2', own: false }])
    expect(joined.focus).toBe('bob:screen')
    expect(autoFocus(joined.seen, [mine, { key: 'bob:screen', id: 'r2', own: false }]).focus).toBe(
      null
    )
  })
})

describe('tileQuality', () => {
  test('a tile takes the smallest camera layer that fills it', () => {
    expect(tileQuality(90)).toBe('l')
    expect(tileQuality(270)).toBe('l')
    expect(tileQuality(271)).toBe('m')
    expect(tileQuality(540)).toBe('m')
    expect(tileQuality(541)).toBe('h')
    expect(tileQuality(107, 3)).toBe('l')
    expect(tileQuality(186, 2)).toBe('m')
    expect(tileQuality(300, 2)).toBe('h')
    expect(tileQuality(300, 0.5)).toBe('m')
  })
})

describe('lastSpeakers', () => {
  const id = (x: string) => x
  test('up to n everyone shows, past it the last speakers in their usual order', () => {
    const people = ['me', 'a', 'b', 'c', 'd', 'e']
    expect(lastSpeakers(people, id, new Map(), 6)).toEqual({ shown: people, more: 0 })
    const spoke = new Map([
      ['d', 30],
      ['a', 10],
      ['e', 20],
    ])
    expect(lastSpeakers(people, id, spoke, 3)).toEqual({ shown: ['a', 'd', 'e'], more: 3 })
    expect(lastSpeakers(people, id, spoke, 3, p => p === 'me')).toEqual({
      shown: ['me', 'd', 'e'],
      more: 3,
    })
    expect(lastSpeakers(people, id, new Map(), 2)).toEqual({ shown: ['me', 'a'], more: 4 })
    expect(lastSpeakers(people, id, spoke, 1, p => p === 'me' || p === 'b')).toEqual({
      shown: ['me', 'b'],
      more: 4,
    })
  })
})
