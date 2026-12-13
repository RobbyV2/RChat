import { describe, expect, test } from 'bun:test'
import { removalKey } from '../p2p/embed_removal'
import { Hub, ManualClock } from './p2p_net'
import { joinWithCode, makeMember, pump, restart, stopMember } from './p2p_server_net'

describe('embeds in a P2P room', () => {
  test('a message with an embed shows it to the other member', async () => {
    const hub = new Hub()
    const clock = new ManualClock()
    const a = await makeMember(hub, 'Alice', clock)
    const b = await makeMember(hub, 'Bob', clock)
    const room = await a.servers.create('Cards')
    await joinWithCode(clock, a, room, b)
    const ch = a.servers.views.view(room)!.channels[0].id
    const card = { title: 'Card', description: 'Shown to Bob' }
    await a.servers.messages.send(room, { ch, body: 'see', emb: [card] })
    const seen = async () =>
      (await b.servers.loadChannel(room, ch)).messages.find(m => m.body === 'see')?.emb
    await pump(clock, async () => (await seen())?.length === 1, 'b sees the card')
    expect(await seen()).toEqual([card])
  })
  test('channel settings refuse new cards and keep posted cards readable', async () => {
    const hub = new Hub()
    const clock = new ManualClock()
    const a = await makeMember(hub, 'Alice', clock)
    const b = await makeMember(hub, 'Bob', clock)
    const room = await a.servers.create('Cards')
    await joinWithCode(clock, a, room, b)
    const ch = a.servers.views.view(room)!.channels[0].id
    const card = { title: 'Meeting' }
    const id = await b.servers.messages.send(room, { ch, body: 'before', emb: [card] })
    await a.servers.emitter.setChannelFeatures(room, ch, { custom_embeds: false })
    await pump(
      clock,
      async () =>
        b.servers.views.view(room)?.channels.find(c => c.id === ch)?.features?.custom_embeds ===
        false,
      'channel settings arrive'
    )
    const refuse = (action: Promise<unknown>) =>
      action.then(
        () => null,
        (error: Error) => error.message
      )
    expect(await refuse(b.servers.messages.send(room, { ch, body: 'new card', emb: [card] }))).toBe(
      'Custom embeds are turned off in this channel.'
    )
    expect(
      await refuse(b.servers.messages.edit(room, id, 'add card', undefined, [{ title: 'New' }]))
    ).toBe('Custom embeds are turned off in this channel.')
    await b.servers.messages.edit(room, id, 'updated text')
    const message = async (p: typeof a) =>
      (await p.servers.loadChannel(room, ch)).messages.find(m => m.id === id)
    await pump(clock, async () => (await message(a))?.body === 'updated text', 'text edit')
    expect((await message(a))?.emb).toEqual([card])
    stopMember(a)
    const again = await restart(hub, a, clock)
    expect((await message(again))?.emb).toEqual([card])
    expect(
      again.servers.views.view(room)?.channels.find(c => c.id === ch)?.features?.custom_embeds
    ).toBe(false)
  })
  test('the author restores a moderator-hidden link after both devices reopen the room', async () => {
    const hub = new Hub()
    const clock = new ManualClock()
    let a = await makeMember(hub, 'Alice', clock)
    let b = await makeMember(hub, 'Bob', clock)
    const room = await a.servers.create('Previews')
    await joinWithCode(clock, a, room, b)
    const ch = a.servers.views.view(room)!.channels[0].id
    const body = 'https://example.com/keep'
    const id = await b.servers.messages.send(room, { ch, body })
    const read = async (peer: typeof a) =>
      (await peer.servers.loadChannel(room, ch)).messages.find(m => m.id === id)
    await pump(clock, async () => !!(await read(a)), 'moderator sees message')
    await a.servers.messages.setPreviewsHidden(room, id, true)
    await pump(clock, async () => (await read(b))?.embedsHidden === true, 'author sees removal')
    expect(await read(b)).toMatchObject({ body, edited: null })
    const refused = await a.servers.messages.setPreviewsHidden(room, id, false).then(
      () => null,
      (error: Error) => error.message
    )
    expect(refused).toBe('Only the author can show these previews')
    stopMember(a)
    stopMember(b)
    a = await restart(hub, a, clock)
    b = await restart(hub, b, clock)
    expect((await read(a))?.embedsHidden).toBe(true)
    expect((await read(b))?.embedsHidden).toBe(true)
    await b.servers.messages.setPreviewsHidden(room, id, false)
    await pump(clock, async () => !(await read(a))?.embedsHidden, 'restored for moderator')
    expect(await read(a)).toMatchObject({ body, edited: null })
  })

  test('the author and moderators remove individual copies across edits and a restart', async () => {
    const hub = new Hub()
    const clock = new ManualClock()
    const a = await makeMember(hub, 'Alice', clock)
    const b = await makeMember(hub, 'Bob', clock)
    const room = await a.servers.create('Cards')
    await joinWithCode(clock, a, room, b)
    const ch = a.servers.views.view(room)!.channels[0].id
    const same = { title: 'Same' }
    const last = { title: 'Other' }
    const emb = [same, same, last]
    const id = await b.servers.messages.send(room, {
      ch,
      body: 'First version',
      emb: [{ title: 'Original' }],
    })
    await b.servers.messages.edit(room, id, 'See these', undefined, emb)
    const read = async (peer: typeof a, target = id) =>
      (await peer.servers.loadChannel(room, ch)).messages.find(m => m.id === target)
    await pump(clock, async () => (await read(a))?.emb?.length === 3, 'moderator sees cards')
    const first = removalKey((await read(a))!, 0)!
    const second = removalKey((await read(b))!, 1)!
    expect(first).not.toBe(second)

    const other = await a.servers.messages.send(room, { ch, body: 'Owner post', emb })
    await pump(clock, async () => !!(await read(b, other)), 'member sees owner post')
    const failure = (p: Promise<string>) =>
      p.then(
        () => null,
        (e: Error) => e.message
      )
    expect(await failure(b.servers.messages.removeEmbed(room, other, first))).toBe(
      "You can't delete this message"
    )
    expect((await read(a, other))?.emb).toEqual(emb)

    const edited = (await read(b))?.edited
    await a.servers.messages.removeEmbed(room, id, first)
    await pump(
      clock,
      async () => (await read(b))?.emb?.length === 2,
      'author sees moderator removal'
    )
    expect((await read(b))?.edited).toBe(edited)
    expect((await read(b))?.emb).toEqual([same, last])
    expect(await failure(b.servers.messages.removeEmbed(room, id, first))).toBe('Embed not found')
    await b.servers.messages.removeEmbed(room, id, second)
    await pump(clock, async () => (await read(a))?.emb?.length === 1, 'both copies removed')
    expect((await read(a))?.emb).toEqual([last])
    await b.servers.messages.edit(room, id, 'Edited text')
    await pump(clock, async () => (await read(a))?.body === 'Edited text', 'author edit received')
    expect((await read(a))?.emb).toEqual([last])

    stopMember(a)
    const opened = await restart(hub, a, clock)
    expect((await read(opened))?.emb).toEqual([last])
  })
})
