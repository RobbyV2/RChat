import { nameText, unnamed } from '../names'
import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { ComposerField, fits } from '../../components/composer_field'
import { AccountProvider } from '../client/react'
import { P2pProvider } from '../client/p2p_react'
import {
  attachDraftGif,
  attachDraftRecording,
  attachDraftText,
  hasAttachmentSlot,
  composer,
  type Compose,
  type ComposerList,
  type ScheduleSelection,
} from '../place/composer'
import { featureAt, isUnsupported } from '../place/feature'
import { PlaceProvider } from '../place/react'
import type { RChatState } from '../store_types'
import type { View } from '../view'
import { msg, textChannel, user } from './fixtures'
import { NO_THREADS_TEXT } from '../channel_perms'
import { ChannelPermBit } from '../types'
import { ReplyBar } from '../../components/replies'
import { useFileDrop } from '../../components/file_drop'
import { openGifLibrary } from '../gif_library'
import { memoryRecords } from '../platform/memory_records'
import { BLOCKED } from '../scheduled'
import { withLocal } from '../e2ee/dm_mode'
import { ComposerGate } from '../../components/composer_gate'
import { Composer } from '../../components/composer'
import { ComposerStatus } from '../../components/typing_indicator'
import { AttachButton, ComposerFiles } from '../../components/composer_files'
import { AttachmentChoices, composerFit } from '../../components/voice_note/attach'
import { placeContract, type ContractWorld } from './helpers/place_contract'
import { peerServerView } from './peer_fixture'
import { OVERRIDE_LINES, type ReplyPreference } from '../reply_preference'

test('a 390px phone keeps Add, the microphone, a full line of text and Send', () => {
  const fixed = [44, 44] // Add and Send. The mic gets a third target if there is room.
  const compact = (width: number, rem = 16) => composerFit(width, 4, fixed, 4, 44, rem, true)
  // Allow 8px on either side of the composer and another 8px inside the field.
  expect(compact(390 - 32)).toBe('compact')
  expect(compact(320 - 32)).toBe('compact')
  expect(compact(320 - 32, 32)).toBe('menu')
  expect(compact(700)).toBe('all')
  expect(composerFit(358, 4, [...fixed, 44, 44], 4, 44, 16, true)).toBe('compact')
  expect(composerFit(288, 4, [...fixed, 44, 44], 4, 44, 16, true)).toBe('menu')
  expect(composerFit(400, 4, [32, 32], 3, 32, 16, true)).toBe('all')
})

test('Add exposes just the available controls, even in text-only conversations', () => {
  const menu = (record?: () => void) =>
    renderToStaticMarkup(<AttachmentChoices attach={() => {}} record={record} close={() => {}} />)
  expect(menu()).toContain('Attach files')
  expect(menu()).not.toContain('Record voice message')
  expect(menu(() => {})).toContain('Record voice message')
  const textOnly = renderToStaticMarkup(
    <AttachmentChoices close={() => {}} tools={{ emoji: () => {}, later: () => {} }} />
  )
  expect(textOnly).toContain('Emoji')
  expect(textOnly).toContain('Send later')
  for (const name of [
    'Attach files',
    'Record voice message',
    'Create poll',
    'Create embed',
    'GIFs',
  ])
    expect(textOnly).not.toContain(name)
  const full = renderToStaticMarkup(
    <AttachmentChoices
      close={() => {}}
      tools={{
        emoji: () => {},
        gifs: () => {},
        poll: () => {},
        embed: { full: true, add() {} },
        later: () => {},
      }}
      snippets={() => {}}
    />
  )
  for (const name of ['Emoji', 'GIFs', 'Create poll', 'Create embed', 'Send later', 'Snippets'])
    expect(full).toContain(name)
  expect(full.match(/disabled=""/g)).toHaveLength(1)
})

// Ann's side with the conversation on screen and a thread open beside it, a draft in each, and
// what the side is asked recorded.
const seat = (
  world: ContractWorld,
  calls: unknown[][],
  list: ComposerList = 'main',
  asked: ReplyPreference | null = null
) => {
  const { place } = world.ann
  if (place.kind === 'hostedServer' || place.kind === 'hostedDm') {
    const view: View =
      place.kind === 'hostedServer'
        ? { kind: 'channel', server: world.server, channelId: 1 }
        : { kind: 'dm', dmId: world.dmId }
    const key = place.kind === 'hostedServer' ? 'c1' : `d${world.dmId}`
    const state = {
      view,
      panel: { kind: 'thread', root: msg(5) },
      drafts: { [key]: 'see you at noon', t5: 'in the thread' },
      me: { ...user('ann'), servers: [] },
      replying: {
        t5: {
          message: msg(6, {
            author: { ...user('bob'), ...(asked ? { reply_preference: asked } : {}) },
          }),
          mention: true,
        },
      },
      setDraft: (...a: unknown[]) => void calls.push(['draft', ...a]),
      noteTyping: (...a: unknown[]) => void calls.push(['typing', ...a]),
      editLast: (k: string) => {
        calls.push(['edit', k])
        return true
      },
      cancelReply: (k: string) => void calls.push(['cancel', k]),
      toggleReplyMention: (k: string) => void calls.push(['ping', k]),
    } as unknown as Partial<RChatState>
    world.ann.account.store.setState(state)
    Object.assign(world.ann.account.store.getInitialState(), world.ann.account.store.getState())
  } else {
    const ch = place.kind === 'p2pRoom' ? 'c1' : null
    const main = ch ? `${world.room}/${ch}` : world.room
    const thread = `${main}#e5`
    const state = {
      chat: { room: world.room, ch, messages: [] },
      thread: {
        room: world.room,
        ch,
        root: 'e5',
        head: null,
        messages: [
          { id: 'e6', sender: 'B', ts: 6_000, body: 'six', att: [], reactions: [], edited: null },
        ],
        more: false,
        loading: false,
      },
      drafts: { [main]: 'see you at noon', [thread]: 'in the thread' },
      replying: { room: thread, id: 'e6', mention: true },
    }
    place.app.useP2p.setState(state as never)
    Object.assign(place.app.useP2p.getInitialState(), state)
    Object.assign(place.app.p2pDm, {
      setDraft: (...a: unknown[]) => void calls.push(['draft', ...a]),
      typing: (...a: unknown[]) => void calls.push(['typing', ...a]),
      typingEvery: () => 4_000,
      editLast: (k: string) => {
        calls.push(['edit', k])
        return true
      },
      cancelReply: () => void calls.push(['cancel']),
      toggleReplyMention: () => void calls.push(['ping']),
      replyAsked: () => asked,
    })
  }
  const here = featureAt(composer, place)
  if (isUnsupported(here)) throw new Error(here.line)
  return here.at(list)
}

