import { describe, expect, test } from 'bun:test'
import { ManualTime } from '../clock'
import { ANNOUNCE_GAP, announceLine, createAnnouncer } from '../announce'
import { parseDisplay } from '../display'

describe('new message announcements', () => {
  test('the first is read at once, later ones wait and are summed up', () => {
    const clock = new ManualTime()
    const said: string[] = []
    const a = createAnnouncer(clock, line => said.push(line))
    a.push('Pat', 'hello')
    a.push('Lee', 'one')
    a.push('Lee', 'two')
    expect(said).toEqual(['Pat: hello'])
    clock.advance(ANNOUNCE_GAP)
    expect(said).toEqual(['Pat: hello', '2 new messages'])
    a.push('Kim', 'three')
    clock.advance(ANNOUNCE_GAP)
    expect(said.at(-1)).toBe('Kim: three')
    clock.advance(ANNOUNCE_GAP * 2)
    a.push('Kim', 'four')
    expect(said.at(-1)).toBe('Kim: four')
  })

  test('stopping drops what waits', () => {
    const clock = new ManualTime()
    const said: string[] = []
    const a = createAnnouncer(clock, line => said.push(line))
    a.push('Pat', 'a')
    a.push('Pat', 'b')
    a.stop()
    clock.advance(ANNOUNCE_GAP * 3)
    expect(said).toEqual(['Pat: a'])
  })

  test('a message without text says it has an attachment', () => {
    expect(announceLine('Pat', '  ')).toBe('Pat: Attachment')
  })

  test('the device choice is off unless set', () => {
    expect(parseDisplay(null).announce).toBe(false)
    expect(parseDisplay(JSON.stringify({ v: 1, announce: 'yes' })).announce).toBe(false)
    expect(parseDisplay(JSON.stringify({ v: 1, announce: true })).announce).toBe(true)
  })
})
