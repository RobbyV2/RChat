import { describe, expect, test } from 'bun:test'
import { decode, encode } from '../api/protobuf'
import { ManualTime } from '../clock'
import {
  accountPart,
  configPart,
  decodeMessage,
  dumpPart,
  encodeData,
  encodeFrame,
  MANIFEST_MAX,
  type Frame,
  type Manifest,
  type Plan,
} from '../move/frames'
import { Meter, fmtEta, item, pathText, totals } from '../move/items'
import { PART_MAX, Receiver, type ReceiverDeps, type Saved } from '../move/receiver'
import { Sender, type SenderDeps } from '../move/sender'

const A = 'https://a.example'
const B = 'https://b.example'

const manifest = (files = false): Manifest => ({
  kind: 'manifest',
  id: 'm1',
  instances: [
    { origin: A, id: 'a', name: 'A', guest: false },
    { origin: B, id: 'b', name: 'B', guest: false },
  ],
  accounts: [
    {
      origin: A,
      username: 'ana',
      settings: true,
      identities: [
        { local: 'main', name: 'Ana', ik: 'ik1', filesBytes: files ? 700_000 : 0 },
        { local: 'second', name: 'Work', ik: 'ik2', filesBytes: 0 },
      ],
    },
    { origin: B, username: 'ana', settings: true, identities: [] },
  ],
  files,
})

const takeAll = (m: Manifest): Plan['accounts'] =>
  m.accounts.map(a => ({
    origin: a.origin,
    username: a.username,
    signIn: true,
    settings: a.settings,
    identities: a.identities.map(i => ({ local: i.local, how: 'new' as const })),
  }))

interface World {
  sender: Sender
  receiver: Receiver
  calls: string[]
  saved: { value: Saved | null }
  revoked: string[]
  // Messages wait here until `pump` delivers them.
  toNew: Uint8Array[]
  toOld: Uint8Array[]
  pump(): Promise<void>
}

const world = (
  opts: {
    protobuf?: boolean
    decide?: (m: Manifest) => Plan['accounts'] | null
    refuseGrant?: string
    signIn?: ReceiverDeps['signIn']
    applyDump?: ReceiverDeps['applyDump']
    send?: (message: Uint8Array) => Promise<void> | undefined
    saved?: Saved | null
    dumpSize?: number
    files?: boolean
    unreadable?: string
    room?: number
    asks?: string[]
    approve?: 'approved' | 'mismatch' | 'not_pending' | 'skipped'
    filesCut?: number
  } = {}
): World => {
  const time = new ManualTime()
  const calls: string[] = []
  const revoked: string[] = []
  const saved = { value: opts.saved ?? null }
  const toNew: Uint8Array[] = []
  const toOld: Uint8Array[] = []
  const protobuf = opts.protobuf ?? true
  let grants = 0
  const senderDeps: SenderDeps = {
    binding: (origin, username) => ({ key: `k:${origin}:${username}`, pairing: 'p' }),
    grant: async (origin, username) => {
      calls.push(`grant ${origin} ${username}`)
      if (opts.refuseGrant === origin) return { refused: 'off' }
      grants += 1
      return { id: `g${grants}`, grant: `secret${grants}` }
    },
    revoke: async (_origin, _username, id) => {
      revoked.push(id)
    },
    config: async (origin, username) => `rc1.${origin}.${username}`,
    room: () => opts.room ?? null,
    approve: async (origin, username, ask) => {
      calls.push(`approve ${origin} ${username} ${ask}`)
      return opts.approve ?? 'approved'
    },
    dump: async (_origin, _username, local, files) => {
      calls.push(`dump ${local}`)
      if (opts.unreadable === local) throw new Error('That identity is not on this device')
      return {
        dump: new Uint8Array(opts.dumpSize ?? 600_000).fill(local.length),
        files: files
          ? {
              head: { id: 'dump-id', salt: 'salt' },
              bytes: 700_000,
              write: async piece => {
                await piece(new Uint8Array(300_000).fill(1))
                await piece(new Uint8Array(400_000).fill(2))
              },
            }
          : null,
      }
    },
  }
  const receiverDeps: ReceiverDeps = {
    signIn:
      opts.signIn ??
      (async (origin, username, id) => {
        calls.push(`signIn ${origin} ${username} ${id}`)
        return { state: 'done' }
      }),
    applyConfig: async (origin, username, text) => {
      calls.push(`config ${origin} ${username} ${text}`)
      return { state: 'done' }
    },
    applyDump:
      opts.applyDump ??
      (async (_origin, _username, local, how, bytes) => {
        calls.push(`apply ${local} ${how} ${bytes.length}`)
        return { state: 'done' }
      }),
    approval: async origin => (opts.asks?.includes(origin) ? `ask-${origin}` : null),
    applyFiles: async (_origin, _username, local, head, stream, progress) => {
      let got = 0
      const reader = stream.getReader()
      for (;;) {
        const { done, value } = await reader.read()
        if (done) break
        got += value.length
        progress(got)
        if (opts.filesCut && got >= opts.filesCut) {
          calls.push(`files ${local} cut`)
          return { state: 'refused', reason: 'cut' }
        }
      }
      calls.push(`files ${local} ${head.id} ${got}`)
      return { state: 'done' }
    },
  }
  const sender = new Sender(
    { protobuf, send: async m => opts.send?.(m) ?? void toNew.push(m) },
    manifest(opts.files),
    senderDeps,
    time
  )
  const receiver = new Receiver(
    { protobuf, send: async m => opts.send?.(m) ?? void toOld.push(m) },
    receiverDeps,
    { load: () => saved.value, save: s => (saved.value = s) },
    async m => (opts.decide ?? takeAll)(m),
    time
  )
  const pump = async () => {
    for (let quiet = 0; quiet < 3;) {
      await time.flush()
      if (toNew.length === 0 && toOld.length === 0) {
        quiet += 1
        continue
      }
      quiet = 0
      for (const m of toNew.splice(0)) receiver.message(m)
      for (const m of toOld.splice(0)) sender.message(m)
    }
  }
  return { sender, receiver, calls, saved, revoked, toNew, toOld, pump }
}

