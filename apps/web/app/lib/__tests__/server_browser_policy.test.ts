import { expect, test } from 'bun:test'
import { parseLayout, publicLayout, sameLayout } from '../server_browser/preview'
import { jsBuild, wasmBuild } from './helpers/perms'

for (const [name, load] of [
  ['WebAssembly', wasmBuild],
  ['JavaScript', jsBuild],
] as const)
  test(`the ${name} server preview checks agree with the editor for members and guests`, async () => {
    const rules = await load()
    const events = { kind: 'events', audience: 'members', size: 'small' }
    const title = { kind: 'about', audience: 'invite', size: 'wide' }
    const shape = { v: 1, blocks: [title, events] }
    const raw = JSON.stringify(shape)
    const member = parseLayout(shape)!
    for (const invite of [false, true]) {
      const actual = rules.place_preview(raw, invite)
      expect(actual).not.toBeUndefined()
      const parsed = parseLayout(JSON.parse(actual!))
      expect(parsed).not.toBeNull()
      expect(sameLayout(parsed!, invite ? publicLayout(member) : member)).toBe(true)
      if (invite) expect(actual).not.toContain('events')
    }
    for (const invalid of [
      { ...events, audience: 'invite' },
      { ...events, size: 'room' },
      { ...events, title: 'Unavailable to guests' },
    ]) {
      const layout = { v: 1, blocks: [invalid] }
      expect(parseLayout(layout)).toBeNull()
      expect(rules.place_preview(JSON.stringify(layout), true)).toBeUndefined()
    }
  })
