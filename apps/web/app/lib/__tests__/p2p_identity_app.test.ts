import { createStore } from 'zustand'
import { publishViews, readerViews } from '../p2p/app/reader'
import { readerPages, serveReaderPage } from '../p2p/app/reader_pages'
import { initialPeerState } from '../p2p/app/store'
import { peerStorage } from '../client/keys'
import type { IdentityOptions } from '../p2p/identity_scope'
import { expect, test } from 'bun:test'
import { client } from '../client/client'
import { createP2pApp, type P2pApp } from '../p2p/app/runtime'
import { endpointsFrom, readLocal, writeLocal } from '../instances'
import { dumpBytes, parseDump, summarize } from '../p2p/transfer'
import { P2pStore, removeP2pDb } from '../p2p/db'
import { webLeaderDeps, type ChannelLike, type LeaderDeps } from '../p2p/leader'
import { drain, memoryStorage } from './fixtures'
import { bus, FakeLocks, Hub, makeNode, SlowLink, waitFor } from './p2p_net'
import { testAccount } from './test_account'

test('the main identity reads historical storage and a sibling writes its own settings', async () => {
  const user = 'sam'
  memoryStorage.setItem('rchat_p2p:sam@8.8.8.8', '{"v":1,"on":true}')
  const account = testAccount(user, 'https://8.8.8.8')
  const main = createP2pApp(account, 'main')
  const sibling = createP2pApp(account, 'work')
  const scoped = (key: string) => account.conn.scoped(key)
  const previousWindow = Object.getOwnPropertyDescriptor(globalThis, 'window')
  const session = new Map<string, string>([[scoped('rchat_p2p_home'), user]])
  Object.defineProperty(globalThis, 'window', {
    configurable: true,
    value: {
      sessionStorage: {
        getItem: (key: string) => session.get(key) ?? null,
        setItem: (key: string, value: string) => session.set(key, value),
        removeItem: (key: string) => session.delete(key),
      },
    },
  })
  try {
    expect(main.dbFor(user)).toBe('rchat-p2p:8.8.8.8:sam')
    expect(sibling.dbFor(user)).toBe('rchat-p2p:https://8.8.8.8:sam~work')
    // Set the signed-in views without booting a node for the already-enabled main identity.
    for (const app of [main, sibling]) app.useP2p.setState({ account: user })
    memoryStorage.setItem(scoped('rchat_p2p:sam'), '{"v":1,"on":true}')
    memoryStorage.setItem(scoped('rchat_p2p_imports:sam'), '{"v":1,"ids":["old-transfer"]}')
    memoryStorage.setItem(scoped('rchat_p2p_auto:sam'), '{"v":1,"dm":0}')
    memoryStorage.setItem(scoped('rchat_p2p_layout:sam'), '{"v":2,"servers":["existing"]}')

    expect(main.p2p.hasData(user)).toBe(true)
    expect(sibling.p2p.hasData(user)).toBe(false)
    expect(main.readHome(user)).toBe(true)
    expect(sibling.readHome(user)).toBe(false)
    sibling.writeHome(user)
    main.writeHome(null)
    expect(sibling.readHome(user)).toBe(true)
    expect(session.has(scoped('rchat_p2p_home'))).toBe(false)

    sibling.writeOn(user, true)
    main.writeOn(user, false)
    expect(sibling.p2p.hasData(user)).toBe(true)
    expect(memoryStorage.getItem(scoped('rchat_p2p:sam'))).toBeNull()
    sibling.rememberImport(user, 'work-transfer')
    expect(main.readImports(user)).toEqual(['old-transfer'])
    expect(sibling.readImports(user)).toEqual(['work-transfer'])

    const nonzero = sibling.autoChoices().dm.find(size => size > 0)!
    sibling.p2pFiles.writeAuto({ dm: nonzero })
    expect(main.p2pFiles.readAuto().dm).toBe(0)
    expect(sibling.p2pFiles.readAuto().dm).toBe(nonzero)
    sibling.p2pRail.apply(['work-room'])
    for (const app of [main, sibling]) app.p2pRail.reload()
    expect(main.useP2p.getState().layout.servers).toEqual(['existing'])
    expect(sibling.useP2p.getState().layout.servers).toEqual(['work-room'])
  } finally {
    if (previousWindow) Object.defineProperty(globalThis, 'window', previousWindow)
    else Reflect.deleteProperty(globalThis, 'window')
    await main.dispose()
    await sibling.dispose()
    for (let i = memoryStorage.length - 1; i >= 0; i--) {
      const key = memoryStorage.key(i)
      if (key?.includes('@8.8.8.8')) memoryStorage.removeItem(key)
    }
  }
})

test('removing a sibling preserves the historical main identity across sign-in', async () => {
  const user = 'sam'
  memoryStorage.setItem('rchat_p2p:sam@8.8.4.4', '{"v":1,"on":true}')
  const account = testAccount(user, 'https://8.8.4.4')
  account.discovery.done()
  const hub = new Hub()
  const historicalDb = 'rchat-p2p:8.8.4.4:sam'
  const seed = await makeNode(hub, 'Before upgrade', { db: historicalDb, host: account.conn.host })
  const original = seed.node.ik
  seed.node.stop()
  seed.store.close()
  const options = {
    transport: () => hub.transport(),
    leaderDeps: () => ({ ...webLeaderDeps(), locks: null, channel: () => null }),
  }
  const main = createP2pApp(account, 'main', options)
  const sibling = createP2pApp(account, 'work', options)
  try {
    memoryStorage.setItem(account.conn.scoped('rchat_p2p:sam'), '{"v":1,"on":true}')
    await main.p2pAccount(user)
    await sibling.p2pAccount(user)
    await sibling.p2p.enable('Work')
    await waitFor(
      () => main.node?.status === 'online' && sibling.node?.status === 'online',
      'both identities'
    )
    expect(main.node!.ik).toBe(original)
    expect(sibling.node!.ik).not.toBe(original)
    expect(await sibling.p2p.removeData()).toBe(true)
    expect(sibling.p2p.hasData(user)).toBe(false)
    expect(main.p2p.hasData(user)).toBe(true)
    expect(hub.online(main.node!.peerId)).toBe(true)

    main.p2pDm.setDraft('room', 'unfinished')
    const peer = main.node!.peerId
    main.park()
    expect(main.node).toBeNull()
    expect(hub.online(peer)).toBe(false)
    await main.p2pAccount(user)
    await waitFor(() => main.node?.status === 'online', 'main identity to resume')
    expect(main.useP2p.getState().drafts).toEqual({ room: 'unfinished' })
    await main.p2pAccount(null)
    expect(main.useP2p.getState().drafts).toEqual({})
    await main.p2pAccount(user)
    await waitFor(() => main.node?.status === 'online', 'main identity to reopen')
    expect(main.node!.ik).toBe(original)
    expect(main.useP2p.getState().name).toBe('Before upgrade')
  } finally {
    await main.dispose()
    await sibling.dispose()
    memoryStorage.removeItem(account.conn.scoped('rchat_p2p:sam'))
    memoryStorage.removeItem(account.conn.scoped('rchat_p2p:sam~work'))
    await Promise.all([removeP2pDb(historicalDb), removeP2pDb(sibling.dbFor(user))])
  }
}, 60_000)