const states = (w: World, side: 'sender' | 'receiver') =>
  Object.fromEntries(w[side].items.map(i => [i.id.replace(/\n/g, ' '), i.state]))

describe('a move between two devices', () => {
  test('both devices send controls in the negotiated format', async () => {
    for (const protobuf of [true, false]) {
      const w = world({ protobuf })
      const running = w.sender.start()
      expect(w.toNew[0][0]).toBe(protobuf ? 0x80 : 0)
      await w.receiver.cancel()
      expect(w.toOld[0][0]).toBe(protobuf ? 0x80 : 0)
      await w.pump()
      expect(await running).toBe('cancelled')
    }
  })

  test('signs in to every account, then brings settings and identities, in order', async () => {
    const w = world()
    const running = w.sender.start()
    await w.pump()
    expect(await running).toBe('done')
    expect(w.receiver.phase).toBe('done')
    expect(w.calls).toEqual([
      `grant ${A} ana`,
      `signIn ${A} ana g1`,
      `config ${A} ana rc1.${A}.ana`,
      'dump main',
      'apply main new 600000',
      'dump second',
      'apply second new 600000',
      `grant ${B} ana`,
      `signIn ${B} ana g2`,
      `config ${B} ana rc1.${B}.ana`,
    ])
    expect(new Set(Object.values(states(w, 'sender')))).toEqual(new Set(['done']))
    expect(states(w, 'receiver')).toEqual(states(w, 'sender'))
    expect(w.saved.value?.done.length).toBe(6)
    expect(w.revoked).toEqual([])
  })

  test('an account whose site refuses the grant is left out with its identities, and the rest go on', async () => {
    const w = world({ refuseGrant: A })
    const running = w.sender.start()
    await w.pump()
    expect(await running).toBe('done')
    const s = states(w, 'sender')
    expect(s[`account ${A} ana`]).toBe('refused')
    expect(s[`dump ${A} ana main`]).toBe('skipped')
    expect(s[`account ${B} ana`]).toBe('done')
    expect(w.calls.filter(c => c.startsWith('dump'))).toEqual([])
    expect(states(w, 'receiver')[`account ${A} ana`]).toBe('refused')
  })

  test('a grant the site refuses to redeem leaves that account to sign in by hand', async () => {
    const w = world({
      signIn: async origin =>
        origin === A ? { state: 'refused', reason: 'took too long' } : { state: 'done' },
    })
    const running = w.sender.start()
    await w.pump()
    expect(await running).toBe('done')
    const item = w.sender.items.find(i => i.id === accountPart(A, 'ana'))
    expect([item?.state, item?.reason]).toEqual(['refused', 'Sign in yourself'])
    expect(w.revoked).toEqual(['g1'])
    expect(states(w, 'sender')[`config ${B} ana`]).toBe('done')
  })

  test('an account already on the new device gets no grant, and settings only when chosen', async () => {
    const w = world({
      decide: m =>
        takeAll(m).map(a => (a.origin === A ? { ...a, signIn: false, settings: false } : a)),
    })
    const running = w.sender.start()
    await w.pump()
    expect(await running).toBe('done')
    expect(w.calls.includes(`grant ${A} ana`)).toBe(false)
    const s = states(w, 'sender')
    expect(s[`account ${A} ana`]).toBe('already')
    expect(s[`config ${A} ana`]).toBe('skipped')
    expect(s[`dump ${A} ana main`]).toBe('done')
  })

  test('the plan says how each identity lands: merged, replacing, added or left out', async () => {
    const w = world({
      decide: m =>
        takeAll(m).map(a => ({
          ...a,
          identities: a.identities.map(i => ({
            local: i.local,
            how: i.local === 'main' ? ('replace' as const) : ('skip' as const),
          })),
        })),
    })
    const running = w.sender.start()
    await w.pump()
    await running
    expect(w.calls.filter(c => c.startsWith('apply'))).toEqual(['apply main replace 600000'])
    expect(states(w, 'sender')[`dump ${A} ana second`]).toBe('skipped')
  })

  test('an identity the old device cannot read is left out and the rest move', async () => {
    const w = world({ unreadable: 'main' })
    const running = w.sender.start()
    await w.pump()
    expect(await running).toBe('done')
    const row = w.sender.items.find(i => i.id === dumpPart(A, 'ana', 'main'))
    expect([row?.state, row?.reason]).toEqual(['refused', 'That identity is not on this device'])
    expect(w.calls).toContain('apply second new 600000')
    expect(states(w, 'sender')[`config ${B} ana`]).toBe('done')
  })

  test('cancelling on the old device tells the new one and revokes the grant not yet used', async () => {
    let release!: () => void
    const w = world({
      signIn: () =>
        new Promise(done => {
          release = () => done({ state: 'done' })
        }),
    })
    const running = w.sender.start()
    await w.pump()
    await w.sender.cancel('Cancelled')
    await w.pump()
    expect(await running).toBe('cancelled')
    expect(w.revoked).toEqual(['g1'])
    expect(w.receiver.phase).toBe('cancelled')
    release()
  })

  test('the old device cancels and revokes a grant while both its sends are blocked', async () => {
    const stalled = Promise.withResolvers<void>()
    const sent: string[] = []
    const w = world({
      send: bytes => {
        const m = decodeMessage(bytes)
        if (m.is === 'frame' && (m.frame.kind === 'account' || m.frame.kind === 'abort')) {
          sent.push(m.frame.kind)
          return stalled.promise
        }
      },
    })
    let finished = false
    const running = w.sender.start().then(phase => {
      finished = true
      return phase
    })
    await w.pump()
    expect(sent).toEqual(['account'])
    const cancelled = w.sender.cancel()
    await w.pump()
    expect(w.sender.phase).toBe('cancelled')
    expect(w.revoked).toEqual(['g1'])
    expect(finished).toBe(true)
    await cancelled
    await w.sender.cancel()
    stalled.resolve()
    await w.pump()
    expect(await running).toBe('cancelled')
    expect(sent).toEqual(['account', 'abort'])
    expect(w.calls).toEqual([`grant ${A} ana`])
  })

  test('the new device interrupts a sign-in even when the abort cannot be sent', async () => {
    const stalled = Promise.withResolvers<void>()
    const signIn = Promise.withResolvers<{ state: 'done' }>()
    let interrupted = false
    const w = world({
      send: bytes => {
        const m = decodeMessage(bytes)
        if (m.is === 'frame' && m.frame.kind === 'abort') return stalled.promise
      },
      signIn: (_origin, _username, _id, _grant, signal) => {
        signal.addEventListener('abort', () => (interrupted = true))
        return signIn.promise
      },
    })
    const running = w.sender.start()
    await w.pump()
    const cancelled = w.receiver.cancel()
    expect(interrupted).toBe(true)
    expect(w.receiver.phase).toBe('cancelled')
    await cancelled
    signIn.resolve({ state: 'done' })
    stalled.reject(new Error('disconnected'))
    await w.pump()
    expect(w.saved.value?.done).toEqual([])
    w.sender.detach()
    expect(await running).toBe('cancelled')
  })

  test('a late data send after cancellation cannot advance or finish a part', async () => {
    const stalled = Promise.withResolvers<void>()
    const sent: string[] = []
    const w = world({
      send: bytes => {
        const m = decodeMessage(bytes)
        sent.push(m.is === 'frame' ? m.frame.kind : m.is)
        if (m.is === 'data') return stalled.promise
      },
    })
    const running = w.sender.start()
    await w.pump()
    expect(sent.at(-1)).toBe('data')
    await w.sender.cancel()
    await w.pump()
    expect(await running).toBe('cancelled')
    stalled.resolve()
    await w.pump()
    expect(sent.slice(-2)).toEqual(['data', 'abort'])
    expect(w.sender.items.find(i => i.kind === 'settings')?.done).toBe(0)
    expect(w.receiver.phase).toBe('cancelled')
    expect(w.saved.value?.done).toEqual([accountPart(A, 'ana')])
  })

  test('every grant made before a cancel is either used or revoked', async () => {
    const w = world()
    const running = w.sender.start()
    for (let i = 0; i < 3; i += 1) {
      await Promise.resolve()
      for (const m of w.toNew.splice(0)) w.receiver.message(m)
      await new Promise(done => setTimeout(done, 0))
      for (const m of w.toOld.splice(0)) w.sender.message(m)
    }
    await w.sender.cancel()
    await w.pump()
    expect(await running).toBe('cancelled')
    const count = (what: string) => w.calls.filter(c => c.startsWith(what)).length
    expect(w.revoked.length + count('signIn')).toBeGreaterThanOrEqual(count('grant'))
  })

  test('declining the offer on the new device ends the move on both', async () => {
    const w = world({ decide: () => null })
    const running = w.sender.start()
    await w.pump()
    expect(await running).toBe('cancelled')
    expect(w.calls).toEqual([])
  })

  test('a paused move sends nothing more until it is resumed, from either device', async () => {
    const w = world()
    const running = w.sender.start()
    w.sender.pause()
    await w.pump()
    expect(w.sender.phase).toBe('paused')
    expect(w.receiver.phase).toBe('paused')
    expect(w.calls.filter(c => c.startsWith('signIn'))).toEqual([])
    w.receiver.resume()
    await w.pump()
    expect(await running).toBe('done')
  })

  test('a new device that started over is sent only what it had not applied', async () => {
    const first = world()
    const running = first.sender.start()
    await first.pump()
    await running
    const done = (first.saved.value as Saved).done.filter(p => !p.startsWith('dump'))
    const again = world({ saved: { plan: (first.saved.value as Saved).plan, done } })
    const rerun = again.sender.start()
    await again.pump()
    expect(await rerun).toBe('done')
    expect(again.calls).toEqual([
      'dump main',
      'apply main new 600000',
      'dump second',
      'apply second new 600000',
    ])
  })

  test('when the new device starts over mid-move the offer is made again', async () => {
    const w = world()
    const running = w.sender.start()
    for (let i = 0; i < 4; i += 1) {
      await Promise.resolve()
      for (const m of w.toNew.splice(0)) w.receiver.message(m)
      for (const m of w.toOld.splice(0)) w.sender.message(m)
    }
    w.receiver.restarted()
    w.sender.restarted()
    await w.pump()
    expect(await running).toBe('done')
    expect(new Set(Object.values(states(w, 'sender')))).toEqual(new Set(['done']))
    expect(w.calls.filter(c => c.startsWith('apply main')).length).toBe(1)
  })

  test('only complete identities are applied, with chunks in order after a restart', async () => {
    const applied: number[][] = []
    const w = world({
      applyDump: async (_origin, _username, _local, _how, bytes) => {
        applied.push([...bytes])
        return { state: 'done' }
      },
      decide: m => takeAll(m).map(a => ({ ...a, signIn: false })),
    })
    const part = dumpPart(A, 'ana', 'main')
    const start = (size: number) =>
      w.receiver.message(encodeFrame({ kind: 'part', part, what: 'dump', size }))
    const data = (...bytes: number[]) => w.receiver.message(encodeData(new Uint8Array(bytes)))
    const end = () => w.receiver.message(encodeFrame({ kind: 'end', part }))
    w.receiver.message(encodeFrame(manifest()))
    start(4)
    data(1, 2)
    end()
    await w.pump()
    expect(w.receiver.items.find(i => i.id === part)?.state).toBe('refused')
    start(4)
    data(3, 4)
    await w.pump()
    w.receiver.restarted()
    w.receiver.message(encodeFrame(manifest()))
    start(4)
    data(8)
    data(9, 10)
    data(11)
    end()
    await w.pump()
    expect(applied).toEqual([[8, 9, 10, 11]])
    expect(w.saved.value?.done).toEqual([part])
  })

  test('an oversized or overfilled identity stops before import', async () => {
    for (const size of [PART_MAX + 1, 2]) {
      const w = world({ decide: m => takeAll(m).map(a => ({ ...a, signIn: false })) })
      const part = dumpPart(A, 'ana', 'main')
      w.receiver.message(encodeFrame(manifest()))
      w.receiver.message(encodeFrame({ kind: 'part', part, what: 'dump', size }))
      w.receiver.message(encodeData(new Uint8Array([1, 2])))
      w.receiver.message(encodeData(new Uint8Array([3])))
      w.receiver.message(encodeFrame({ kind: 'end', part }))
      await w.pump()
      expect(w.receiver.phase).toBe('failed')
      expect(w.calls).toEqual([])
    }
  })
})

