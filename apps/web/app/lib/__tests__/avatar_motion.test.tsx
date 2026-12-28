import { afterEach, describe, expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { PictureOver } from '../../components/avatar_picture'
import { UserAvatar } from '../../components/user_avatar'
import { animatedSizeFor, hasAnimation } from '../avatar_images'
import {
  ANIMATE_MODES,
  PLAYING_MAX,
  parseAnimateMode,
  playSlots,
  wantsToPlay,
  watchPicture,
} from '../avatar_motion'
import { pictured } from '../people'
import { useStore } from '../store'

describe('when an animated picture plays', () => {
  test('fresh devices play visible pictures and saved modes take precedence', () => {
    expect(useStore.getInitialState().animateMode).toBe('always')
    for (const mode of ANIMATE_MODES) expect(parseAnimateMode(mode)).toBe(mode)
    for (const bad of [null, undefined, '', 'on', 1, {}])
      expect(parseAnimateMode(bad)).toBe('always')
  })

  test('it plays when pointed at, always or never, and never with reduced motion', () => {
    expect(wantsToPlay('hover', true, true)).toBe(true)
    expect(wantsToPlay('hover', true, false)).toBe(false)
    expect(wantsToPlay('always', true, false)).toBe(true)
    expect(wantsToPlay('never', true, true)).toBe(false)
    for (const mode of ANIMATE_MODES) expect(wantsToPlay(mode, false, true)).toBe(false)
  })

  test('at most 8 play at once, and a place given back is taken again', () => {
    const slots = playSlots()
    const all = Array.from({ length: PLAYING_MAX + 1 }, () => ({}))
    expect(all.map(who => slots.take(who))).toEqual([...Array(PLAYING_MAX).fill(true), false])
    expect(slots.take(all[0])).toBe(true)
    expect(slots.count()).toBe(8)
    slots.give(all[3])
    expect(slots.take(all[PLAYING_MAX])).toBe(true)
    expect(slots.take(all[3])).toBe(false)
  })

  test('visible pictures share one observer and release it with the last picture', () => {
    const original = Object.getOwnPropertyDescriptor(globalThis, 'IntersectionObserver')
    const watched = new Set<Element>()
    const observers: IntersectionObserverCallback[] = []
    let disconnected = 0
    class Observer {
      constructor(callback: IntersectionObserverCallback) {
        observers.push(callback)
      }
      observe(node: Element) {
        watched.add(node)
      }
      unobserve(node: Element) {
        watched.delete(node)
      }
      disconnect() {
        disconnected++
      }
    }
    Object.defineProperty(globalThis, 'IntersectionObserver', {
      configurable: true,
      value: Observer,
    })
    const nodes = Array.from({ length: 100 }, () => ({}) as Element)
    const changes: [number, boolean][] = []
    const stop = nodes.map((node, i) => watchPicture(node, seen => changes.push([i, seen])))
    try {
      expect(observers.length).toBe(1)
      expect(watched.size).toBe(100)
      const emit = () =>
        observers[0](
          [
            { target: nodes[1], isIntersecting: true } as IntersectionObserverEntry,
            { target: nodes[0], isIntersecting: true } as IntersectionObserverEntry,
            { target: nodes[0], isIntersecting: false } as IntersectionObserverEntry,
          ],
          {} as IntersectionObserver
        )
      emit()
      expect(changes).toEqual([
        [0, false],
        [1, true],
      ])
      for (const off of stop.slice(1)) off()
      expect(disconnected).toBe(0)
      expect(watched.size).toBe(1)
      stop[0]()
      expect(disconnected).toBe(1)
      emit()
      expect(changes).toHaveLength(2)
    } finally {
      for (const off of stop) off()
      if (original) Object.defineProperty(globalThis, 'IntersectionObserver', original)
      else Reflect.deleteProperty(globalThis, 'IntersectionObserver')
    }
  })

  test('the id of a picture says whether it has an animation, and a drawing picks its size', () => {
    expect(hasAnimation(`${'0'.repeat(32)}-a`)).toBe(true)
    expect(hasAnimation('0'.repeat(32))).toBe(false)
    expect(hasAnimation(null)).toBe(false)
    expect(animatedSizeFor(32)).toBe(128)
    expect(animatedSizeFor(128)).toBe(128)
    expect(animatedSizeFor(160)).toBe(512)
  })
})

describe('the picture overlay', () => {
  test('an animation loads over the picture only while it plays', () => {
    const still = renderToStaticMarkup(
      <PictureOver src="/p/64" size={32}>
        <i />
      </PictureOver>
    )
    expect(still).not.toContain('data-avatar-animation')
    const playing = renderToStaticMarkup(
      <PictureOver src="/p/64" moving="/p/128/animated" size={32}>
        <i />
      </PictureOver>
    )
    expect(playing).toContain('data-avatar-animation="loading"')
    expect(playing).toContain('src="/p/128/animated"')
    expect(playing).toContain('src="/p/64"')
    expect(
      renderToStaticMarkup(
        <PictureOver src={null} moving="/p/128/animated" size={32}>
          <i />
        </PictureOver>
      )
    ).toBe('<i></i>')
  })
})

describe('an avatar with an animated picture', () => {
  const first = useStore.getInitialState()
  const saved = {
    settings: first.settings,
    streamer: first.streamer,
    animateMode: first.animateMode,
  }
  afterEach(() => void Object.assign(first, saved))
  const id = `${'0123456789abcdef'.repeat(2)}-a`
  const carol = pictured('carol', { kind: 'identicon', color: null, image: id }, 'own')

  test('the first frame shows and no animation is asked for until something points at it', () => {
    Object.assign(first, {
      settings: { ...saved.settings, profile_pictures: true, animated_profile_pictures: true },
      streamer: false,
      animateMode: 'hover',
    })
    const html = renderToStaticMarkup(<UserAvatar person={carol} size={32} />)
    expect(html).toContain(`/avatars/${id}/64"`)
    expect(html).not.toContain('/animated')
    expect(renderToStaticMarkup(<UserAvatar person={carol} size={32} animate />)).not.toContain(
      '/animated'
    )
  })
})
