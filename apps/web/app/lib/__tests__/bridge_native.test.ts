import { expect, test } from 'bun:test'
import { spawn } from 'node:child_process'
import { setTimeout as delay } from 'node:timers/promises'
import type { VoiceMedia } from '../p2p/voice'
import type { RtcPayload } from '../types'
import { p2pOnboarding } from '../automation_source'
import { runGate } from '../p2p/member_gate'
import { P } from '../p2p/state'
import type { FrameOnboarding } from '../widgets'
import { mkdtempSync, rmSync, cpSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { FakeRelay } from './bridge_relay'
import { bodies, general, Hub, makeMember, ManualClock } from './p2p_server_net'
import type { LinkSocket } from '../p2p/bridge/link'

// This test runs after the release server has been built. It uses the web
// client's normal P2P implementation, with a loopback relay replacing the
// instance. A legacy process or a pair of Linux container images can provide
// the first/second start against the exact same volume.
type RelaySocket = { data: { socket: LinkSocket }; send(data: string | ArrayBuffer): unknown }
type Upgrade = { upgrade(req: Request, opts: { data: { socket: LinkSocket } }): boolean }
declare const Bun: {
  serve(options: {
    hostname: string
    port: number
    fetch(req: Request, server: Upgrade): Response | undefined
    websocket: {
      open(ws: RelaySocket): void
      message(ws: RelaySocket, data: string | Uint8Array): void
      close(ws: RelaySocket): void
    }
  }): { url: URL; stop(close: boolean): void }
}

class Media implements VoiceMedia {
  users: string[] = []
  heard: [string, RtcPayload][] = []
  async join() {}
  sync(users: string[]) {
    this.users = users
  }
  setMediaChoices() {}
  leave() {
    this.users = []
  }
  async onSignal(from: string, payload: RtcPayload) {
    this.heard.push([from, payload])
  }
}

const binary = process.env.RCHAT_SERVER_BIN
const legacy = process.env.RCHAT_LEGACY_BRIDGE
const saved = process.env.RCHAT_BRIDGE_FIXTURE
const image = process.env.RCHAT_BRIDGE_IMAGE
const previousImage = process.env.RCHAT_BRIDGE_OLD_IMAGE
if (binary || image)
  test('native widget bridge admits a manager code, reads, posts and resumes a published room', async () => {
    const clock = new ManualClock()
    clock.t = Date.now()
    const relay = new FakeRelay()
    const dir = mkdtempSync(join(tmpdir(), 'rchat-test-bridge-'))
    const server = Bun.serve({
      hostname: '127.0.0.1',
      port: 0,
      fetch(req, s) {
        if (
          new URL(req.url).pathname === '/api/v1/internal/bridge/link' &&
          req.headers.get('authorization') === 'Bearer test-bridge' &&
          s.upgrade(req, { data: { socket: relay.open() } })
        )
          return
        return new Response(null, { status: 403 })
      },
      websocket: {
        open(ws) {
          ws.data.socket.onmessage = event => ws.send(event.data as string | ArrayBuffer)
        },
        message(ws, data) {
          ws.data.socket.send(typeof data === 'string' ? data : new Uint8Array(data))
        },
        close(ws) {
          ws.data.socket.close()
        },
      },
    })
    const start = (first = false) => {
      const docker = first ? (previousImage ?? (legacy ? undefined : image)) : image
      const args = docker
        ? [
            'docker',
            'run',
            '--rm',
            '--network',
            'host',
            '--user',
            String(process.getuid!()) + ':' + String(process.getgid!()),
            '-e',
            'BRIDGE_SECRET',
            '-e',
            'BRIDGE_API_URL',
            '-e',
            'DATABASE_URL_FILE=',
            '-e',
            'DATABASE_URL=',
            '-v',
            dir + ':/data/bridge',
            docker,
            '/app/start.sh',
            'bridge',
          ]
        : first && legacy
          ? ['bun', legacy]
          : [binary!, 'bridge']
      const child = spawn(args[0], args.slice(1), {
        env: {
          ...process.env,
          BRIDGE_SECRET: 'test-bridge',
          BRIDGE_API_URL: server.url.origin,
          BRIDGE_DATA_DIR: dir,
        },
        stdio: 'inherit',
      })
      const exited = new Promise<number | null>((resolve, reject) => {
        child.on('error', reject)
        child.on('exit', resolve)
      })
      return { child, exited }
    }
    let child = start(true)
    async function until(ok: () => boolean | Promise<boolean>, what: string) {
      const startingContainer =
        (what === 'hello' && (previousImage || image)) || (what === 'restore' && image)
      const end = Date.now() + (startingContainer ? 60_000 : 15_000)
      while (!(await ok())) {
        if (Date.now() >= end || child.child.exitCode !== null)
          throw new Error(
            (child.child.exitCode === null
              ? 'Timed out waiting for '
              : 'Bridge exited with ' + child.child.exitCode + ' waiting for ') +
              what +
              ' after ' +
              relay.said
                .slice(-18)
                .map(m => m.op)
                .join(', ')
          )
        await delay(10)
        await clock.advance(20)
      }
    }
    try {
      await until(() => relay.hello !== null && relay.rooms !== null, 'hello')
      const me = relay.hello!.ik
      const hub = new Hub()
      const owner = await makeMember(hub, 'Owner', clock, {
        node: { transport: relay.member(hub.transport()) },
      })
      const room = await owner.servers.create('Book club')
      await until(() => owner.servers.myMembership(room) === 'join', 'creator')
      await owner.servers.emitter.setVisitors(room, { publish: me, read: true, chat: true })
      const ch = general(owner, room)
      await owner.servers.messages.send(room, { ch, body: 'Before joining' })
      let joined: Record<string, unknown> | undefined
      void relay.join(await owner.servers.issueCode(room, 3_600_000)).then(v => {
        joined = v
      })
      await until(() => !!joined, 'join')
      expect(joined).toMatchObject({ ok: true, room, name: 'Book club' })
      await until(() => relay.rooms?.[0]?.chat === true, 'publication')
      expect(relay.said.findIndex(m => m.op === 'reply')).toBeLessThan(
        relay.said.findIndex(m => m.op === 'rooms' && (m.rooms as unknown[]).length > 0)
      )
      expect(await relay.ask('view', room)).toMatchObject({
        members: 1,
        name: 'Book club',
        channels: [{ id: ch, name: 'general', kind: 'text', history: true, send: true }],
      })
      const messages = async () =>
        (
          (await relay.ask('page', room, { ch })) as { messages: { content: string }[] } | null
        )?.messages.map(m => m.content) ?? []
      await until(async () => (await messages()).includes('Before joining'), 'history')
      await owner.servers.messages.send(room, { ch, body: 'New from owner' })
      await until(async () => (await messages()).includes('New from owner'), 'new message')
      const post = async (body: string) =>
        relay.ask('post', room, { ch, g: '0123456789abcdef', body })
      expect(await post('Hello from guest')).toMatchObject({
        message: { author: { guest: true, name: 'Guest 0123' }, content: 'Hello from guest' },
      })
      await until(
        async () => (await bodies(owner, room, ch)).includes('Hello from guest'),
        'post on owner'
      )
      // The imported member must fetch more than one ACL page to reach the
      // current visitor settings. The first page alone must never unpublish it.
      for (let batch = 0; batch < 4; ++batch) {
        for (let index = 0; index < 14; ++index)
          await owner.servers.emitter.setVisitors(room, { members: index % 2 === 1 })
        const reader = await makeMember(hub, 'Reader ' + batch, clock, {
          node: { transport: relay.member(hub.transport()) },
        })
        await reader.servers.codes.redeem(await owner.servers.issueCode(room, 3_600_000))
        await until(
          () => owner.servers.sumOf(room).members[reader.node.ik]?.m === 'join',
          'a new member acknowledges the manager changes'
        )
      }
      child.child.kill('SIGTERM')
      expect(await child.exited).toBe(0)
      if (saved) {
        cpSync(dir, saved, { recursive: true, errorOnExist: true, force: false })
        writeFileSync(
          join(saved, 'fixture.json'),
          JSON.stringify({ room, ch, bridge: relay.hello }, null, 2)
        )
      }
      relay.rooms = null
      child = start()
      await until(() => relay.rooms?.[0]?.chat === true, 'restore')
      expect(relay.hello?.ik).toBe(me)
      await until(
        async () => (await messages()).includes('Hello from guest'),
        'synchronized prior guest post'
      )
      expect(await post('After restart')).toMatchObject({
        message: { author: { guest: true }, content: 'After restart' },
      })
      await until(
        async () => (await bodies(owner, room, ch)).includes('After restart'),
        'post after restart'
      )
      const voice = (await owner.servers.addChannel(room, 'Stage', { kind: 'voice' })) as string
      await owner.servers.emitter.setVisitors(room, { voice: true })
      await until(() => relay.rooms?.[0]?.voice === true, 'voice allowed')
      const media = new Media()
      owner.servers.voice.media = media
      const plan = { config: { iceServers: [] }, declared: [], hidesIp: false }
      await owner.servers.voice.join(room, voice, { plan, muted: false })
      const g = '0123456789abcdef'
      const name = '@guest:' + g
      expect(await relay.ask('voice', room, { ch: voice, g })).toEqual({})
      await until(() => media.users.includes(name), 'guest in voice')
      const state = () =>
        relay.said.filter(m => m.op === 'vstate').at(-1)?.users as
          { id: string; silenced?: boolean }[] | undefined
      await until(() => state()?.some(row => row.id === owner.node.ik) === true, 'owner in voice')
      owner.servers.voice.send(name, { p2pRoom: room, ch: voice }, { sid: 'a1' })
      await until(
        () => relay.said.some(m => m.op === 'vrtc' && m.g === g && m.from === owner.node.ik),
        'member to guest negotiation'
      )
      relay.tell({ op: 'vrtc', room, g, to: owner.node.ik, payload: { sid: 'b1' } })
      await until(() => media.heard.length > 0, 'guest to member negotiation')
      expect(media.heard[0]).toEqual([name, { sid: 'b1' }])
      relay.tell({ op: 'vhush', room, g, on: true })
      await until(() => state()?.find(row => row.id === name)?.silenced === true, 'guest muted')
      relay.tell({ op: 'vleave', room, g })
      await until(() => !media.users.includes(name), 'guest left')
      const staff = (await owner.servers.addChannel(room, 'staff', {
        restrictView: true,
      })) as string
      await owner.servers.setOverwrite(room, staff, 'u:' + me, P.ViewChannel, 0)
      const origins = ['https://site.example']
      const link = await owner.servers.frames.saveFrame(room, null, {
        ch: staff,
        mode: 'read_link',
        on: true,
        composer: false,
        origins,
      })
      await owner.servers.messages.send(room, { ch: staff, body: 'staff only' })
      await until(
        async () =>
          ((await relay.ask('frame_page', room, { frame: link })) as { messages: unknown[] } | null)
            ?.messages.length === 1,
        'a private read link sees the channel'
      )
      expect(await relay.ask('page', room, { ch: staff })).toBeNull()
      await owner.servers.emitter.setJoinMode(room, 'name', undefined, true)
      const frame = await owner.servers.frames.saveFrame(room, null, {
        ch,
        mode: 'public_chat',
        on: true,
        composer: true,
        origins,
      })
      const gate = await runGate(
        owner.servers,
        room,
        { role: null, name: 'Member', waitingRooms: [ch], talk: false },
        10
      )
      const savedSetup = await p2pOnboarding(owner.servers, room).save({
        enabled: true,
        member_role: gate.role,
        pending_view: 'waiting_room',
        waiting_room: [ch],
        rules: { items: [{ id: 'one', text: 'Be kind' }] },
        questions: [
          {
            id: 'why',
            title: 'What interests you?',
            options: [{ id: 'art', label: 'Art', channels: [ch] }],
          },
          { id: 'later', title: 'Later', when: 'after', options: [{ id: 'o', label: 'Other' }] },
        ],
      })
      expect('ok' in savedSetup).toBe(true)
      const steps = async () =>
        ((await relay.ask('frame', room, { frame })) as { onboarding?: FrameOnboarding } | null)
          ?.onboarding
      await until(async () => (await steps())?.questions.length === 1, 'public onboarding steps')
      expect(await steps()).toMatchObject({
        room,
        rules: { items: [{ id: 'one', text: 'Be kind' }] },
        questions: [{ id: 'why', options: [{ id: 'art', channels: [], roles: [] }] }],
      })
      await owner.servers.emitter.setJoinMode(room, 'invite')
      await until(async () => !(await steps()), 'unlisted room stops offering onboarding')
      await owner.servers.emitter.setVisitors(room, { unpublish: me })
      await until(() => relay.rooms?.length === 0, 'removal')
      expect(await relay.ask('view', room)).toBeNull()
    } finally {
      child.child.kill('SIGTERM')
      await child.exited
      server.stop(true)
      rmSync(dir, { recursive: true, force: true })
    }
  }, 120_000)