test('two factories exchange a DM and disposing the sender releases only its resources', async () => {
  const alice = testAccount('alice', 'https://identity-chat.test')
  const bob = testAccount('bob', alice.conn.origin)
  alice.discovery.done()
  bob.discovery.done()
  const hub = new Hub()
  const held = new Set<string>()
  const channels = new Set<string>()
  const leaderDeps = (): LeaderDeps => ({
    ...webLeaderDeps(),
    locks: {
      async request(name, _opts, callback) {
        if (held.has(name)) throw new Error('unexpected lock contention: ' + name)
        held.add(name)
        try {
          return await callback({ name })
        } finally {
          held.delete(name)
        }
      },
    },
    channel(name) {
      channels.add(name)
      return { onmessage: null, postMessage() {}, close: () => void channels.delete(name) }
    },
  })
  const options = { transport: () => hub.transport(), leaderDeps }
  const a = createP2pApp(alice, 'main', options)
  const b = createP2pApp(bob, 'work', options)
  const aDb = a.dbFor('alice')
  const bDb = b.dbFor('bob')
  const shown = client.shown
  let senderDisposed = false
  try {
    client.shown = () => bob
    await a.p2pAccount('alice')
    await a.p2p.enable('Alice')
    client.shown = () => alice
    await b.p2pAccount('bob')
    await b.p2p.enable('Bob')
    await waitFor(
      () => a.node?.status === 'online' && b.node?.status === 'online',
      'both listeners'
    )
    const sender = a.node!
    const recipient = b.node!
    expect(sender.ik).not.toBe(recipient.ik)
    expect(a.callRtc).not.toBe(b.callRtc)
    expect([...held].sort()).toEqual([aDb, bDb].sort())
    for (const db of [aDb, bDb]) {
      expect(channels.has(db + ':leader')).toBe(true)
      expect(channels.has(db + ':data')).toBe(true)
    }

    alice.relays.consent = async () => 'alice-relay'
    bob.relays.consent = async () => 'bob-relay'
    client.shown = () => bob
    expect(await a.servers!.voice.consent(['relay.test'], recipient.ik)).toBe('alice-relay')
    client.shown = () => alice
    expect(await b.servers!.voice.consent(['relay.test'], sender.ik)).toBe('bob-relay')

    expect((await a.p2p.addContact(await recipient.myCard()))?.ok).toBe(true)
    await waitFor(() => recipient.contact(sender.ik)?.state === 'incoming', 'contact request')
    await b.p2p.accept(sender.ik)
    await waitFor(() => sender.presence(recipient.ik) === 'online', 'mutual contact')
    await a.p2pDm.openDm(recipient.ik)
    await b.p2pDm.openDm(sender.ik)
    const room = a.useP2p.getState().chat!.room
    b.p2pDm.setDraft(room, 'private draft')
    expect(a.useP2p.getState().drafts[room]).toBeUndefined()
    client.shown = () => bob
    expect(await a.p2pDm.send(room, 'hello from Alice')).toBe(true)
    await waitFor(
      () =>
        b.useP2p
          .getState()
          .chat?.messages.some(m => m.body === 'hello from Alice' && m.sender === sender.ik) ===
        true,
      'Bob to receive Alice’s signed message'
    )

    await a.dispose()
    senderDisposed = true
    await waitFor(() => !held.has(aDb), 'sender lock release')
    expect(a.node).toBeNull()
    expect(hub.online(sender.peerId)).toBe(false)
    expect(channels.has(aDb + ':leader')).toBe(false)
    expect(channels.has(aDb + ':data')).toBe(false)
    expect(held.has(bDb)).toBe(true)
    expect(channels.has(bDb + ':data')).toBe(true)
    expect(hub.online(recipient.peerId)).toBe(true)
    expect(b.useP2p.getState().drafts[room]).toBe('private draft')
    await b.p2p.setName('Still online')
    expect(recipient.view().name).toBe('Still online')
  } finally {
    client.shown = shown
    if (!senderDisposed) await a.dispose()
    await b.dispose()
    memoryStorage.removeItem(peerStorage(alice.conn, 'alice').scoped('rchat_p2p:alice'))
    memoryStorage.removeItem(peerStorage(bob.conn, 'bob', 'work').scoped('rchat_p2p:bob'))
    await Promise.all([removeP2pDb(aDb), removeP2pDb(bDb)])
  }
}, 60_000)