describe('downloaded files', () => {
  test('follow their identity as a stream and count toward its progress', async () => {
    const w = world({ files: true })
    const running = w.sender.start()
    await w.pump()
    expect(await running).toBe('done')
    expect(w.calls).toContain('files main dump-id 700000')
    expect(w.calls.indexOf('apply main new 600000')).toBeLessThan(
      w.calls.indexOf('files main dump-id 700000')
    )
    const row = w.receiver.items.find(i => i.kind === 'files')
    expect([row?.state, row?.total]).toEqual(['done', 700_000])
    expect(w.sender.items.filter(i => i.kind === 'files').length).toBe(1)
  })

  test('files cut short are reported and the rest of the move goes on', async () => {
    const w = world({ files: true, filesCut: 300_000 })
    const running = w.sender.start()
    await w.pump()
    expect(await running).toBe('done')
    const row = w.sender.items.find(i => i.kind === 'files')
    expect([row?.state, row?.reason]).toEqual(['refused', 'cut'])
    expect(states(w, 'sender')[`config ${B} ana`]).toBe('done')
  })

  test("files larger than the path's limit are left out and the identity moves", async () => {
    const w = world({ files: true, room: 100_000 })
    const running = w.sender.start()
    await w.pump()
    expect(await running).toBe('done')
    expect(w.calls.some(c => c.startsWith('files'))).toBe(false)
    expect(w.calls).toContain('apply main new 600000')
    const row = w.sender.items.find(i => i.kind === 'files')
    expect(row?.state).toBe('skipped')
    expect(row?.reason).toContain("this site's limit")
  })

  test('files past what was announced end the move', async () => {
    const w = world({ files: true })
    const sent: Uint8Array[] = []
    const receiver = new Receiver(
      { send: async m => void sent.push(m) },
      {
        signIn: async () => ({ state: 'done' }),
        applyConfig: async () => ({ state: 'done' }),
        applyDump: async () => ({ state: 'done' }),
        approval: async () => null,
        applyFiles: async (_o, _u, _l, _h, stream) => {
          const reader = stream.getReader()
          for (;;) if ((await reader.read()).done) break
          return { state: 'done' }
        },
      },
      {
        load: () => ({
          plan: { kind: 'plan', id: 'm1', accounts: takeAll(manifest(true)), done: [] },
          done: [accountPart(A, 'ana'), dumpPart(A, 'ana', 'main')],
        }),
        save: () => {},
      },
      async () => null,
      new ManualTime()
    )
    receiver.message(encodeFrame(manifest(true)))
    receiver.message(
      encodeFrame({
        kind: 'part',
        part: `files\n${A}\nana\nmain`,
        what: 'files',
        size: 10,
        head: { id: 'x', salt: 's' },
      })
    )
    const big = new Uint8Array(1 + 70 * 1024 * 1024)
    big[0] = 1
    receiver.message(big)
    for (let i = 0; i < 20; i += 1) await new Promise(done => setTimeout(done, 0))
    expect(receiver.phase).toBe('failed')
    expect(w.calls).toEqual([])
  })

  test('an identity left out takes no files, and without the option none are sent', async () => {
    const none = world()
    const running = none.sender.start()
    await none.pump()
    await running
    expect(none.calls.some(c => c.startsWith('files'))).toBe(false)
    const skipped = world({
      files: true,
      decide: m =>
        takeAll(m).map(a => ({
          ...a,
          identities: a.identities.map(i => ({ local: i.local, how: 'skip' as const })),
        })),
    })
    const rerun = skipped.sender.start()
    await skipped.pump()
    await rerun
    expect(skipped.calls.some(c => c.startsWith('files') || c.startsWith('dump'))).toBe(false)
  })
})