placeContract(composer, (kind, world) => {
  const hosted = kind === 'hostedServer' || kind === 'hostedDm'
  const mainKey = () =>
    hosted
      ? kind === 'hostedServer'
        ? 'c1'
        : `d${world().dmId}`
      : kind === 'p2pRoom'
        ? `${world().room}/c1`
        : world().room
  const threadKey = () => (hosted ? 't5' : `${mainKey()}#e5`)

  test('each list of the place has its own draft', () => {
    const main = seat(world(), [])
    const state = main.state.get()
    expect(main.state.get()).toBe(state)
    expect([state.key, state.text, state.replying]).toEqual([mainKey(), 'see you at noon', null])
    expect(state.max).toBeGreaterThan(0)
    const thread = seat(world(), [], 'thread').state.get()
    expect([thread.key, thread.text]).toEqual([threadKey(), 'in the thread'])
  })

  if (kind === 'hostedServer' || kind === 'p2pRoom')
    test('the composer previews the shortest of my roles and channel and suppresses link fetching', () => {
      const here = seat(world(), [])
      const { ann, room, server } = world()
      const text = 'https://example.com/private'
      const drafts = { [mainKey()]: text }
      const configure = (channel: number) => {
        if (hosted) {
          ann.account.store.setState(s => ({
            drafts,
            settings: { ...s.settings, asset_previews: true },
            servers: {
              [server]: {
                ...s.servers[server],
                channels: [{ ...textChannel(1), disappear_seconds: channel }],
                roles: [
                  { id: 7, disappear_seconds: 3_600 },
                  { id: 8, disappear_seconds: 300 },
                ] as never,
                my_role_ids: [7],
              },
            },
          }))
        } else {
          ann.app?.useP2p.setState({
            drafts,
            servers: {
              [room]: peerServerView(room, 'B', {
                channels: [
                  {
                    id: 'c1',
                    kind: 'text',
                    name: 'general',
                    pos: 0,
                    send: true,
                    exempt: false,
                    slow: 0,
                    perms: ChannelPermBit.ViewChannels,
                    over: {},
                    everyoneSees: true,
                    cat: null,
                    sync: false,
                    disappear_seconds: channel,
                  },
                ],
                roles: [
                  { id: 'r7', disappear_seconds: 3_600 },
                  { id: 'r8', disappear_seconds: 300 },
                ] as never,
                myRoles: ['r7'],
              }),
            },
          })
        }
      }
      configure(86_400)
      expect(here.state.get().to.timer).toBe(3_600)
      expect(here.previews.get().chip).toBeNull()
      configure(300)
      expect(here.state.get().to.timer).toBe(300)
    })

  test('a draft with a link offers its preview: taken off where it is built, asked for where it is carried', () => {
    const here = seat(world(), [])
    expect(here.previews.get().chip).toBeNull()
    const { ann } = world()
    const text = 'see https://a.example/page'
    ann.account.store.setState(s => ({
      me: s.me ?? ({ ...user('ann'), servers: [] } as never),
      settings: { ...s.settings, asset_previews: true },
    }))
    if (hosted) ann.account.store.setState({ drafts: { [mainKey()]: text } })
    else ann.app?.useP2p.setState({ drafts: { [mainKey()]: text } } as never)
    expect(here.state.get().text).toBe(text)
    if (hosted) {
      expect(here.previews.get()).toEqual({ chip: 'remove', busy: false })
      here.togglePreview()
      expect(here.previews.get().chip).toBe('add')
      here.togglePreview()
      expect(here.previews.get().chip).toBe('remove')
      return
    }
    expect(here.previews.get()).toEqual({ chip: 'add', busy: false })
    ann.account.store.setState({ previewMode: 'off' })
    expect(here.previews.get().chip).toBeNull()
    ann.account.store.setState({ previewMode: 'always' })
    expect(here.previews.get().chip).toBe('remove')
    here.togglePreview()
    expect(here.previews.get().chip).toBe('add')
    ann.account.store.setState({
      settings: { ...ann.account.store.getState().settings, asset_previews: false },
    })
    expect(here.previews.get().chip).toBeNull()
  })

  test('a draft that answers a message says whom, and whether they are pinged', () => {
    const calls: unknown[][] = []
    const thread = seat(world(), calls, 'thread')
    const { replying } = thread.state.get()
    expect(thread.state.get().replying).toBe(replying)
    expect(replying?.to.kind).toBe(hosted ? 'account' : 'named')
    expect(replying?.mention).toBe(true)
    expect(replying?.against).toBeNull()
    thread.toggleReplyMention()
    expect(calls).toEqual([hosted ? ['ping', threadKey()] : ['ping']])
    const html = renderToStaticMarkup(
      <AccountProvider session={world().ann.account}>
        <P2pProvider identity={world().ann.app}>
          <PlaceProvider place={world().ann.place}>
            <ReplyBar list="thread" />
            <ReplyBar list="main" />
          </PlaceProvider>
        </P2pProvider>
      </AccountProvider>
    )
    expect(html.match(/Replying to/g)?.length).toBe(1)
    expect(html).toContain('aria-label="Cancel reply"')
    expect(html).toContain('aria-pressed="true"')
    expect(html).not.toContain('data-reply-override')
  })

  test('a reply that goes against what its author asked says which way', () => {
    const thread = seat(world(), [], 'thread', 'no_mention')
    expect(thread.state.get().replying?.against).toBe('no_mention')
    const html = renderToStaticMarkup(
      <AccountProvider session={world().ann.account}>
        <P2pProvider identity={world().ann.app}>
          <PlaceProvider place={world().ann.place}>
            <ReplyBar list="thread" />
          </PlaceProvider>
        </P2pProvider>
      </AccountProvider>
    )
    expect(html).toContain('data-reply-override="no_mention"')
    expect(html).toContain(OVERRIDE_LINES.no_mention)
  })

  test('a reply as its author asked says nothing more', () => {
    const thread = seat(world(), [], 'thread', 'mention')
    expect(thread.state.get().replying).toMatchObject({ mention: true, against: null })
  })

  test('the draft, the last edit and the reply change on the side of the place', () => {
    const calls: unknown[][] = []
    const thread = seat(world(), calls, 'thread')
    thread.setText('later')
    expect(thread.editLast()).toBe(true)
    thread.cancelReply()
    expect(calls).toEqual([
      ['draft', threadKey(), 'later'],
      ['edit', threadKey()],
      hosted ? ['cancel', threadKey()] : ['cancel'],
    ])
  })

  test('a list asked to take the focus says so, and only that list', () => {
    const { ann } = world()
    const main = seat(world(), [])
    const thread = seat(world(), [], 'thread')
    expect(main.state.get().focus).toBe(0)
    const key = main.state.get().key as string
    if (hosted) ann.account.store.setState({ composerFocus: { key, n: 3 } })
    else ann.app?.useP2p.setState({ composerFocus: { key, n: 3 } })
    expect(main.state.get().focus).toBe(3)
    expect(thread.state.get().focus).toBe(0)
    if (hosted) return
    ann.app?.p2pDm.startReply(key, 'e6')
    expect(main.state.get().focus).toBe(4)
  })

  test('leaving an edit asks its list to take the focus', () => {
    const { ann } = world()
    const main = seat(world(), [])
    const key = main.state.get().key as string
    const before = main.state.get().focus
    if (hosted) {
      ann.account.store.setState({ editing: { key, id: 1, text: 'x', focus: 1 } })
      ann.account.store.getState().cancelEdit(true)
    } else {
      ann.app?.useP2p.setState({ editing: { room: key, id: 'e6', text: 'x', focus: 1 } })
      ann.app?.p2pDm.cancelEdit(true)
    }
    expect(main.state.get().focus).toBe(before + 1)
    if (hosted) return
    ann.app?.useP2p.setState({ editing: { room: key, id: 'e6', text: 'x', focus: 1 } })
    ann.app?.p2pDm.cancelEdit()
    expect(main.state.get().focus).toBe(before + 1)
  })

  test('a forward sent from a list goes to that list of the place', () => {
    const main = seat(world(), []).forwardTo.get()
    const thread = seat(world(), [], 'thread').forwardTo.get()
    expect(main?.destination.kind).toBe(hosted ? 'instance' : 'p2p')
    expect(main?.textOnly).toBe(false)
    expect(thread?.key).not.toBe(main?.key)
    if (hosted) expect([main?.key, thread?.key]).toEqual([mainKey(), threadKey()])
    else expect(main?.destination).toMatchObject({ room: world().room })
  })

  test('typing is said as often as the place wants it', () => {
    const calls: unknown[][] = []
    const main = seat(world(), calls)
    const key = mainKey()
    main.typing(key, true)
    main.typing(key, true)
    main.typing(key, false)
    expect(calls).toEqual(
      hosted
        ? [
            ['typing', key, true],
            ['typing', key, true],
            ['typing', key, false],
          ]
        : [
            ['typing', key, true],
            ['typing', key, false],
          ]
    )
  })

  test('who types in a list is named above its composer, and only there', () => {
    const main = seat(world(), [])
    const thread = seat(world(), [], 'thread')
    const { ann } = world()
    const key = mainKey()
    expect(main.typers.get().names).toEqual([])
    if (hosted)
      ann.account.store.setState({
        typingOn: true,
        typing: { [key]: { bob: { name: 'Bob', until: Number.MAX_SAFE_INTEGER } } },
      })
    else if (kind === 'p2pRoom') ann.app?.useP2p.setState({ serverTyping: { [key]: ['B'] } })
    else
      ann.app?.useP2p.setState({
        contacts: [{ ik: 'B', name: 'Bob', state: 'mutual' }] as never,
        chat: { room: world().room, ch: null, peer: 'B', messages: [] } as never,
        typing: { [key]: ['B', 'C'] },
      })
    const typers = main.typers.get()
    expect(main.typers.get()).toBe(typers)
    expect(typers.names).toHaveLength(1)
    if (kind !== 'p2pRoom') expect(typers.names).toEqual(['Bob'])
    expect(typers.server).toBe(kind === 'hostedServer' ? world().server : null)
    expect(thread.typers.get().names).toEqual([])
    Object.assign(ann.account.store.getInitialState(), ann.account.store.getState())
    if (ann.app) Object.assign(ann.app.useP2p.getInitialState(), ann.app.useP2p.getState())
    const html = renderToStaticMarkup(
      <AccountProvider session={ann.account}>
        <P2pProvider identity={ann.app}>
          <PlaceProvider place={ann.place}>
            <ComposerStatus />
          </PlaceProvider>
        </P2pProvider>
      </AccountProvider>
    )
    expect(html).toContain('data-typing')
    expect(html).toContain('is typing')
    expect(html).toContain('aria-live="polite"')
    expect(html).toContain('data-composer-status')
    if (kind === 'hostedDm' || kind === 'p2pDm') {
      expect(typers.pictures.map(p => p.username)).toEqual([hosted ? 'bob' : 'B'])
      ann.account.store.setState({ typingOn: false })
      expect(main.typers.get().pictures).toEqual([])
      expect(main.typers.get().names).toEqual([])
    }
  })

  test('a text fits by its count and, between identities, by its size', () => {
    const main = seat(world(), [])
    const { max } = main.state.get()
    expect(fits(main, 'a'.repeat(max), max)).toBe(true)
    expect(fits(main, 'a'.repeat(max + 1), max)).toBe(false)
  })

  test('one field draws either side', () => {
    const main = seat(world(), [])
    const { ann } = world()
    const html = renderToStaticMarkup(
      <AccountProvider session={ann.account}>
        <P2pProvider identity={ann.app}>
          <PlaceProvider place={ann.place}>
            <ComposerField
              compose={main}
              listKey={null}
              placeholder={unnamed('Message')}
              slowLeft={0}
              bar={null}
              later={() => null}
              onSend={() => {}}
            />
          </PlaceProvider>
        </P2pProvider>
      </AccountProvider>
    )
    expect(html).toContain('see you at noon')
    expect(html).toContain('aria-label="Emoji"')
    expect(html.match(/data-expression-picker=/g)).toHaveLength(1)
    expect(html).toContain('aria-label="Send"')
  })

  function pendingSend(list: ComposerList) {
    const { ann } = world()
    const calls: unknown[][] = []
    const here = seat(world(), calls, list)
    const key = list === 'main' ? mainKey() : threadKey()
    const sent = Promise.withResolvers<boolean>()
    const send = (to: string) => {
      calls.push(['send', to])
      return sent.promise
    }
    if (ann.app) ann.app.p2pDm.send = send
    else ann.account.store.setState({ drafts: { [key]: 's/noon/lunch/' }, sedEdit: send })
    const text = here.getText()
    here.send(() => {})
    expect(calls.shift()).toEqual(['send', key])
    return { ann, here, calls, key, text, sent }
  }

  test('a successful send or edit clears its own draft after leaving the conversation', async () => {
    for (const list of ['main', 'thread'] as const) {
      const { ann, calls, key, sent } = pendingSend(list)
      if (ann.app) ann.app.useP2p.setState({ chat: null, thread: null })
      else ann.account.store.setState({ view: null, panel: null })
      sent.resolve(true)
      await sent.promise
      expect(calls).toEqual([['draft', key, '']])
    }
  })

  test('a failed send leaves the draft alone', async () => {
    const { calls, sent } = pendingSend('main')
    sent.resolve(false)
    await sent.promise
    expect(calls).toEqual([])
  })

  test('a successful answer after sign-out leaves the draft alone', async () => {
    const { ann, calls, sent } = pendingSend('main')
    ann.account.lifetime.endSession()
    sent.resolve(true)
    await sent.promise
    expect(calls).toEqual([])
  })

  test('matching text in another thread cannot clear a replacement draft', async () => {
    const { ann, here, calls, key, text, sent } = pendingSend('thread')
    if (ann.app)
      ann.app.useP2p.setState(s => ({
        thread: { ...s.thread!, root: 'e7' },
        drafts: { [key]: 'new draft', [mainKey() + '#e7']: text },
      }))
    else
      ann.account.store.setState({
        panel: { kind: 'thread', root: msg(7) },
        drafts: { [key]: 'new draft', t7: text },
      })
    expect(here.getText()).toBe(text)
    sent.resolve(true)
    await sent.promise
    expect(calls).toEqual([])
  })

  if (!hosted)
    test('a late send preserves the preview choice for a new link', async () => {
      const { ann, here, key, sent } = pendingSend('main')
      ann.account.store.setState(s => ({
        previewMode: 'always',
        settings: { ...s.settings, asset_previews: true },
      }))
      ann.app!.useP2p.setState({ drafts: { [key]: 'https://a.example/page' } })
      expect(here.previews.get().chip).toBe('remove')
      here.togglePreview()
      sent.resolve(true)
      await sent.promise
      expect(here.previews.get().chip).toBe('add')
    })

  test('a draft is sent on the side of the place, and held back while slow mode runs', async () => {
    for (const list of ['main', 'thread'] as const) {
      const calls: unknown[][] = []
      const here = seat(world(), calls, list)
      const { ann } = world()
      const key = list === 'main' ? mainKey() : threadKey()
      const text = list === 'main' ? 'see you at noon' : 'in the thread'
      if (hosted)
        ann.account.store.setState({
          sendMessage: (...a: unknown[]) => void calls.push(['send', ...a]),
          sendThreadMessage: (...a: unknown[]) => void calls.push(['reply', ...a]),
        } as never)
      else if (ann.app)
        Object.assign(ann.app.p2pDm, {
          send: async (...a: unknown[]) => {
            calls.push(['send', ...a])
            return true
          },
        })
      here.send(() => calls.push(['keep']))
      await Promise.resolve()
      expect(calls).toEqual([
        hosted
          ? [list === 'main' ? 'send' : 'reply', text, undefined, undefined, [], false]
          : ['send', key, text, [], [], 0],
        ['draft', key, ''],
      ])
      calls.length = 0
      const card = { title: 'Card' }
      expect(here.embeds.get().can).toBe(true)
      here.setEmbeds([card])
      expect(here.embeds.get().held).toEqual([card])
      calls.length = 0
      here.send(() => calls.push(['keep']))
      await Promise.resolve()
      expect(calls[0]).toEqual(
        hosted
          ? [list === 'main' ? 'send' : 'reply', text, undefined, undefined, [card], false]
          : ['send', key, text, [card], [], 0]
      )
      await Promise.resolve()
      expect(here.embeds.get().held).toEqual([])
      if (kind === 'hostedDm' || kind === 'p2pDm') {
        expect(here.state.get().slowSeconds).toBe(0)
        continue
      }
      calls.length = 0
      const { room, server } = world()
      const until = ann.account.time.now() + 30_000
      if (hosted)
        ann.account.store.setState(s => ({
          slowPosts: { 1: { retry: until, sent: 0, interval: 30 } },
          servers: {
            [server]: {
              ...s.servers[server],
              channels: [{ ...textChannel(1), slowmode_seconds: 30 }],
            },
          },
        }))
      else
        ann.app?.useP2p.setState({
          servers: {
            [room]: peerServerView(room, 'B', {
              channels: [
                {
                  id: 'c1',
                  name: 'general',
                  kind: 'text',
                  pos: 0,
                  send: true,
                  exempt: false,
                  slow: 30,
                  perms: ChannelPermBit.ViewChannels,
                  over: {},
                  everyoneSees: true,
                  cat: null,
                  sync: false,
                },
              ],
            }),
          },
          slowUntil: { [mainKey()]: until },
        })
      expect(here.state.get()).toMatchObject({
        slowUntil: until,
        slowSeconds: 30,
        slowExempt: false,
      })
      here.send(() => {})
      await Promise.resolve()
      expect(calls).toEqual([])
      if (hosted) ann.account.store.setState({ slowPosts: {} })
      else ann.app?.useP2p.setState({ slowUntil: {}, servers: {} })
    }
  })

  test('a draft holds files where the place takes them, and one card draws either', () => {
    const calls: unknown[][] = []
    const main = seat(world(), calls)
    const { ann } = world()
    const key = mainKey()
    const file = new File(['x'], 'cat.png', { type: 'image/png' })
    const settings = { ...ann.account.store.getState().settings }
    ann.account.store.setState({
      settings: { ...settings, asset_uploads: true, p2p_attachments: true },
    })
    if (hosted)
      ann.account.store.setState({
        pending: { [key]: { file, spoiler: false, mode: 'server', scope: key } },
        toggleSpoiler: (k: string) => void calls.push(['spoiler', k]),
        setUploadAlt: (k: string, alt: string) => void calls.push(['alt', k, alt]),
      } as never)
    else if (ann.app) {
      ann.app.useP2p.setState({
        attaching: {
          [key]: [
            {
              id: 4,
              file,
              sent: null,
              spoiler: false,
              progress: 0.5,
              hashed: null,
              preview: null,
              error: null,
            },
          ],
        },
      })
      Object.assign(ann.app.p2pFiles, {
        toggleSpoiler: (k: string, id: number) => void calls.push(['spoiler', k, id]),
        setAlt: (k: string, id: number, alt: string) => void calls.push(['alt', k, id, alt]),
      })
    }
    const files = main.files.get()
    expect(main.files.get()).toBe(files)
    expect(files.add).toBe(hosted ? 'one' : 'many')
    expect(hasAttachmentSlot(files)).toBe(!hosted)
    if (hosted) {
      expect(attachDraftText(main, 'the complete paste')).toBeNull()
      expect(main.files.get().held[0].file).toBe(file)
    }
    expect(files.peer).toBe(!hosted)
    expect(files.stuck).toBe(false)
    expect(files.held.map(f => f.file.name)).toEqual(['cat.png'])
    expect(files.held[0].mode).toEqual(hosted ? { now: 'server', switchable: true } : null)
    expect(files.held[0].status).toEqual(hosted ? null : { kind: 'preparing', done: 0.5 })
    const { id } = files.held[0]
    main.toggleSpoiler(id)
    main.describe(id, 'a cat')
    expect(calls).toEqual(
      hosted
        ? [
            ['spoiler', key],
            ['alt', key, 'a cat'],
          ]
        : [
            ['spoiler', key, 4],
            ['alt', key, 4, 'a cat'],
          ]
    )
    expect(seat(world(), [], 'thread').files.get().held).toEqual([])
    Object.assign(ann.account.store.getInitialState(), ann.account.store.getState())
    if (ann.app) Object.assign(ann.app.useP2p.getInitialState(), ann.app.useP2p.getState())
    const html = renderToStaticMarkup(
      <AccountProvider session={ann.account}>
        <P2pProvider identity={ann.app}>
          <PlaceProvider place={ann.place}>
            <ComposerFiles compose={main} />
            <AttachButton compose={main} />
          </PlaceProvider>
        </P2pProvider>
      </AccountProvider>
    )
    expect(html.match(/data-pending-file/g)?.length).toBe(1)
    expect(html).toContain('cat.png')
    // The spoiler and remove actions each need a full touch target in the card's flow.
    const tools =
      html.match(
        /<button[^>]*aria-label="(?:Remove file|Mark as spoiler|Unmark spoiler)"[^>]*>/g
      ) ?? []
    expect(tools).toHaveLength(2)
    for (const control of tools) {
      expect(control).toContain('app-target')
      expect(control).not.toContain('absolute')
    }
    expect(html.match(/<div[^>]*data-pending-file[^>]*>/)?.[0]).not.toMatch(/\sh-\d+/)
    expect(html).toContain('aria-label="Describe this image"')
    expect(html).toContain(hosted ? 'aria-label="Attach a file"' : 'aria-label="Attach files"')
    ann.account.store.setState({
      settings: { ...settings, asset_uploads: false, p2p_attachments: false },
    })
    expect(main.files.get().add).toBeNull()
    expect(hasAttachmentSlot(main.files.get())).toBe(false)
    expect(attachDraftText(main, 'the complete paste')).toBeNull()
    expect(main.files.get().held[0].file).toBe(file)
    expect(main.paste([file])).toBe(false)
  })

  // Ann as a member who may write here, then with `change` on her side of the place.
  const gated = (change: (hostedState: () => Partial<RChatState>) => void, peer: object = {}) => {
    const main = seat(world(), [])
    const { ann, server } = world()
    if (hosted) {
      const mine = { name: server, timed_out_until: undefined as number | undefined }
      const me = { ...user('ann'), servers: [mine] }
      ann.account.store.setState({ me } as never)
      change(() => ({ me: { ...me, servers: [{ ...mine }] } }) as never)
    } else if (ann.app) {
      const state = {
        reader: false,
        elsewhere: false,
        status: 'ready',
        movedAt: null,
        movingAt: null,
        contacts: [{ ik: 'B', name: 'Bob', state: 'mutual' }],
        rooms: { [world().room]: { peer: 'B', full: false } },
        ...(kind === 'p2pDm'
          ? { chat: { room: world().room, ch: null, peer: 'B', messages: [] } }
          : {}),
        ...peer,
      }
      ann.app.useP2p.setState(state as never)
    }
    return main
  }
  const drawn = (main: ReturnType<typeof seat>) => {
    const { account, app } = world().ann
    Object.assign(account.store.getInitialState(), account.store.getState())
    if (app) Object.assign(app.useP2p.getInitialState(), app.useP2p.getState())
    return renderToStaticMarkup(
      <AccountProvider session={world().ann.account}>
        <P2pProvider identity={world().ann.app}>
          <ComposerGate compose={main} list="main" />
        </P2pProvider>
      </AccountProvider>
    )
  }

  test('a private GIF adds one ordinary file without a provider or an implicit send', async () => {
    const main = gated(() => {})
    const { account, app } = world().ann
    const key = mainKey()
    const settings = { ...account.store.getState().settings, gifs: false, asset_uploads: true }
    account.store.setState({ settings })
    const mine = main.files.get().library
    if (!mine) throw new Error('Missing GIF library')
    expect(main.embeds.get().gifs).toBe(false)
    // Keep the real profile-bound handle of the composer with isolated storage for the test.
    Object.assign(mine, openGifLibrary(account, app, memoryRecords()))
    const gif = new Uint8Array([
      ...new TextEncoder().encode('GIF89a'),
      1,
      0,
      1,
      0,
      0x80,
      0,
      0,
      0,
      0,
      0,
      255,
      255,
      255,
      0x2c,
      0,
      0,
      0,
      0,
      1,
      0,
      1,
      0,
      0,
      2,
      2,
      0x44,
      1,
      0,
      0x3b,
    ])
    await mine.add(new File([gif], 'private-filename.gif'))
    const [picked] = (await mine.list()).items
    const received: string[] = []
    if (app) {
      Object.assign(app.p2pFiles, {
        add: (at: string, [file]: File[]) => {
          received.push(at)
          app.useP2p.setState({
            attaching: {
              [at]: [
                {
                  id: 1,
                  file,
                  sent: null,
                  spoiler: false,
                  progress: 0,
                  hashed: null,
                  preview: null,
                  error: null,
                },
              ],
            },
          })
        },
      })
    } else {
      account.store.setState({
        uploadFile: (at: string, file: File) => {
          received.push(at)
          account.store.setState({
            pending: { [at]: { file, spoiler: false, mode: 'server', scope: at } },
          })
        },
      } as never)
    }
    expect(await attachDraftGif(main, threadKey(), mine, picked.id, () => true)).toBe(false)
    expect(received).toEqual([])
    expect(await attachDraftGif(main, key, mine, picked.id, () => true)).toBe(true)
    expect(received).toEqual([key])
    expect(main.getText()).toBe('see you at noon')
    expect(main.files.get().library).toBe(mine)
    const [row] = main.files.get().held
    expect(row.file.name).toBe('animation.gif')
    expect(new Uint8Array(await row.file.arrayBuffer())).toEqual(gif)
    expect((await mine.list()).items[0].used).not.toBeNull()
    if (hosted) {
      expect(await attachDraftGif(main, key, mine, picked.id, () => true)).toBe(false)
      expect(received).toEqual([key])
      expect(main.files.get().held[0].file).toBe(row.file)
    }
    account.store.setState({ settings: { ...settings, gifs: true } })
    expect(main.embeds.get().gifs).toBe(true)
    account.store.setState({
      settings: { ...settings, asset_uploads: false, p2p_attachments: false },
    })
    expect(main.files.get().library).toBeNull()
    expect(await attachDraftGif(main, key, mine, picked.id, () => true)).toBe(false)
    expect(received).toEqual([key])
  })

  test('closing, changing the draft, losing access or rejecting an attachment leaves no recent', async () => {
    const main = gated(() => {})
    const { account, app } = world().ann
    account.store.setState(s => ({ settings: { ...s.settings, asset_uploads: true } }))
    const mine = main.files.get().library
    if (!mine) throw new Error('Missing GIF library')
    let used = 0
    let attachments = 0
    const file = new File(['gif'], 'animation.gif', { type: 'image/gif' })
    Object.assign(mine, {
      attachment: async () => file,
      used: async () => {
        used++
      },
    })
    const compose = {
      ...main,
      attach: () => {
        attachments++
      },
    }
    let live = true
    const pick = () => attachDraftGif(compose, mainKey(), mine, 'id', () => live)
    const closing = pick()
    live = false
    expect(await closing).toBe(false)
    expect(attachments).toBe(0)
    live = true
    expect(await pick()).toBe(false)
    expect(attachments).toBe(1)
    const losing = pick()
    if (app) app.useP2p.setState({ elsewhere: true })
    else account.store.setState({ guest: true } as never)
    expect(await losing).toBe(false)
    expect(attachments).toBe(1)
    expect(used).toBe(0)
  })

  test('files dropped on a conversation go to its draft, and nowhere while its composer is shut', () => {
    gated(() => {})
    const { ann } = world()
    const { account, app, place } = ann
    const settings = { ...account.store.getState().settings }
    const dropped: string[] = []
    account.store.setState({
      settings: { ...settings, asset_uploads: true, p2p_attachments: true },
      uploadFile: (_key: string, file: File) => void dropped.push(file.name),
    } as never)
    if (app)
      Object.assign(app.p2pFiles, {
        add: (_key: string, files: File[]) => void dropped.push(...files.map(f => f.name)),
      })
    const drop = () => {
      let handlers: ReturnType<typeof useFileDrop>['handlers'] | null = null
      function Probe() {
        handlers = useFileDrop({ place }).handlers
        return null
      }
      Object.assign(account.store.getInitialState(), account.store.getState())
      if (app) Object.assign(app.useP2p.getInitialState(), app.useP2p.getState())
      renderToStaticMarkup(
        <AccountProvider session={account}>
          <P2pProvider identity={app}>
            <Probe />
          </P2pProvider>
        </AccountProvider>
      )
      const files = [new File(['x'], 'cat.png', { type: 'image/png' })]
      handlers!.onDrop({
        preventDefault: () => {},
        dataTransfer: { files, types: ['Files'] },
      } as never)
    }
    drop()
    expect(dropped).toEqual(['cat.png'])
    if (hosted) account.store.setState({ guest: true } as never)
    else app?.useP2p.setState({ elsewhere: true })
    drop()
    expect(dropped).toEqual(['cat.png'])
  })

  const writableSeat = () => {
    if (kind !== 'p2pRoom') return gated(() => {})
    const room = world().room
    return gated(() => {}, {
      servers: {
        [room]: peerServerView(room, 'B', {
          channels: [
            {
              id: 'c1',
              name: 'general',
              kind: 'text',
              pos: 0,
              send: true,
              exempt: false,
              perms: ChannelPermBit.ViewChannels | ChannelPermBit.SendMessages,
              over: {},
              everyoneSees: true,
              cat: null,
              sync: false,
            },
          ],
        }),
      },
    })
  }

  test('voice joins the chosen main or thread draft without sending or replacing a file', () => {
    const { account, app, place } = world().ann
    const thread = seat(world(), [], 'thread')
    const main = gated(() => {})
    account.store.setState(s => ({
      settings: { ...s.settings, asset_uploads: true, p2p_attachments: false },
    }))
    const render = (list: ComposerList) => {
      Object.assign(account.store.getInitialState(), account.store.getState())
      if (app) Object.assign(app.useP2p.getInitialState(), app.useP2p.getState())
      return renderToStaticMarkup(
        <AccountProvider session={account}>
          <P2pProvider identity={app}>
            <PlaceProvider place={place}>
              <Composer list={list} />
            </PlaceProvider>
          </P2pProvider>
        </AccountProvider>
      )
    }
    const sent: string[] = []
    account.store.setState({
      sendMessage: () => void sent.push('main'),
      sendThreadMessage: () => void sent.push('thread'),
    } as never)
    if (app) Object.assign(app.p2pDm, { send: async () => void sent.push('peer') })
    for (const list of ['main', 'thread'] as const) {
      const at = list === 'main' ? main : thread
      const key = list === 'main' ? mainKey() : threadKey()
      const other = list === 'main' ? threadKey() : mainKey()
      const html = render(list)
      expect(html).toContain('aria-label="Record voice message"')
      expect(html).not.toContain('Attach recording')
      const text = at.getText()
      const file = new File(['voice'], 'voice-20260101-010101.webm', { type: 'audio/webm' })
      expect(attachDraftRecording(at, other, file)).toBe(false)
      expect(at.files.get().held).toHaveLength(0)
      expect(attachDraftRecording(at, key, file)).toBe(true)
      expect(at.files.get().held[0].file).toBe(file)
      expect(at.getText()).toBe(text)
      expect(sent).toEqual([])
      const pending = render(list)
      expect(pending).toContain('>Voice message</span>')
      expect(pending).toContain('aria-label="Remove file"')
      if (hosted) {
        expect(pending).not.toContain('Record voice message')
        expect(attachDraftRecording(at, key, new File(['other'], 'other.m4a'))).toBe(false)
        expect(at.files.get().held[0].file).toBe(file)
      }
    }
  })

  test('a stale recording cannot attach after file access or write access is withdrawn', () => {
    const main = gated(() => {})
    const { account, app } = world().ann
    const file = new File(['voice'], 'voice-20260101-010101.m4a', { type: 'audio/mp4' })
    const settings = account.store.getState().settings
    account.store.setState({
      settings: { ...settings, asset_uploads: false, p2p_attachments: false },
    })
    expect(attachDraftRecording(main, mainKey(), file)).toBe(false)
    account.store.setState({ settings: { ...settings, asset_uploads: true } })
    if (app) app.useP2p.setState({ elsewhere: true })
    else account.store.setState({ guest: true } as never)
    expect(attachDraftRecording(main, mainKey(), file)).toBe(false)
    expect(main.files.get().held).toHaveLength(0)
  })

  if (kind === 'hostedDm')
    test('a hosted encrypted DM needs room for the sealed recording on the server', () => {
      const main = gated(() => {})
      const { account } = world().ann
      account.store.setState(s => ({
        settings: { ...s.settings, asset_uploads: false, p2p_attachments: true },
        e2ee: {
          ...s.e2ee,
          modes: withLocal(s.e2ee.modes, world().dmId, { encrypt: true, ever: true }),
        },
      }))
      expect(main.files.get().recordingBytes).toBe(0)
      expect(attachDraftRecording(main, mainKey(), new File(['voice'], 'voice.m4a'))).toBe(false)
      account.store.setState(s => ({ settings: { ...s.settings, asset_uploads: true } }))
      expect(main.files.get().recordingBytes).toBeGreaterThan(0)
    })

  test('poll creation follows the destination’s site switch', () => {
    const main = writableSeat()
    const store = world().ann.account.store
    const settings = store.getState().settings
    const before = main.state.get().poll
    store.setState({ settings: { ...settings, polls: false } })
    expect(main.state.get().poll).toBeNull()
    store.setState({ settings })
    expect(main.state.get().poll).toEqual(before)
  })

  test('the field says what it writes to, and one composer draws either side', () => {
    const thread = seat(world(), [], 'thread')
    const main = writableSeat()
    const { to, peer, listKey, poll } = main.state.get()
    expect(main.state.get().to).toBe(to)
    expect(peer).toBe(!hosted)
    expect(listKey).not.toBeNull()
    expect<string | null>(to.hidden).toBe(
      hosted ? (kind === 'hostedDm' ? 'Send a direct message' : null) : 'Send a P2P message'
    )
    if (kind === 'hostedServer' || kind === 'p2pRoom') expect(to.what?.kind).toBe('channel')
    if (kind === 'p2pDm' && to.what?.kind === 'person') expect(nameText(to.what.name)).toBe('Bob')
    expect(thread.state.get().to.what).toEqual({ kind: 'thread' })
    if (!hosted) expect(poll).toMatchObject({ kind: 'peer', key: mainKey(), list: 'main' })
    if (kind === 'hostedServer') expect(poll).toEqual({ kind: 'channel', id: 1 })
    const { account, app } = world().ann
    Object.assign(account.store.getInitialState(), account.store.getState())
    if (app) Object.assign(app.useP2p.getInitialState(), app.useP2p.getState())
    const html = renderToStaticMarkup(
      <AccountProvider session={account}>
        <P2pProvider identity={app}>
          <PlaceProvider place={world().ann.place}>
            <Composer />
          </PlaceProvider>
        </P2pProvider>
      </AccountProvider>
    )
    expect(html).toContain(`data-composer="${hosted ? 'hosted' : 'p2p'}"`)
    // Center a short draft against the taller touch targets. The buttons stay at
    // the bottom of a multiline draft while the tools share one line.
    const row = html.match(/<div[^>]*data-composer-input-row[^>]*>/)?.[0]
    expect(row).toContain('flex-nowrap')
    expect(row).toContain('items-center')
    const input = html.match(/<textarea[^>]*data-composer=[^>]*>/)?.[0]
    expect(html.match(/<div[^>]*data-composer-entry[^>]*>/)?.[0]).toContain('self-center')
    expect(input).toContain('aria-label=')
    expect(html.match(/<span[^>]*data-composer-hint[^>]*>/)?.[0]).toContain('truncate')
    expect(input).toContain('field-sizing:content')
    expect(input).not.toContain('basis-full')
    expect(html).not.toContain('pointer-coarse:-mx-')
    expect(html).toContain('see you at noon')
    expect(html).toContain('aria-label="Send"')
    expect(html.includes('aria-label="Record voice message"')).toBe(
      hasAttachmentSlot(main.files.get()) && main.files.get().recordingBytes !== 0
    )
    expect(html.includes('aria-label="Create poll"')).toBe(main.state.get().poll !== null)
    expect(
      /disabled=""[^>]*aria-label="Create poll"|aria-label="Create poll"[^>]*disabled=""/.test(html)
    ).toBe(false)
    if (kind === 'p2pDm') expect(html).toContain('placeholder="Message Bob')
  })

  const canSchedule = () => {
    const main = gated(() => {})
    const { account, app } = world().ann
    account.store.setState(s => ({ settings: { ...s.settings, scheduled_messages: true } }))
    if (app) Object.assign(app.p2pScheduled, { here: () => true })
    return main
  }

  // Exercise the same draft binding a custom time receives.
  const openCalendar = (compose: Compose): ScheduleSelection => {
    const selections: ScheduleSelection[] = []
    const draft = compose.laterDraft({ pick: save => selections.push(save), busy: false })
    if (!draft) throw new Error('Missing draft')
    if (draft.blocked) return async () => draft.blocked
    draft.pick()
    if (selections.length !== 1) throw new Error('Missing calendar')
    return selections[0]
  }

  test('a custom date belongs to the selected draft within the same list', async () => {
    const main = canSchedule()
    const { account, app } = world().ann
    const save = openCalendar(main)
    const drafts = { [mainKey()]: 'a different message' }
    if (app) app.useP2p.setState({ drafts })
    else account.store.setState({ drafts })
    expect(await save(9000)).toBe(BLOCKED.changed)
    expect(main.getText()).toBe('a different message')
    const next = openCalendar(main)
    main.setEmbeds([{ title: 'Other card' }])
    expect(await next(9000)).toBe(BLOCKED.changed)
  })

  test('saved menu actions cannot jump to a replacement destination', async () => {
    const main = canSchedule()
    const { account, app } = world().ann
    const chosen: string[] = []
    const draft = main.laterDraft({ pick: () => chosen.push('pick'), busy: false })
    expect(draft?.blocked).toBeNull()
    if (app) {
      Object.assign(app.p2pScheduled, {
        add: async () => {
          chosen.push('add')
        },
      })
      app.useP2p.setState({ chat: null })
    } else {
      account.store.setState({
        view: { kind: 'dm', dmId: 999 },
        scheduleDraft: async () => {
          chosen.push('schedule')
        },
        showToast: () => {},
      } as never)
    }
    draft?.pick()
    await draft?.schedule(9000)
    expect(chosen).toEqual([])
  })

  test('closing the switch stops new schedules even through a retained menu', async () => {
    const main = canSchedule()
    const { account, app } = world().ann
    let opened = false
    const save = openCalendar(main)
    const draft = main.laterDraft({
      pick: () => {
        opened = true
      },
      busy: false,
    })
    expect(draft?.blocked).toBeNull()
    if (app) Object.assign(app.p2pScheduled, { here: () => false })
    else account.store.setState(s => ({ settings: { ...s.settings, scheduled_messages: false } }))
    draft?.pick()
    expect(opened).toBe(false)
    expect(await save(9000)).toBe(BLOCKED.off)
    expect(main.getText()).toBe('see you at noon')
  })

  if (hosted)
    test('invite consent authorizes exactly one unchanged schedule', async () => {
      const main = canSchedule()
      const { store } = world().ann.account
      const key = mainKey()
      const invite = 'rci1.abcdefghijklmnopqrstuvw'
      const write = (text: string) =>
        store.setState(s => ({ drafts: { ...s.drafts, [key]: text } }))
      const writes: number[] = []
      const warnings: string[] = []
      const saving = Promise.withResolvers<string | null>()
      store.setState({
        showToast: text => {
          warnings.push(text)
        },
        scheduleDraft: async (_key, at) => {
          writes.push(at)
          return saving.promise
        },
      })
      write(invite)
      await openCalendar(main)(9000)
      const stale = store.getState().confirm!
      write(invite + ' updated')
      stale.action('')
      await Promise.resolve()
      expect(warnings).toContain(BLOCKED.changed)
      expect(writes).toHaveLength(0)
      await openCalendar(main)(10000)
      const replaced = store.getState().confirm!
      await openCalendar(main)(11000)
      const latest = store.getState().confirm!
      replaced.action('')
      latest.action('')
      latest.action('')
      expect(await openCalendar(main)(11000)).toBe(BLOCKED.saving)
      expect(writes).toEqual([11000])
      saving.resolve(null)
      await saving.promise
    })

  test('a draft is scheduled where the place keeps its scheduled messages', async () => {
    const calls: unknown[][] = []
    const main = canSchedule()
    const { ann } = world()
    const key = mainKey()
    if (hosted)
      ann.account.store.setState({
        scheduleDraft: async (k: string, at: number) => {
          calls.push(['later', k, at])
          return null
        },
      } as never)
    else if (ann.app)
      Object.assign(ann.app.p2pScheduled, {
        add: async (k: string, d: { at: number; draft: string }) => {
          calls.push(['later', k, d.at, d.draft])
          return null
        },
        here: () => true,
      })
    const later = main.later.get()
    expect(main.later.get()).toBe(later)
    expect(later.side).toBe(hosted ? 'hosted' : 'device')
    expect(later.ops?.side).toBe(later.side)
    expect(later.notice).toBe(hosted ? `scheduled:${key}` : null)
    expect(await openCalendar(main)(9_000)).toBeNull()
    expect(calls).toEqual([
      hosted ? ['later', key, 9_000] : ['later', key, 9_000, 'see you at noon'],
    ])
    let picked = 0
    const draft = main.laterDraft({ pick: () => void picked++, busy: false })
    expect(draft).toMatchObject({
      side: later.side,
      place: key,
      text: 'see you at noon',
      reply: null,
    })
    draft?.pick()
    expect(picked).toBe(1)
    expect(main.laterDraft({ pick: () => {}, busy: true })?.blocked).not.toBeNull()
  })

  test('the calendar follows the scheduling switch and stays visible with an empty draft', () => {
    const main = seat(world(), [])
    const { account, app, place } = world().ann
    const show = (enabled: boolean) => {
      if (app) Object.assign(app.p2pScheduled, { here: () => enabled })
      account.store.setState(s => ({
        settings: { ...s.settings, scheduled_messages: enabled },
        drafts: {},
      }))
      if (app) {
        app.useP2p.setState({ drafts: {} })
        Object.assign(app.useP2p.getInitialState(), app.useP2p.getState())
      }
      Object.assign(account.store.getInitialState(), account.store.getState())
      expect(main.later.get().stop === null).toBe(enabled)
      return renderToStaticMarkup(
        <AccountProvider session={account}>
          <P2pProvider identity={app}>
            <PlaceProvider place={place}>
              <ComposerField
                compose={main}
                listKey={null}
                placeholder={unnamed('Message')}
                slowLeft={0}
                bar={null}
                later={() => null}
                onSend={() => {}}
              />
            </PlaceProvider>
          </P2pProvider>
        </AccountProvider>
      )
    }
    expect(show(true)).toContain('aria-label="Send later"')
    expect(show(false)).not.toContain('data-send-later')
  })

  if (kind === 'hostedDm')
    test('a held DM cannot be scheduled by an open picker', async () => {
      const main = canSchedule()
      const { ann, dmId } = world()
      const save = openCalendar(main)
      ann.account.store.setState(s => ({
        e2ee: { ...s.e2ee, modes: withLocal(s.e2ee.modes, dmId, { encrypt: true, ever: true }) },
      }))
      expect(main.later.get().stop).toBe(BLOCKED.encrypted)
      expect(await save(9_000)).toBe(BLOCKED.encrypted)
      expect(main.getText()).toBe('see you at noon')
    })

  test('scheduling saves just the selected cards and preserves changes made while it waits', async () => {
    const here = canSchedule()
    const { ann } = world()
    const replies: Array<(value: string | null) => void> = []
    const requests: unknown[] = []
    const save = (cards: unknown) => {
      requests.push(cards)
      return new Promise<string | null>(resolve => replies.push(resolve))
    }
    if (hosted)
      ann.account.store.setState({
        scheduleDraft: (_key: string, _at: number, _shape: unknown, cards: unknown) => save(cards),
      } as never)
    else if (ann.app)
      Object.assign(ann.app.p2pScheduled, {
        add: (_key: string, row: { emb?: unknown }) => save(row.emb),
      })
    const first = [{ title: 'First' }]
    const next = [{ title: 'Next' }]
    here.setEmbeds(first)
    const wait = openCalendar(here)(9_000)
    here.setEmbeds(next)
    expect(await openCalendar(here)(9_000)).toBe(BLOCKED.saving)
    await Promise.resolve()
    expect(requests).toEqual([first])
    replies.shift()!(null)
    expect(await wait).toBeNull()
    expect(here.embeds.get().held).toEqual(next)

    const refused = openCalendar(here)(10_000)
    await Promise.resolve()
    replies.shift()!('Try again')
    expect(await refused).toBe('Try again')
    expect(here.embeds.get().held).toEqual(next)

    const saved = openCalendar(here)(11_000)
    await Promise.resolve()
    replies.shift()!(null)
    expect(await saved).toBeNull()
    expect(here.embeds.get().held).toEqual([])
    expect(requests).toEqual([first, next, next])
  })

  if (!hosted)
    test('a peer save never clears a newer selection of files', async () => {
      const here = canSchedule()
      const app = world().ann.app!
      const key = mainKey()
      let clear = 0
      let saved = 0
      const replace = () => app.useP2p.setState({ attaching: { [key]: [] } })
      Object.assign(app.p2pFiles, {
        stage: async () => [{}],
        clear: () => {
          clear++
        },
      })
      Object.assign(app.p2pScheduled, {
        add: async () => {
          saved++
          replace()
          return null
        },
      })
      const request = openCalendar(here)(9000)
      replace()
      expect(await request).toBe(BLOCKED.changed)
      expect(saved).toBe(0)
      expect(await openCalendar(here)(9000)).toBeNull()
      expect(saved).toBe(1)
      expect(clear).toBe(0)
    })

  test('turning off threads keeps the conversation open and explains the read-only thread', async () => {
    const main = writableSeat()
    const { ann, room } = world()
    const here = featureAt(composer, ann.place)
    if (isUnsupported(here)) throw new Error('missing composer')
    const thread = here.at('thread')
    const dm = kind === 'hostedDm' || kind === 'p2pDm'
    const key = dm ? 'dm_threads' : 'threads'
    if (kind === 'p2pRoom')
      ann.app?.useP2p.setState({
        thread: { room, ch: 'c1', root: 'r1', loading: false, head: null, messages: [] },
      } as never)
    const settings = ann.account.store.getState().settings
    ann.account.store.setState({ settings: { ...settings, [key]: false } })
    const line = dm
      ? 'Threads in DMs are turned off on this site.'
      : 'Threads are turned off on this site.'
    expect(thread.gate.get().then).toEqual({ kind: 'threadsOff', line })
    expect(drawn(thread)).toContain(line)
    expect(await openCalendar(thread)(9000)).toBe(line)
    const drafts = () => ann.app?.useP2p.getState().drafts ?? ann.account.store.getState().drafts
    const before = drafts()
    expect(Object.values(before)).toContain('in the thread')
    thread.send(() => {})
    expect(drafts()).toBe(before)
    expect(main.gate.get().then).toBeNull()
    ann.account.store.setState({ settings: { ...settings, [key]: true } })
    expect(thread.gate.get().then?.kind).not.toBe('threadsOff')
  })

  test('a member who may write has an open composer', () => {
    const main = gated(() => {})
    const gate = main.gate.get()
    expect(main.gate.get()).toBe(gate)
    expect(gate).toEqual({ first: null, until: null, then: null })
    expect(drawn(main)).toBe('')
  })

  if (kind === 'hostedServer' || kind === 'p2pRoom') {
    test('a channel reader sees the disabled message box and attachment control', () => {
      const { ann, room, server } = world()
      const main = gated(() => {}, {
        servers: {
          [room]: peerServerView(room, 'B', {
            channels: [
              {
                id: 'c1',
                name: 'general',
                kind: 'text',
                pos: 0,
                send: false,
                exempt: false,
                perms: ChannelPermBit.ViewChannels,
                over: {},
                everyoneSees: true,
                cat: null,
                sync: false,
              },
            ],
          }),
        },
      })
      if (kind === 'hostedServer') {
        const detail = ann.account.store.getState().servers[server]
        ann.account.store.setState({
          servers: {
            [server]: {
              ...detail,
              channels: [{ ...textChannel(1), my_perms: ChannelPermBit.ViewChannels }],
            },
          },
        })
      }
      expect(main.gate.get().then).toEqual({ kind: 'noSend' })
      const box = drawn(main)
      expect(box).toContain('data-composer-box')
      expect(box).toContain('rounded-hero')
      expect(/<button\b(?=[^>]*aria-label="Attach files")(?=[^>]*\bdisabled\b)/.test(box)).toBe(
        true
      )
      expect(box).toContain('aria-disabled="true"')
      expect(box).toContain('You can&#x27;t send messages in this channel.')
      expect(/<textarea|type="file"/.test(box)).toBe(false)
    })
  }

  test('what holds the composer back is said in its place', () => {
    if (hosted) {
      const main = gated(() => {})
      const { ann, server } = world()
      if (kind === 'hostedDm') {
        const bob = user('bob')
        const asked: unknown[][] = []
        ann.account.store.setState({
          dms: [{ id: world().dmId, other: bob }],
          blocked: { bob: true },
          unblockUser: async (...a: unknown[]) => void asked.push(a),
        } as never)
        expect(main.gate.get().first).toMatchObject({ kind: 'blocked', unblock: true })
        expect(drawn(main)).toContain('data-blocked')
        expect(drawn(main)).toContain('Unblock')
        main.unblock()
        expect(asked).toEqual([[bob.username, bob.display_name]])
        ann.account.store.setState({ blocked: {} } as never)
        expect(main.gate.get().first).toBeNull()
        ann.account.store.setState({ guest: true } as never)
        expect(main.gate.get().first?.kind).toBe('guest')
        expect(drawn(main)).toContain('data-guest-notice')
        return
      }
      ann.account.store.setState({ me: { ...user('ann'), servers: [] } } as never)
      expect(main.gate.get().first).toEqual({ kind: 'join', server, name: server })
      expect(drawn(main)).toContain('data-preview-bar')
      expect(drawn(main)).toContain('Join server')
      const until = Math.floor(Date.now() / 1000) + 600
      const mine = { name: server, timed_out_until: until }
      ann.account.store.setState({ me: { ...user('ann'), servers: [mine] } } as never)
      expect(main.gate.get()).toEqual({ first: null, until: until * 1000, then: null })
      expect(drawn(main)).toContain('data-timed-out')
      return
    }
    const away = gated(() => {}, { elsewhere: true })
    expect(away.gate.get().first).toEqual({ kind: 'elsewhere' })
    const moved = gated(() => {}, { status: 'moved', movedAt: 5 })
    expect(moved.gate.get().first).toEqual({ kind: 'moved', at: 5 })
    if (kind === 'p2pRoom') {
      const { ann, room } = world()
      const joined = (perms: bigint) => ({
        servers: {
          [room]: {
            id: room,
            me: 'join',
            members: [],
            channels: [{ id: 'c1', perms, send: true }],
          },
        },
        thread: { room, ch: 'c1', root: 'r1', loading: false, head: null, messages: [] },
      })
      const seen = ChannelPermBit.ViewChannels + ChannelPermBit.SendMessages
      gated(() => {}, joined(seen))
      const here = featureAt(composer, ann.place)
      if (isUnsupported(here)) throw new Error('a room has a composer')
      const thread = here.at('thread')
      expect(thread.gate.get().then).toEqual({ kind: 'noThreads' })
      expect(drawn(thread)).toContain(NO_THREADS_TEXT)
      ann.app?.useP2p.setState(joined(seen + ChannelPermBit.StartThreads) as never)
      expect(thread.gate.get().then).toBeNull()
    }
    if (kind === 'p2pDm') {
      const alone = gated(() => {}, { contacts: [] })
      expect(alone.gate.get().first).toEqual({ kind: 'noContact' })
      expect(drawn(alone)).toContain('This contact was removed.')
      const blocked = gated(() => {}, { contacts: [{ ik: 'B', name: 'Bob', state: 'blocked' }] })
      expect(blocked.gate.get().first?.kind).toBe('blocked')
      expect(
        /<span>You blocked .*Remove the block to message them again\.<\/span>/.test(drawn(blocked))
      ).toBe(true)
    }
  })
})