test('a retained identity cannot delete data after disposal or retargeting', async () => {
  const user = 'sam'
  const account = testAccount(user, 'https://identity-original.test')
  const app = createP2pApp(account, 'main')
  const original = app.dbFor(user)
  const originalKey = peerStorage(account.conn, user).scoped(app.p2pKey(user))
  const journal = peerStorage(account.conn, user).scoped(app.importsKey(user))
  app.rememberImport(user, 'original-import')
  await app.p2pAccount(user)
  app.writeOn(user, true)
  ;(await P2pStore.create(original)).close()
  account.conn.retarget(endpointsFrom('https://identity-replacement.test', null), null, false)
  const replacement = createP2pApp(account, 'main')
  const next = replacement.dbFor(user)
  try {
    ;(await P2pStore.create(next)).close()
    replacement.writeOn(user, true)
    expect(app.dbFor(user)).toBe(original)
    expect(app.readImports(user)).toEqual(['original-import'])
    expect(replacement.readImports(user)).toEqual([])
    expect(await app.p2p.removeData(user)).toBe(false)
    app.dispose()
    expect(await app.p2p.removeData(user)).toBe(false)
    expect(replacement.p2p.hasData(user)).toBe(true)
    replacement.dispose()
    expect(await replacement.p2p.removeData(user)).toBe(false)
    const databases = (await indexedDB.databases()).map(db => db.name)
    expect(databases).toContain(original)
    expect(databases).toContain(next)
    expect(memoryStorage.getItem(originalKey)).toBe('{"v":1,"on":true}')
  } finally {
    app.dispose()
    replacement.dispose()
    memoryStorage.removeItem(originalKey)
    memoryStorage.removeItem(journal)
    memoryStorage.removeItem(peerStorage(account.conn, user).scoped(app.p2pKey(user)))
    await Promise.all([removeP2pDb(original), removeP2pDb(next)])
  }
})

test('signout while opening the import database cancels the write and both journals stay untouched', async () => {
  const user = 'sam'
  const account = testAccount(user, 'https://import-original.test')
  const app = createP2pApp(account, 'work', {
    leaderDeps: () => ({ ...webLeaderDeps(), locks: null }),
  })
  await app.p2pAccount(user)
  const source = await makeNode(new Hub(), 'Exported identity')
  const db = app.dbFor(user)
  const journal = app.importsKey(user) + '~work'
  const originalKey = account.conn.scoped(journal)
  const dump = await parseDump(await dumpBytes(source.store.db))
  const opened = Promise.withResolvers<void>()
  const resume = Promise.withResolvers<void>()
  const open = P2pStore.create
  P2pStore.create = async name => {
    const store = await open(name)
    opened.resolve()
    await resume.promise
    return store
  }
  try {
    const pending = app.p2pTransfer.apply({
      dump,
      summary: summarize(dump),
      kind: 'new',
      destinationKey: null,
      already: false,
      files: null,
    })
    await opened.promise
    await app.p2pAccount(null)
    account.conn.retarget(endpointsFrom('https://import-replacement.test', null), null, false)
    resume.resolve()
    expect(await pending).toEqual({ ok: false, error: 'Cancelled' })
    expect(memoryStorage.getItem(originalKey)).toBeNull()
    expect(memoryStorage.getItem(account.conn.scoped(journal))).toBeNull()
    const stored = await open(db)
    try {
      expect(await stored.self()).toBeUndefined()
    } finally {
      stored.close()
    }
    expect(app.useP2p.getState().enabled).toBe(false)
  } finally {
    resume.resolve()
    P2pStore.create = open
    app.dispose()
    source.node.stop()
    source.store.close()
    await Promise.all([removeP2pDb(db), removeP2pDb(source.db)])
  }
})

test('a previous reader finishing startup leaves the new account’s older chat page open', async () => {
  const alice = 'reader-start-alice'
  const bob = 'reader-start-bob'
  const before = P2pStore.prototype.rooms
  const options: IdentityOptions = {}
  const owner = testAccount(alice)
  const nextOwner = testAccount(bob)
  const oldApp = createP2pApp(owner, 'main', options)
  const app = createP2pApp(nextOwner, 'main', options)
  const deps = options.leaderDeps
  const waiting = Promise.withResolvers<void>()
  const resume = Promise.withResolvers<void>()
  const refreshed = Promise.withResolvers<void>()
  const saved = [alice, bob].map(name => {
    const key = owner.conn.scoped(app.p2pKey(name))
    return { key, raw: readLocal(key), db: app.dbFor(name) }
  })
  const hub = new Hub()
  try {
    for (const name of [alice, bob]) {
      const seed = await makeNode(hub, name, { db: app.dbFor(name) })
      seed.node.stop()
      seed.store.close()
      ;(name === alice ? oldApp : app).writeOn(name, true)
    }
    options.leaderDeps = () => ({
      ...webLeaderDeps(),
      channel: () => null,
      locks: { request: async (_name, opts, cb) => (opts.ifAvailable ? cb(null) : undefined) },
    })
    P2pStore.prototype.rooms = async function () {
      const rows = await before.call(this)
      if (this.db.name === app.dbFor(alice)) {
        waiting.resolve()
        await resume.promise
      } else if (this.db.name === app.dbFor(bob)) refreshed.resolve()
      return rows
    }
    await oldApp.p2pAccount(alice)
    await waiting.promise
    oldApp.dispose()
    await app.p2pAccount(bob)
    await refreshed.promise
    await drain()
    const chat = {
      room: 'older-page',
      peer: 'friend',
      readSeq: 0,
      messages: [],
      more: true,
      newer: true,
      missed: [],
      loading: false,
    }
    app.useP2p.setState({ chat })
    resume.resolve()
    await drain()
    // Drain the same IndexedDB queue a misplaced loadChat would use.
    await app.reader!.store.rooms()
    await app.reader!.store.meta('missed:older-page')
    expect(app.useP2p.getState().chat).toBe(chat)
  } finally {
    resume.resolve()
    P2pStore.prototype.rooms = before
    options.leaderDeps = deps
    await app.p2pAccount(null)
    oldApp.dispose()
    app.dispose()
    for (const { key, raw, db } of saved) {
      writeLocal(key, raw)
      await removeP2pDb(db)
    }
  }
})