describe('encryption on the new device', () => {
  const note = (w: World, side: 'sender' | 'receiver', origin: string) =>
    w[side].items.find(i => i.id === accountPart(origin, 'ana'))?.note

  test('the old device approves the device of an account the move signed in', async () => {
    const w = world({ asks: [A] })
    const running = w.sender.start()
    await w.pump()
    await running
    await w.pump()
    expect(w.calls).toContain(`approve ${A} ana ask-${A}`)
    expect(w.calls.some(c => c.startsWith(`approve ${B}`))).toBe(false)
    expect(note(w, 'receiver', A)).toBe('Encrypted messages are ready here')
    expect(note(w, 'receiver', B)).toBeNull()
  })

  test('a mismatch or an old device that cannot approve leaves the new one waiting', async () => {
    for (const approve of ['mismatch', 'skipped'] as const) {
      const w = world({ asks: [A], approve })
      const running = w.sender.start()
      await w.pump()
      await running
      await w.pump()
      expect(note(w, 'receiver', A)).toBe(
        'Approve this device from another one to read encrypted messages'
      )
      expect(note(w, 'sender', A)).toBeNull()
    }
  })

  test('an account the move did not sign in is never approved', async () => {
    const w = world({
      decide: m => takeAll(m).map(a => (a.origin === A ? { ...a, signIn: false } : a)),
    })
    const running = w.sender.start()
    await w.pump()
    await running
    w.sender.message(
      encodeFrame({ kind: 'result', state: 'done', part: accountPart(A, 'ana'), ask: 'forged' })
    )
    await w.pump()
    expect(w.calls.some(c => c.startsWith('approve'))).toBe(false)
  })
})

