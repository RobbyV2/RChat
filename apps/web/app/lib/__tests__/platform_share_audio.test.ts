import { describe, expect, test } from 'bun:test'
import type { Invoke } from '../platform/desktop'
import { desktopShareAudio } from '../platform/share_audio'

describe('share audio from the desktop app', () => {
  test('simultaneous probes share one request and reopening refreshes the app list', async () => {
    let asked = 0
    const invoke = (async () => {
      asked++
      return { system: false, apps: [{ id: String(asked), label: 'Player' }] }
    }) as Invoke
    const audio = desktopShareAudio(invoke)
    expect(audio.offer()).toEqual({ system: false, apps: null })
    const [a, b] = await Promise.all([audio.probe(), audio.probe()])
    expect(a.apps).toEqual([{ id: '1', label: 'Player' }])
    expect(a).toBe(b)
    expect(asked).toBe(1)
    expect((await audio.probe()).apps?.[0].id).toBe('2')
  })

  test('a shell without the command offers nothing and starts nothing', async () => {
    const invoke = (async () => {
      throw new Error('unknown command')
    }) as Invoke
    const audio = desktopShareAudio(invoke)
    expect((await audio.probe()).system).toBe(false)
    expect(audio.offer()).toEqual({ system: false, apps: null })
    expect(await audio.start(null)).toBeNull()
  })
})