test('Bob invites two identities of Alice into one room and sends each a private DM', async () => {
  const alice = testAccount('alice2', 'https://identity-members.test')
  const bob = testAccount('bob', alice.conn.origin)
  alice.discovery.done()
  bob.discovery.done()
  const hub = new Hub()
  const options = {
    transport: () => hub.transport(),
    leaderDeps: () => ({ ...webLeaderDeps(), locks: null, channel: () => null }),
  }
  const main = createP2pApp(alice, 'main', options)
  const work = createP2pApp(alice, 'work', options)
  const sender = createP2pApp(bob, 'main', options)
  const slots = [
    [main, 'alice2'],
    [work, 'alice2'],
    [sender, 'bob'],
  ] as const
  try {
    for (const [app, username] of slots) {
      await app.p2pAccount(username)
      await app.p2p.enable(app === sender ? 'Bob' : app.localId)
    }
    await waitFor(
      () => slots.every(([app]) => app.node?.status === 'online'),
      'all three identities'
    )
    const room = await sender.servers!.create('Shared room')
    for (const app of [main, work]) {
      await sender.p2p.addContact(await app.node!.myCard())
      await waitFor(
        () => app.node!.contact(sender.node!.ik)?.state === 'incoming',
        'received request'
      )
      await app.p2p.accept(sender.node!.ik)
      await waitFor(() => sender.node!.presence(app.node!.ik) === 'online', 'mutual contact')
      await sender.servers!.codes.invite(room, app.node!.ik)
      await waitFor(() => app.servers!.codes.invites().length > 0, 'private invitation')
      await app.servers!.codes.acceptInvite(room)
      await waitFor(() => app.servers!.myMembership(room) === 'join', 'identity joined')
      await sender.p2pDm.openDm(app.node!.ik)
      const dm = sender.useP2p.getState().chat!.room
      expect(await sender.p2pDm.send(dm, `only for ${app.localId}`)).toBe(true)
      await app.p2pDm.openDm(sender.node!.ik)
      await waitFor(
        () =>
          !!app.useP2p.getState().chat?.messages.some(m => m.body === `only for ${app.localId}`),
        'private signed message'
      )
    }
    const members = sender.servers!.views.view(room)!.members.map(m => m.ik)
    expect(members).toContain(main.node!.ik)
    expect(members).toContain(work.node!.ik)
    expect(main.useP2p.getState().chat!.room).not.toBe(work.useP2p.getState().chat!.room)
    expect(main.useP2p.getState().chat!.messages.some(m => m.body === 'only for work')).toBe(false)
    expect(await work.p2p.removeData()).toBe(true)
    expect(main.servers!.myMembership(room)).toBe('join')
    expect(hub.online(main.node!.peerId)).toBe(true)
  } finally {
    for (const [app, user] of slots) {
      const db = app.dbFor(user)
      await app.dispose()
      memoryStorage.removeItem(
        peerStorage(app === sender ? bob.conn : alice.conn, user, app.localId).scoped(
          app.p2pKey(user)
        )
      )
      await removeP2pDb(db)
    }
  }
}, 60_000)

test('parking a managed identity keeps only its own drafts until signout', async () => {
  const user = 'sam'
  const owner = testAccount(user, 'https://draft-owner.test')
  const other = testAccount(user, 'https://draft-other.test')
  const db = owner.keys.db()!
  try {
    for (const a of [owner, other]) {
      a.identities.setAccount(user)
      a.identities.get()!.p2pDm.setDraft('same-room', a.conn.host)
    }
    const app = owner.identities.get()!
    app.writeOn(user, true)
    owner.identities.setRunning(new Set())
    expect(app.useP2p.getState().account).toBeNull()
    expect(app.useP2p.getState().drafts).toEqual({ 'same-room': owner.conn.host })
    owner.identities.setRunning(new Set(['main']))
    expect(app.useP2p.getState()).toMatchObject({
      enabled: true,
      account: user,
      drafts: { 'same-room': owner.conn.host },
    })
    // Sign out while a resumed database open is still in flight.
    owner.identities.setRunning(new Set())
    owner.store.getState().logout()
    await drain()
    expect(app.node).toBeNull()
    expect(app.useP2p.getState().drafts).toEqual({})
    await app.p2pAccount(user)
    expect(app.useP2p.getState().account).toBeNull()
    expect(other.identities.get()!.useP2p.getState().drafts).toEqual({
      'same-room': other.conn.host,
    })
  } finally {
    memoryStorage.removeItem(peerStorage(owner.conn, user).scoped('rchat_p2p:sam'))
    await removeP2pDb(db)
  }
})

const quiet = () => ({ ...webLeaderDeps(), locks: null, channel: () => null })

// `owner` makes a server and lets `app`'s identity in through a contact invite. Both sides have
// it joined (an invited member is listed too) and the identity is linked to the owner there.
async function shareRoom(owner: P2pApp, app: P2pApp) {
  const room = await owner.servers!.create('Shared room')
  await owner.p2p.addContact(await app.node!.myCard())
  await waitFor(() => app.node!.contact(owner.node!.ik)?.state === 'incoming', 'received request')
  await app.p2p.accept(owner.node!.ik)
  await waitFor(() => owner.node!.presence(app.node!.ik) === 'online', 'mutual contact')
  await owner.servers!.codes.invite(room, app.node!.ik)
  await waitFor(() => app.servers!.codes.invites().length > 0, 'private invitation')
  await app.servers!.codes.acceptInvite(room)
  const ik = app.node!.ik
  await waitFor(
    () =>
      owner.servers!.views.view(room)?.members.some(m => m.ik === ik && m.m === 'join') === true &&
      app.servers!.myMembership(room) === 'join' &&
      app.servers!.views.online(room),
    'the identity joined on both sides'
  )
  return room
}

const gone = (owner: P2pApp, room: string, ik: string) =>
  owner.servers!.views.view(room)?.members.find(m => m.ik === ik)?.m === undefined