describe('frames', () => {
  const binary = (x: unknown) => {
    const doc = encode(x)
    const bytes = new Uint8Array(5 + doc.length)
    bytes[0] = 0x80
    new DataView(bytes.buffer).setUint32(1, doc.length)
    bytes.set(doc, 5)
    return bytes
  }

  test('every control carries a Protobuf Document or its original JSON, and DATA stays raw', () => {
    const offer = manifest(true)
    offer.instances[0].name = 'Été 🌳'
    const part = accountPart(A, 'ana')
    const controls = {
      manifest: offer,
      plan: { kind: 'plan', id: offer.id, accounts: takeAll(offer), done: [part] },
      account: { kind: 'account', part, id: 'g1', grant: 'grant' },
      part: { kind: 'part', part, what: 'files', size: 700_000, head: { id: 'x', salt: 'y' } },
      end: { kind: 'end', part },
      result: { kind: 'result', part, state: 'done', ask: 'approval' },
      approved: { kind: 'approved', part, state: 'approved' },
      pause: { kind: 'pause' },
      resume: { kind: 'resume' },
      abort: { kind: 'abort', reason: 'Cancelled' },
      done: { kind: 'done' },
    } satisfies { [K in Frame['kind']]: Extract<Frame, { kind: K }> }
    for (const f of Object.values(controls)) {
      const bytes = encodeFrame(f, true)
      expect(bytes[0]).toBe(0x80)
      const end = 5 + new DataView(bytes.buffer).getUint32(1)
      expect(decode(bytes.subarray(5, end))).toEqual(f)
      expect(decodeMessage(bytes)).toEqual({ is: 'frame', frame: f })
      const legacy = encodeFrame(f)
      expect(legacy[0]).toBe(0)
      expect(new TextDecoder().decode(legacy.subarray(1)).trimEnd()).toBe(JSON.stringify(f))
      expect(decodeMessage(legacy)).toEqual({ is: 'frame', frame: f })
    }
    const bytes = new Uint8Array([0x80, 0, 255])
    expect(encodeData(bytes)).toEqual(new Uint8Array([1, ...bytes]))
    expect(decodeMessage(encodeData(bytes))).toEqual({ is: 'data', bytes })
  })

  test('binary manifest padding and document boundaries are checked before use', () => {
    const offer = manifest()
    offer.pad = 'é'.repeat(3000)
    const bytes = encodeFrame(offer, true)
    expect(bytes.length).toBe(1 + 2 * 4096)
    expect(decodeMessage(bytes)).toEqual({ is: 'frame', frame: offer })
    expect(decodeMessage(bytes.subarray(0, -1)).is).toBe('malformed')
    bytes[bytes.length - 1] = 1
    expect(decodeMessage(bytes).is).toBe('malformed')
    for (const bad of [
      new Uint8Array([0x80, 0, 0]),
      new Uint8Array([0x80, 255, 255, 255, 255]),
      new Uint8Array([0x80, 0, 0, 0, 1, 0xff]),
      new Uint8Array([...encodeFrame({ kind: 'done' }, true), 0]),
    ])
      expect(decodeMessage(bad).is).toBe('malformed')
  })

  test('both formats keep the control size limit and a large plan that fits JSON works', () => {
    const plan: Plan = {
      kind: 'plan',
      id: 'm1',
      accounts: [],
      done: Array(1024).fill('x'.repeat(1020)),
    }
    expect(encode(plan).length).toBeGreaterThan(MANIFEST_MAX)
    const bytes = encodeFrame(plan, true)
    expect(bytes[0]).toBe(0)
    expect(decodeMessage(bytes).is).toBe('frame')
    const over = new Uint8Array(MANIFEST_MAX + 2).fill(0x20)
    over.set(encodeFrame({ kind: 'done' }))
    expect(decodeMessage(over.subarray(0, -1)).is).toBe('frame')
    expect(decodeMessage(over).is).toBe('malformed')
    const oversized = binary({ kind: 'done', extra: 'x'.repeat(MANIFEST_MAX) })
    expect(decodeMessage(oversized).is).toBe('malformed')
  })

  test('binary controls ignore unknown kinds and fields and reject malformed known frames', () => {
    const read = (x: unknown) => decodeMessage(binary(x))
    expect(read({ kind: 'later' }).is).toBe('unknown')
    expect(read({ kind: 'end', part: 'p', extra: 1 })).toEqual({
      is: 'frame',
      frame: { kind: 'end', part: 'p' },
    })
    expect(read({ kind: 'end', part: 7 }).is).toBe('malformed')
    const duplicate = manifest()
    duplicate.accounts.push(duplicate.accounts[0])
    expect(decodeMessage(encodeFrame(duplicate, true)).is).toBe('malformed')
  })

  test('a manifest is padded to whole blocks and reads back without the padding mattering', () => {
    const offer = manifest()
    offer.instances[0].name = 'Été 🌳'
    const bytes = encodeFrame(offer)
    expect((bytes.length - 1) % 4096).toBe(0)
    const back = decodeMessage(bytes)
    expect(back).toEqual({ is: 'frame', frame: offer })
  })

  test('rejects ambiguous part ids and sites before prompting', () => {
    for (const origin of [
      'https://u@a.example',
      'https://a.example/path',
      'https://a.example#',
      'file:///etc',
      A + '\n',
    ]) {
      const m = manifest()
      m.accounts[0].origin = origin
      expect(decodeMessage(encodeFrame(m)).is).toBe('malformed')
    }
    const bad = manifest()
    bad.accounts[0].username = 'ana\nother'
    expect(decodeMessage(encodeFrame(bad)).is).toBe('malformed')
    const second = manifest()
    second.accounts.push(second.accounts[0])
    expect(decodeMessage(encodeFrame(second)).is).toBe('malformed')
    const duplicate = manifest()
    duplicate.accounts[0].identities[1].local = 'main'
    expect(decodeMessage(encodeFrame(duplicate)).is).toBe('malformed')
    duplicate.accounts[0].identities[1].local = 'main\nother'
    expect(decodeMessage(encodeFrame(duplicate)).is).toBe('malformed')
  })

  test('unknown kinds and fields are ignored and a malformed known frame is not', () => {
    const raw = (x: unknown) => new Uint8Array([0, ...new TextEncoder().encode(JSON.stringify(x))])
    expect(decodeMessage(raw({ kind: 'later' })).is).toBe('unknown')
    expect(decodeMessage(raw({ kind: 'end', part: 'p', extra: 1 })).is).toBe('frame')
    expect(decodeMessage(raw({ kind: 'end', part: 7 })).is).toBe('malformed')
    expect(decodeMessage(new Uint8Array([9, 1])).is).toBe('unknown')
    expect(decodeMessage(new Uint8Array()).is).toBe('malformed')
    expect(decodeMessage(new Uint8Array([1, 5, 6]))).toEqual({
      is: 'data',
      bytes: new Uint8Array([5, 6]),
    })
  })

  test('part ids name the account and identity', () => {
    expect(configPart(A, 'ana')).not.toBe(accountPart(A, 'ana'))
    expect(dumpPart(A, 'ana', 'main').split('\n')).toEqual(['dump', A, 'ana', 'main'])
  })
})

