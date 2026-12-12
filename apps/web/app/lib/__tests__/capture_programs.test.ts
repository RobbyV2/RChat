import { describe, expect, test } from 'bun:test'
import {
  addPrograms,
  captureSelection,
  MAX_PROGRAMS,
  programOptions,
  programRows,
  runningChoices,
} from '../capture_programs'
import { CAPTURE_POLL_MS, pollPrograms } from '../capture_watch'
import { ManualTime } from '../clock'
import { shellOf, type Invoke } from '../platform/desktop'

const saved = {
  selected: ['OBS Studio', 'Recorder.exe'],
  families: [
    { name: 'OBS Studio', aliases: ['obs', 'obs64.exe'] },
    { name: 'XSplit', aliases: ['xsplit.exe'] },
  ],
}

const selection = () => {
  const read = captureSelection.parse(saved)
  if (!read.ok) throw new Error('Cannot read the selection')
  return read.value
}

describe('program selection', () => {
  test('the same exact names and families apply to picking and typing', () => {
    const initial = selection()
    expect(addPrograms(initial, initial.selected, ['obs64.EXE'])).toHaveProperty('error')
    expect(addPrograms(initial, initial.selected, [' recorder.exe '])).toHaveProperty('error')
    const chosen = addPrograms(initial, [], [' Xsplit.EXE '])
    if ('error' in chosen) throw new Error(chosen.error)
    expect<readonly string[]>(chosen.selected).toEqual(['XSplit'])
    expect<readonly string[]>(programOptions(initial, chosen.selected)).toEqual([
      'OBS Studio',
      'XSplit',
      'Recorder.exe',
    ])
    expect(addPrograms(initial, chosen.selected, ['录屏'])).toMatchObject({
      selected: ['XSplit', '录屏'],
    })
    expect(
      addPrograms(initial, Array(MAX_PROGRAMS).fill(initial.selected[0]), ['Other'])
    ).toHaveProperty('error')
  })

  test('multi-select can span pages and cannot partly apply a conflicting group', () => {
    const initial = selection()
    const before = [...initial.selected]
    expect(addPrograms(initial, initial.selected, ['one.exe', 'two.exe'])).toMatchObject({
      selected: [...before, 'one.exe', 'two.exe'],
    })
    for (const bad of [
      ['one', 'ONE'],
      ['ok', 'obs.exe', 'obs64.exe'],
      ['other', 'Recorder.exe'],
      ['other', '/tmp/bad'],
      Array.from({ length: MAX_PROGRAMS }, (_, i) => `test${i}`),
    ]) {
      expect(addPrograms(initial, initial.selected, bad)).toHaveProperty('error')
      expect(initial.selected).toEqual(before)
    }
  })

  test('the picker filters locally and omits selected names', () => {
    const apps = runningChoices.parse({
      limited: false,
      names: ['recorder.exe', 'Music', 'Screen Recorder'],
    })
    if (!apps.ok || !apps.value) throw new Error('Could not list apps')
    expect<readonly string[]>(programRows(apps.value.names, selection().selected, 'REC')).toEqual([
      'Screen Recorder',
    ])
    expect(programRows(apps.value.names, [], '   missing ')).toEqual([])
    expect(runningChoices.parse(null)).toEqual({ ok: true, value: null })
  })

  test('neither source accepts paths, controls, ambiguous duplicates or oversized lists', () => {
    for (const name of ['a/b', 'C:\\x.exe', 'x\u202eexe', 'file*', ' ', 'a\nb', 'x'.repeat(97)]) {
      expect(captureSelection.parse({ ...saved, selected: [name] }).ok).toBe(false)
      expect(runningChoices.parse({ names: [name], limited: false }).ok).toBe(false)
    }
    for (const selected of [[], ['a', 'A'], Array.from({ length: 33 }, (_, i) => 'x' + i)])
      expect(captureSelection.parse({ ...saved, selected }).ok).toBe(false)
    expect(
      runningChoices.parse({ names: Array.from({ length: 257 }, (_, i) => 'x' + i), limited: true })
        .ok
    ).toBe(false)
  })

  test('background checks request no names and reject malformed responses', async () => {
    const calls: string[] = []
    const call: Invoke = async <T>(cmd: string, args?: unknown) => {
      calls.push(cmd)
      expect(args).toBeUndefined()
      return (cmd === 'capture_programs' ? saved : ['private']) as T
    }
    const shell = shellOf(call)
    expect(await shell.capturePrograms()).toEqual(selection())
    await expect(shell.captureRunning()).rejects.toThrow()
    expect(calls).toEqual(['capture_programs', 'capture_running'])
  })
})

const device = () => ({
  streamer: false,
  streamerRevision: 0,
  setStreamer(on: boolean) {
    this.streamer = on
    this.streamerRevision++
  },
})

describe('program watch', () => {
  test('a failed scan never reveals names and manual changes survive a stop', async () => {
    const state = device()
    const time = new ManualTime()
    const failure: boolean[] = []
    const scans = [true, null, false]
    const watch = pollPrograms(
      time,
      async () => {
        const next = scans.shift()
        if (next == null) throw new Error('scan')
        return next
      },
      state,
      failed => failure.push(failed)
    )
    await time.pass(0)
    expect(state.streamer).toBe(true)
    await time.pass(CAPTURE_POLL_MS)
    expect(state.streamer).toBe(true)
    state.setStreamer(false)
    state.setStreamer(true)
    await time.pass(CAPTURE_POLL_MS)
    expect(state.streamer).toBe(true)
    expect(failure).toEqual([false, true, false])
    watch.stop()
    expect(time.pending).toBe(0)
  })

  test('a changed selection invalidates a pending scan and does not start overlapping scans', async () => {
    const state = device()
    const time = new ManualTime()
    const scans: ((answer: boolean) => void)[] = []
    const watch = pollPrograms(
      time,
      () => new Promise(resolve => scans.push(resolve)),
      state,
      () => {}
    )
    watch.refresh()
    watch.refresh()
    expect(scans.length).toBe(1)
    scans[0](true)
    await time.pass(0)
    expect(scans.length).toBe(2)
    expect(state.streamer).toBe(false)
    watch.stop()
    scans[1](true)
    await time.pass(0)
    expect(state.streamer).toBe(false)
    expect(time.pending).toBe(0)
  })
})