test('a parked identity keeps its data until it runs here, then leaves its servers', async () => {
  const user = 'retire-parked'
  const alice = testAccount(user, 'https://identity-retire.test')
  const bob = testAccount('retire-owner', alice.conn.origin)
  alice.discovery.done()
  bob.discovery.done()
  const hub = new Hub()
  const options = { transport: () => hub.transport(), leaderDeps: quiet }
  const app = createP2pApp(alice, 'main', options)
  const owner = createP2pApp(bob, 'main', options)
  const dbs = [app.dbFor(user), owner.dbFor('retire-owner')]
  try {
    await app.p2pAccount(user)
    await app.p2p.enable('Alice')
    await owner.p2pAccount('retire-owner')
    await owner.p2p.enable('Bob')
    await waitFor(
      () => app.node?.status === 'online' && owner.node?.status === 'online',
      'both identities'
    )
    const room = await shareRoom(owner, app)
    const ik = app.node!.ik
    app.park()
    expect(app.servers).toBeNull()
    expect(await app.p2p.retire(user)).toBe(false)
    expect(app.p2p.hasData(user)).toBe(true)
    expect((await indexedDB.databases()).map(db => db.name)).toContain(dbs[0])
    expect(gone(owner, room, ik)).toBe(false)

    expect(await app.p2p.runHere(user)).toBe(true)
    expect(app.servers!.views.online(room)).toBe(true)
    expect(await app.p2p.retire(user)).toBe(true)
    expect(app.p2p.hasData(user)).toBe(false)
    expect((await indexedDB.databases()).map(db => db.name)).not.toContain(dbs[0])
    await waitFor(() => gone(owner, room, ik), 'the owner sees the identity leave')
  } finally {
    await app.dispose()
    await owner.dispose()
    memoryStorage.removeItem(peerStorage(alice.conn, user).scoped(app.p2pKey(user)))
    memoryStorage.removeItem(
      peerStorage(bob.conn, 'retire-owner').scoped(owner.p2pKey('retire-owner'))
    )
    await Promise.all(dbs.map(db => removeP2pDb(db)))
  }
}, 60_000)

test('a parked identity that runs here waits for its server to link, however late', async () => {
  const user = 'retire-late'
  const alice = testAccount(user, 'https://identity-retire-late.test')
  const bob = testAccount('retire-late-owner', alice.conn.origin)
  alice.discovery.done()
  bob.discovery.done()
  const hub = new Hub()
  const link = new SlowLink(() => hub.transport())
  const app = createP2pApp(alice, 'main', { transport: () => link.transport(), leaderDeps: quiet })
  const owner = createP2pApp(bob, 'main', { transport: () => hub.transport(), leaderDeps: quiet })
  const dbs = [app.dbFor(user), owner.dbFor('retire-late-owner')]
  try {
    await app.p2pAccount(user)
    await app.p2p.enable('Alice')
    await owner.p2pAccount('retire-late-owner')
    await owner.p2p.enable('Bob')
    await waitFor(
      () => app.node?.status === 'online' && owner.node?.status === 'online',
      'both identities'
    )
    const room = await shareRoom(owner, app)
    app.park()
    link.held = true
    const here = app.p2p.runHere(user)
    await waitFor(() => app.node?.status === 'online' && link.pending > 0, 'the identity dials out')
    expect(app.servers!.views.online(room)).toBe(false)
    link.release()
    expect(await here).toBe(true)
    expect(app.servers!.views.online(room)).toBe(true)
  } finally {
    await app.dispose()
    await owner.dispose()
    memoryStorage.removeItem(peerStorage(alice.conn, user).scoped(app.p2pKey(user)))
    memoryStorage.removeItem(
      peerStorage(bob.conn, 'retire-late-owner').scoped(owner.p2pKey('retire-late-owner'))
    )
    await Promise.all(dbs.map(db => removeP2pDb(db)))
  }
}, 60_000)

test('over a slow link a removed identity keeps its data until the owner has its leave', async () => {
  const user = 'retire-slow'
  const alice = testAccount(user, 'https://identity-retire-slow.test')
  const bob = testAccount('retire-slow-owner', alice.conn.origin)
  alice.discovery.done()
  bob.discovery.done()
  const hub = new Hub()
  const link = new SlowLink(() => hub.transport())
  const app = createP2pApp(alice, 'main', { transport: () => link.transport(), leaderDeps: quiet })
  const owner = createP2pApp(bob, 'main', { transport: () => hub.transport(), leaderDeps: quiet })
  const dbs = [app.dbFor(user), owner.dbFor('retire-slow-owner')]
  try {
    await app.p2pAccount(user)
    await app.p2p.enable('Alice')
    await owner.p2pAccount('retire-slow-owner')
    await owner.p2p.enable('Bob')
    await waitFor(
      () => app.node?.status === 'online' && owner.node?.status === 'online',
      'both identities'
    )
    const room = await shareRoom(owner, app)
    const ik = app.node!.ik
    link.held = true
    const retiring = app.p2p.retire(user)
    await waitFor(
      () => app.servers?.myMembership(room) === 'leave' && link.pending > 0,
      'the leave waits on the link'
    )
    expect(app.p2p.hasData(user)).toBe(true)
    expect(gone(owner, room, ik)).toBe(false)
    link.release()
    expect(await retiring).toBe(true)
    expect(gone(owner, room, ik)).toBe(true)
    expect(app.p2p.hasData(user)).toBe(false)
  } finally {
    await app.dispose()
    await owner.dispose()
    memoryStorage.removeItem(peerStorage(alice.conn, user).scoped(app.p2pKey(user)))
    memoryStorage.removeItem(
      peerStorage(bob.conn, 'retire-slow-owner').scoped(owner.p2pKey('retire-slow-owner'))
    )
    await Promise.all(dbs.map(db => removeP2pDb(db)))
  }
}, 60_000)