describe('progress', () => {
  test('the meter gives a rate and the time left, and forgets a stalled transfer', () => {
    const time = new ManualTime()
    const meter = new Meter(time)
    expect(meter.rate()).toBe(0)
    meter.add(1000)
    time.advance(1000)
    meter.add(1000)
    expect(meter.rate()).toBe(1000)
    expect(meter.eta(5000)).toBe(5)
    time.advance(6000)
    expect(meter.rate()).toBe(0)
    expect(meter.eta(5000)).toBeNull()
  })

  test('totals count settled parts whole and moving parts by their bytes', () => {
    const time = new ManualTime()
    const a = { ...item('a', 'identity', A, 'ana', 'Ana', 100), state: 'done' as const }
    const b = {
      ...item('b', 'identity', A, 'ana', 'Work', 300),
      state: 'moving' as const,
      done: 30,
    }
    expect(totals([a, b], new Meter(time))).toEqual({ done: 130, total: 400, rate: 0, eta: null })
  })

  test('time left and the path read plainly', () => {
    expect(fmtEta(null)).toBe('')
    expect(fmtEta(42)).toBe('42 s left')
    expect(fmtEta(125)).toBe('3 min left')
    expect(pathText('site', 1024, n => `${n} B`)).toBe('Through this site, up to 1024 B')
    expect(pathText('direct', null, String)).toBe('Direct between your devices')
    expect(pathText('relay', null, String)).toBe('Through your relay')
  })
})
