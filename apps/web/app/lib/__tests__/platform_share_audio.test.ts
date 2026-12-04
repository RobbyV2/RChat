import { describe, expect, test } from 'bun:test'
import type { Invoke } from '../platform/desktop'
import { desktopShareAudio } from '../platform/share_audio'

describe('share audio from the desktop app', () => {
  test('is offered only when the shell says so, asked once', async () => {
    let asked = 0
    const invoke = (async () => {
      asked++
      return { system: true }
    }) as Invoke
    const audio = desktopShareAudio(invoke)
    expect(audio.system()).toBe(false)
    expect(await audio.probe()).toBe(true)
    expect(await audio.probe()).toBe(true)
    expect(audio.system()).toBe(true)
    expect(asked).toBe(1)
  })

  test('a shell without the command offers nothing and starts nothing', async () => {
    const invoke = (async () => {
      throw new Error('unknown command')
    }) as Invoke
    const audio = desktopShareAudio(invoke)
    expect(await audio.probe()).toBe(false)
    expect(audio.system()).toBe(false)
    expect(await audio.start()).toBeNull()
  })
})