test('a reader drops malformed patches, foreign identities and retired holders', () => {
  const store = createStore(initialPeerState)
  const views = readerViews(store, 'me')
  const fields = {
    name: 'Alice',
    contacts: [],
    pic: null,
    replyPreference: null,
    presence: {},
    quantum: {},
  }
  const room = {
    id: 'dm',
    peer: 'peer',
    seq: 1,
    unread: 1,
    pings: 0,
    lastTs: 1,
    count: 1,
    bytes: 1,
    full: false,
    fullWhy: undefined,
    peerFull: false,
    gap: false,
  }
  const first = {
    me: 'me',
    stream: 'first',
    full: true,
    fields,
    rooms: [['dm', room]],
    servers: [],
  }
  expect(views.receive({ ...first, me: 'other' })).toBe(false)
  expect(views.receive({ ...first, full: false })).toBe(false)
  expect(views.live).toBe(false)
  expect(views.receive(first)).toBe(true)
  expect(store.getState().rooms.dm).toEqual(room)
  const patch = {
    me: 'me',
    stream: 'first',
    full: false,
    fields: { name: 'Bob', drafts: { theirs: 'private' } },
  }
  expect(views.receive({ ...patch, rooms: [['other', room]] })).toBe(false)
  expect(views.receive({ ...patch, rooms: [null] })).toBe(false)
  expect(views.receive({ ...patch, fields: { contacts: 'bad' } })).toBe(false)
  expect(store.getState().name).toBe('Alice')
  expect(views.receive({ ...patch, rooms: [['dm', null]] })).toBe(true)
  expect(store.getState().rooms).toEqual({})
  expect(store.getState().name).toBe('Bob')
  expect(store.getState().drafts).toEqual({})
  expect(views.receive({ ...first, stream: 'second', fields: { ...fields, name: 'Eve' } })).toBe(
    true
  )
  expect(views.receive(first)).toBe(false)
  expect(views.receive(patch)).toBe(false)
  expect(store.getState().name).toBe('Eve')
})

test('a missed view patch asks for a snapshot and ignores old, duplicate and out-of-order updates', () => {
  const holder = createStore(initialPeerState)
  const follower = createStore(initialPeerState)
  const sent: unknown[] = []
  const requests: unknown[] = []
  const channel: ChannelLike = {
    onmessage: null,
    close() {},
    postMessage: m => requests.push(m),
  }
  const views = readerViews(follower, 'me', channel)
  const publisher = publishViews(
    holder,
    {
      ...channel,
      postMessage: m => {
        if (m && typeof m === 'object' && 'view' in m) sent.push(structuredClone(m.view))
      },
    },
    'me'
  )
  try {
    holder.setState({ me: 'me', countsLoaded: {}, name: 'Alice' })
    publisher.request()
    expect(views.receive(sent[0])).toBe(true)
    holder.setState({ name: 'Bob' })
    holder.setState({ presence: {} })
    expect(views.receive(sent[2])).toBe(false)
    expect(views.receive(sent[2])).toBe(false)
    expect(views.receive(sent[1])).toBe(false)
    expect(requests).toEqual([{ ask: 'view', me: 'me' }])
    expect(follower.getState().name).toBe('Alice')
    publisher.request()
    expect(views.receive(sent[3])).toBe(true)
    expect(views.receive(sent[0])).toBe(false)
    expect(views.receive(sent[2])).toBe(false)
    expect(follower.getState().name).toBe('Bob')
    holder.setState({ name: 'Carol' })
    expect(views.receive(sent[4])).toBe(true)
    expect(follower.getState().name).toBe('Carol')
  } finally {
    publisher.stop()
  }
})

test('reader pages ignore other holders, stop on handoff and refuse invalid or unbounded queries', async () => {
  const sent: unknown[] = []
  const channel: ChannelLike = { onmessage: null, close() {}, postMessage: m => sent.push(m) }
  let visible = true
  const pages = readerPages('me', channel, () => visible)
  const query = { kind: 'chat' as const, room: 'dm' }
  expect(pages.read(query)).toBeUndefined()
  pages.follow('first')
  const reading = pages.read(query)
  const req = sent[0] as { id: string }
  const page = { messages: [], more: false }
  const reply = { me: 'me', stream: 'first', id: req.id, page }
  pages.receive({ ...reply, me: 'them' })
  pages.receive({ ...reply, stream: 'other' })
  pages.receive({ ...reply, page: { messages: [{}], more: true } })
  pages.follow('second')
  pages.receive(reply)
  expect(await reading).toBeNull()
  let calls = 0
  const serve = (request: unknown, current = () => true) =>
    serveReaderPage(
      request,
      'me',
      'first',
      channel,
      async () => {
        calls++
        return page
      },
      current
    )
  await serve({ ...req, query: { ...query, opts: { limit: 1e9 } } })
  await serve({ ...req, query: { ...query, room: 1 } })
  await serve({ ...req, query: { ...query, kind: 'thread' } })
  await serve({ ...req, stream: 'other' })
  await serve({ ...req, me: 'them' })
  expect(calls).toBe(0)
  let live = true
  const pending = serve(req, () => live)
  live = false
  await pending
  expect(calls).toBe(1)
  expect(sent).toHaveLength(1)
  await serve(req)
  expect(sent[1]).toEqual({ page: reply })
  const room = { ...query, room: 'server', ch: 'text' }
  const loading = pages.read(room)
  visible = false
  pages.receive({ ...reply, stream: 'second', id: (sent[2] as { id: string }).id })
  expect(await loading).toBeNull()
  expect(await pages.read(room)).toBeNull()
  expect(sent).toHaveLength(3)
  channel.postMessage = () => {
    throw new Error('closed')
  }
  expect(await pages.read(query)).toBeUndefined()
})

