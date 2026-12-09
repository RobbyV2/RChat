import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { RailFolder, RailMini, RailTile, dropOnRail, folderLabel } from '../../components/rail_tile'
import { unnamed, serverCalled, type Label, type NameLabeller } from '../names'
import type { Folder } from '../nav_layout'

const press = { 'data-long-press': '' } as never
const folder: Folder = { id: 'f1', name: null, servers: ['a', 'b'], open: false }

test('a drop lands on a folder, on a server, in an open folder or on the rail', () => {
  const calls: unknown[][] = []
  const rail = {
    addToFolder: (f: string) => void calls.push(['add', f]),
    merge: (s: string) => void calls.push(['merge', s]),
    moveIntoFolder: (f: string, i: number) => void calls.push(['into', f, i]),
    move: (i: number) => void calls.push(['move', i]),
  }
  const keys = { folder: 'F:', server: 'S:', zone: 'Z:' }
  dropOnRail({ zone: 'rail', index: 2, onto: 'F:f1' }, keys, rail)
  dropOnRail({ zone: 'rail', index: 2, onto: 'S:other' }, keys, rail)
  dropOnRail({ zone: 'Z:f1', index: 1, onto: null }, keys, rail)
  dropOnRail({ zone: 'rail', index: 3, onto: null }, keys, rail)
  expect(calls).toEqual([
    ['add', 'f1'],
    ['merge', 'other'],
    ['into', 'f1', 1],
    ['move', 3],
  ])
})

test('one tile draws a hosted and a P2P server with the same marks', () => {
  const tile = (peer: boolean) =>
    renderToStaticMarkup(
      <RailTile
        peer={peer}
        active={false}
        called={unnamed('Harbor')}
        muted={false}
        unread
        mentioned={false}
        pings={0}
        voice={0}
        scope={{ kind: 'server', name: 'harbor' }}
        inFolder={false}
        press={press}
        onClick={() => {}}
      >
        <i />
      </RailTile>
    )
  const hosted = tile(false)
  const p2p = tile(true)
  for (const html of [hosted, p2p]) {
    expect(html).toContain('title="Unread messages"')
    expect(html).toContain('data-drop-onto="Create folder"')
  }
  expect(hosted).toContain('aria-label="Harbor"')
  expect(p2p).toContain('aria-label="Harbor, peer-to-peer"')
  expect(p2p).toContain('lucide-waypoints')
  expect(hosted.includes('lucide-waypoints')).toBe(false)
})

test('one folder draws both rails, closed as a grid and open over its tiles', () => {
  const draw = (peer: boolean, open: boolean) =>
    renderToStaticMarkup(
      <RailFolder
        peer={peer}
        folder={{ ...folder, open }}
        label={unnamed('Work')}
        style={undefined}
        unread={false}
        mentioned={false}
        pings={2}
        voice={0}
        zone="zone:f1"
        press={press}
        onToggle={() => {}}
        minis={<RailMini>m</RailMini>}
      >
        <b>tiles</b>
      </RailFolder>
    )
  for (const peer of [false, true]) {
    const closed = draw(peer, false)
    expect(closed).toContain('aria-expanded="false"')
    expect(closed).toContain('folder-mini')
    expect(closed.includes('tiles')).toBe(false)
    const open = draw(peer, true)
    expect(open).toContain('data-drop-zone="zone:f1"')
    expect(open).toContain('<b>tiles</b>')
  }
  expect(draw(true, false)).toContain('folder-badge-p2p')
})

test('an unnamed folder is called by its first four servers on both rails', () => {
  const say = Object.assign((n: { text?: string }) => unnamed(String(n.text ?? n)), {
    line: (_generic: string, named: () => Label) => named(),
  }) as unknown as NameLabeller
  const names = ['a', 'b', 'c', 'd', 'e', 'f'].map(n => serverCalled(n))
  const text = (l: Label) => String(l)
  expect(text(folderLabel(folder, names, say))).toContain('and 2 more')
  expect(text(folderLabel(folder, names, say, 'P2P folder: '))).toContain('P2P folder: ')
  expect(text(folderLabel({ ...folder, name: 'Work' }, names, say))).toBe('Work')
})
