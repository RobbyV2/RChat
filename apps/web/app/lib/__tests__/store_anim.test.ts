import { afterEach, beforeEach, describe, expect, test } from 'bun:test'
import { useStore } from '../store'
import { ANIM_DEFAULT } from '../motion/setting'
import { me, memoryStorage } from './fixtures'

const st = () => useStore.getState()
const storage = new Map<string, string>()

beforeEach(() => {
  storage.clear()
  Object.assign(globalThis, {
    localStorage: {
      getItem: (k: string) => storage.get(k) ?? null,
      setItem: (k: string, v: string) => void storage.set(k, v),
      removeItem: (k: string) => void storage.delete(k),
    },
  })
  useStore.setState({ me: me('alice'), guest: false, anim: ANIM_DEFAULT })
})

afterEach(() => {
  Object.assign(globalThis, { localStorage: memoryStorage })
  useStore.setState({ me: null, guest: false, anim: ANIM_DEFAULT })
})

describe('the Animations setting in the store', () => {
  test('starts on and is saved per account', () => {
    expect(st().anim).toEqual({ on: true, motion: 'device', style: 'subtle', custom: {} })
    st().setAnim({ on: true, motion: 'always', style: 'subtle', custom: {} })
    expect(st().anim).toEqual({ on: true, motion: 'always', style: 'subtle', custom: {} })
    expect(storage.get('rchat_anim:alice')).toBe(
      '{"v":1,"on":true,"motion":"always","style":"subtle","custom":{}}'
    )
  })

  test('an existing opt-out survives a reload and stays with its account', () => {
    storage.set('rchat_anim:alice', '{"v":1,"on":false,"motion":"device"}')
    st().reloadAnim()
    expect(st().anim).toEqual({ ...ANIM_DEFAULT, on: false })
    useStore.setState({ me: me('bob') })
    st().reloadAnim()
    expect(st().anim).toEqual(ANIM_DEFAULT)
    expect(storage.has('rchat_anim:bob')).toBe(false)
  })

  test('another tab changing it reloads it, and junk reads as the default', () => {
    storage.set('rchat_anim:alice', '{"v":1,"on":true,"motion":"still"}')
    st().reloadAnim()
    expect(st().anim).toEqual({ on: true, motion: 'still', style: 'subtle', custom: {} })
    storage.set('rchat_anim:alice', '{not json')
    st().reloadAnim()
    expect(st().anim).toEqual(ANIM_DEFAULT)
  })

  test('guests keep their own, and nobody signed in saves nothing', () => {
    useStore.setState({ me: null, guest: true })
    st().setAnim({ on: false, motion: 'device', style: 'subtle', custom: {} })
    expect(storage.get('rchat_anim:guest')).toBe(
      '{"v":1,"on":false,"motion":"device","style":"subtle","custom":{}}'
    )
    useStore.setState({ me: null, guest: false, anim: ANIM_DEFAULT })
    st().setAnim({ on: false, motion: 'device', style: 'subtle', custom: {} })
    expect([...storage.keys()]).toEqual(['rchat_anim:guest'])
  })

  test('an imported config sets it', async () => {
    const doc = {
      v: 1 as const,
      animations: { on: true, motion: 'still' as const, style: 'lively' as const, custom: {} },
    }
    expect(await st().applyConfig(doc, ['animations'])).toBeNull()
    expect(st().anim).toEqual({ on: true, motion: 'still', style: 'lively', custom: {} })
    expect(storage.get('rchat_anim:alice')).toBe(
      '{"v":1,"on":true,"motion":"still","style":"lively","custom":{}}'
    )
  })
})