test('a reader loads its own conversation, pins and channel from the holder without reading its database', async () => {
  const user = 'mirror-chat'
  const other = 'mirror-bob'
  const origin = 'https://identity-mirror-chat.test'
  const first = testAccount(user, origin)
  const second = testAccount(user, origin)
  const bob = testAccount(other, origin)
  for (const account of [first, second, bob]) account.discovery.done()
  const hub = new Hub()
  const locks = new FakeLocks()
  const buses = new Map<string, () => ChannelLike>()
  const channel = (name: string) => {
    if (!buses.has(name)) buses.set(name, bus())
    return buses.get(name)!()
  }
  const tabs = {
    transport: () => hub.transport(),
    leaderDeps: () => ({ ...webLeaderDeps(), locks, channel }),
  }
  const one = createP2pApp(first, 'main', tabs)
  const two = createP2pApp(second, 'main', tabs)
  const sender = createP2pApp(bob, 'main', { transport: tabs.transport, leaderDeps: quiet })
  const dbs = [one.dbFor(user), sender.dbFor(other)]
  try {
    await one.p2pAccount(user)
    await one.p2p.enable('Alice')
    await sender.p2pAccount(other)
    await sender.p2p.enable('Bob')
    await waitFor(() => one.node?.status === 'online' && sender.node?.status === 'online', 'online')
    const server = await shareRoom(sender, one)
    const ch = sender.servers!.views.view(server)!.channels.find(c => c.kind === 'text')!.id
    await sender.p2pDm.openDm(one.node!.ik)
    const dm = sender.useP2p.getState().chat!.room
    const id = await sender.p2pDm.post(dm, 'First message')
    await waitFor(() => !!one.useP2p.getState().rooms[dm]?.count, 'first message')
    await two.p2pAccount(user)
    const view = two.useP2p.getState
    await waitFor(() => !!view().countsLoaded && !!view().servers[server], 'reader snapshot')
    expect(two.reader?.pages?.active).toBe(true)
    const store = two.reader!.store
    const db = store.db
    let reads = 0
    Object.defineProperty(store, 'db', {
      configurable: true,
      get() {
        reads++
        return db
      },
    })
    try {
      await two.p2pDm.openDm(sender.node!.ik)
      expect(view().chat?.messages.map(m => m.body)).toContain('First message')
      expect(one.useP2p.getState().chat).toBeNull()
      // A slow read can finish after the page for a newer revision.
      const data = one.data!
      const post = data.postMessage
      let delayed: unknown
      data.postMessage = m => {
        if (!delayed && m && typeof m === 'object' && 'page' in m) delayed = structuredClone(m)
        else post(m)
      }
      const loading = two.loadChat(dm, sender.node!.ik, true)
      await waitFor(() => !!delayed, 'held page')
      data.postMessage = post
      await sender.p2pDm.post(dm, 'Fresh page')
      await waitFor(() => !!view().chat?.messages.some(m => m.body === 'Fresh page'), 'new page')
      post(delayed)
      await loading
      expect(view().chat?.messages.some(m => m.body === 'Fresh page')).toBe(true)
      await two.p2pDm.openPins()
      await sender.p2pDm.pin(id, true, true)
      await sender.p2pDm.post(dm, 'Second message')
      await waitFor(
        () => !!view().chat?.messages.some(m => m.body === 'Second message'),
        'DM patch'
      )
      await waitFor(() => !!view().pins?.list?.some(m => m.id === id), 'pins patch')
      await two.p2pThread.open(id)
      expect(view().thread?.head?.body).toBe('First message')
      await sender.p2pDm.post(dm + '#' + id, 'Reply')
      await waitFor(() => !!view().thread?.messages.some(m => m.body === 'Reply'), 'thread patch')
      expect(await two.p2pServer.open(server, ch)).toBe(true)
      await sender.p2pDm.post(server + '/' + ch, 'In the channel')
      await waitFor(
        () => !!view().chat?.messages.some(m => m.body === 'In the channel'),
        'channel patch'
      )
      expect(view().chat?.messages.some(m => m.id === id)).toBe(false)
      expect(reads).toBe(0)
    } finally {
      Object.defineProperty(store, 'db', { value: db, configurable: true })
    }
    expect(await two.p2p.runHere(user)).toBe(true)
    await waitFor(() => one.useP2p.getState().reader, 'handed over')
    expect(two.node).not.toBeNull()
    await one.p2pDm.openDm(sender.node!.ik)
    expect(one.useP2p.getState().chat?.messages.some(m => m.body === 'Second message')).toBe(true)
  } finally {
    await two.dispose()
    await one.dispose()
    await sender.dispose()
    memoryStorage.removeItem(peerStorage(first.conn, user).scoped(one.p2pKey(user)))
    memoryStorage.removeItem(peerStorage(bob.conn, other).scoped(sender.p2pKey(other)))
    await Promise.all(dbs.map(db => removeP2pDb(db)))
  }
}, 60_000)

test('reader tabs mirror live profile changes without fetching contacts or changing local drafts', async () => {
  const user = 'mirror-tabs'
  const origin = 'https://identity-mirror-tabs.test'
  const first = testAccount(user, origin)
  const second = testAccount(user, origin)
  for (const a of [first, second]) a.discovery.done()
  const hub = new Hub()
  const locks = new FakeLocks()
  const buses = new Map<string, () => ChannelLike>()
  const channel = (name: string) => {
    if (!buses.has(name)) buses.set(name, bus())
    return buses.get(name)!()
  }
  const tabs = {
    transport: () => hub.transport(),
    leaderDeps: () => ({ ...webLeaderDeps(), locks, channel }),
  }
  const one = createP2pApp(first, 'main', tabs)
  const two = createP2pApp(second, 'main', tabs)
  const db = one.dbFor(user)
  try {
    await one.p2pAccount(user)
    await one.p2p.enable('Alice')
    await waitFor(() => one.node?.status === 'online', 'leader')
    one.p2pDm.setDraft('leader', 'private')
    await two.p2pAccount(user)
    await waitFor(() => !!two.useP2p.getState().countsLoaded, 'reader')
    const me = one.node!.ik
    expect(two.useP2p.getState().me).toBe(me)
    expect(two.useP2p.getState().reader).toBe(true)
    expect(two.useP2p.getState().drafts).toEqual({})
    two.p2pDm.setDraft('reader', 'keep')
    const store = two.reader!.store
    let reads = 0
    const original = store.contacts.bind(store)
    store.contacts = async () => {
      reads++
      return original()
    }
    await one.p2p.setName('Renamed')
    await waitFor(() => two.useP2p.getState().name === 'Renamed', 'profile patch', 3000)
    expect(reads).toBe(0)
    expect(two.useP2p.getState().drafts).toEqual({ reader: 'keep' })
    expect(await two.p2p.runHere(user)).toBe(true)
    await waitFor(() => one.useP2p.getState().reader, 'former leader reads')
    expect(two.node?.ik).toBe(me)
    await two.p2p.setName('Changed again')
    await waitFor(() => one.useP2p.getState().name === 'Changed again', 'new leader patch', 3000)
    expect(one.useP2p.getState().drafts).toEqual({ leader: 'private' })
  } finally {
    await two.dispose()
    await one.dispose()
    memoryStorage.removeItem(peerStorage(first.conn, user).scoped(one.p2pKey(user)))
    await removeP2pDb(db)
  }
}, 60_000)

test('an identity another tab runs moves here to leave its servers, and stays deleted in both tabs', async () => {
  const user = 'retire-tabs'
  const origin = 'https://identity-retire-tabs.test'
  const first = testAccount(user, origin)
  const second = testAccount(user, origin)
  const bob = testAccount('retire-tabs-owner', origin)
  for (const a of [first, second, bob]) a.discovery.done()
  const hub = new Hub()
  const locks = new FakeLocks()
  const buses = new Map<string, () => ChannelLike>()
  const channel = (name: string) => {
    if (!buses.has(name)) buses.set(name, bus())
    return buses.get(name)!()
  }
  const tabs = {
    transport: () => hub.transport(),
    leaderDeps: () => ({ ...webLeaderDeps(), locks, channel }),
  }
  const one = createP2pApp(first, 'main', tabs)
  const two = createP2pApp(second, 'main', tabs)
  const owner = createP2pApp(bob, 'main', { transport: () => hub.transport(), leaderDeps: quiet })
  const dbs = [one.dbFor(user), owner.dbFor('retire-tabs-owner')]
  try {
    await one.p2pAccount(user)
    await one.p2p.enable('Alice')
    await owner.p2pAccount('retire-tabs-owner')
    await owner.p2p.enable('Bob')
    await waitFor(
      () => one.node?.status === 'online' && owner.node?.status === 'online',
      'both identities'
    )
    const room = await shareRoom(owner, one)
    const ik = one.node!.ik
    await two.p2pAccount(user)
    await waitFor(() => two.useP2p.getState().elsewhere, 'the second tab to follow')
    expect(await two.p2p.retire(user)).toBe(false)
    expect(two.p2p.hasData(user)).toBe(true)
    expect(one.node?.status).toBe('online')

    expect(await two.p2p.runHere(user)).toBe(true)
    expect(one.node).toBeNull()
    expect(two.node!.ik).toBe(ik)
    expect(await two.p2p.retire(user)).toBe(true)
    expect(two.p2p.hasData(user)).toBe(false)
    await waitFor(() => gone(owner, room, ik), 'the owner sees the identity leave')

    // The first tab gets the lock back and finds nothing to run: no new database or identity.
    await waitFor(() => one.leader === null, 'the first tab to stop waiting for P2P')
    expect(one.node).toBeNull()
    expect(one.p2p.hasData(user)).toBe(false)
    expect(one.useP2p.getState().enabled).toBe(false)
    expect((await indexedDB.databases()).map(db => db.name)).not.toContain(dbs[0])
    await one.p2pAccount(user)
    expect(one.leader).toBeNull()
    expect((await indexedDB.databases()).map(db => db.name)).not.toContain(dbs[0])
  } finally {
    await two.dispose()
    await one.dispose()
    await owner.dispose()
    memoryStorage.removeItem(peerStorage(first.conn, user).scoped(one.p2pKey(user)))
    memoryStorage.removeItem(
      peerStorage(bob.conn, 'retire-tabs-owner').scoped(owner.p2pKey('retire-tabs-owner'))
    )
    await Promise.all(dbs.map(db => removeP2pDb(db)))
  }
}, 60_000)

test('a tab that asked for an identity while another ran one makes none once that one is deleted', async () => {
  const user = 'enable-elsewhere'
  const origin = 'https://identity-enable-elsewhere.test'
  const first = testAccount(user, origin)
  const second = testAccount(user, origin)
  for (const a of [first, second]) a.discovery.done()
  const hub = new Hub()
  const locks = new FakeLocks()
  const buses = new Map<string, () => ChannelLike>()
  const channel = (name: string) => {
    if (!buses.has(name)) buses.set(name, bus())
    return buses.get(name)!()
  }
  const tabs = {
    transport: () => hub.transport(),
    leaderDeps: () => ({ ...webLeaderDeps(), locks, channel }),
  }
  const one = createP2pApp(first, 'main', tabs)
  const two = createP2pApp(second, 'main', tabs)
  const db = one.dbFor(user)
  try {
    await two.p2pAccount(user)
    await one.p2pAccount(user)
    await one.p2p.enable('Alice')
    await waitFor(() => one.node?.status === 'online', 'the first tab runs the identity')
    await two.p2p.enable('Bee')
    await waitFor(() => two.useP2p.getState().elsewhere, 'the second tab to follow')
    expect(await one.p2p.removeData(user)).toBe(true)
    await waitFor(() => two.leader === null, 'the second tab to stop waiting for P2P')
    expect(two.node).toBeNull()
    expect(two.p2p.hasData(user)).toBe(false)
    expect((await indexedDB.databases()).map(d => d.name)).not.toContain(db)
  } finally {
    await two.dispose()
    await one.dispose()
    memoryStorage.removeItem(peerStorage(first.conn, user).scoped(one.p2pKey(user)))
    await removeP2pDb(db)
  }
}, 60_000)

test('a held identity is not parked until it is let go', () => {
  const user = 'sam'
  const account = testAccount(user, 'https://identity-hold.test')
  try {
    account.identities.setAccount(user)
    const app = account.identities.get()!
    app.writeOn(user, true)
    app.useP2p.setState({ enabled: true })
    let parked = 0
    app.park = () => void (parked += 1)
    const release = account.identities.hold('main')
    account.identities.setRunning(new Set())
    expect(parked).toBe(0)
    release()
    account.identities.setRunning(new Set())
    expect(parked).toBe(1)
  } finally {
    memoryStorage.removeItem(peerStorage(account.conn, user).scoped('rchat_p2p:sam'))
  }
})
