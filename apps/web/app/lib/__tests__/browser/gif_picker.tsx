import { createRoot } from 'react-dom/client'
import { Composer } from '../../../components/composer'
import { ContextMenu } from '../../../components/context_menu'
import { ManageMyGifs } from '../../../components/gif_library'
import { ApiError, type ScheduleReq } from '../../api'
import { ops } from '../../api/gen'
import { client } from '../../client/client'
import { P2pProvider } from '../../client/p2p_react'
import { AccountProvider } from '../../client/react'
import { withLocal } from '../../e2ee/dm_mode'
import { loadPermissionRules } from '../../perms_load'
import { HostedDm } from '../../place/place'
import { PlaceProvider } from '../../place/react'
import type { DmSummary, ScheduledMessage } from '../../types'
import { reader } from './reader'

// Use real draft storage, file selection, attachment cards, schedule submission
// and menu ownership. The only delivery endpoints are these local recorders.
await loadPermissionRules()
const account = client.shown()
const other = { ...reader, username: 'bob', display_name: 'Bob' }
const dm: DmSummary = {
  id: 2,
  other,
  is_self: false,
  friend: true,
  closed: false,
  last_message_at: null,
  last_message_id: null,
  seal: { on: false, forced: false, own: false, server_forced: false },
}
const place = HostedDm.open(account, dm.id)
const params = new URLSearchParams(location.search)
const asked: string[] = []
const evidence = document.body.dataset
const preview =
  '/api/v1/gifs/file?' +
  new URLSearchParams({
    u: 'https://media.example.org/preview.gif',
    e: '9999999999',
    s: 'a'.repeat(64),
  })
const page = async (q: string) => {
  asked.push(q)
  evidence.queries = JSON.stringify(asked)
  if (params.has('missing'))
    throw new ApiError('GIFs are turned off on this site', 404, {
      error: 'GIFs are turned off on this site',
      reason: { kind: 'off_site', control: 'gifs' },
    })
  const items =
    q === 'cats'
      ? [
          {
            id: 'one',
            title: 'A cat',
            width: 100,
            height: 100,
            preview,
            url: 'https://media.example.org/cat.gif',
          },
        ]
      : []
  return { items, next: null }
}
let nextScheduled = 3
let finishEdit: (error: string | null) => void
const createScheduled = async (req: ScheduleReq): Promise<ScheduledMessage> => {
  evidence.scheduled = JSON.stringify(req)
  return {
    id: nextScheduled++,
    scope: 'd2',
    channel_id: null,
    dm_id: dm.id,
    thread_root_id: null,
    reply_to: null,
    mention_reply: true,
    content: req.content,
    poll: null,
    at: req.at,
    next_at: req.at,
    status: 'waiting',
    error: null,
    place: null,
    created_at: 1,
    updated_at: 1,
    media: req.media_id
      ? { id: req.media_id, filename: 'animation.gif', spoiler: !!req.media_spoiler, alt: null }
      : null,
  }
}
const call = account.api.call.bind(account.api)
Object.assign(account.api, {
  call: (op: unknown, args?: { body?: unknown }) =>
    op === ops.create_scheduled
      ? createScheduled(args?.body as ScheduleReq)
      : call(op as never, args as never),
  searchGifs: page,
  trendingGifs: () => page(''),
  uploadMedia: async (file: File) => {
    evidence.uploaded = JSON.stringify([file.name, file.type, file.size])
    return { id: 'media' }
  },
  createScheduled,
})
account.store.setState(s => ({
  guest: false,
  me: { ...reader, is_site_admin: params.has('admin') },
  dms: [dm],
  view: { kind: 'dm', dmId: dm.id },
  settings: {
    ...s.settings,
    asset_uploads: true,
    p2p_attachments: false,
    scheduled_messages: true,
    gifs: params.has('online'),
  },
  noteTyping: () => {},
  loadScheduled: async () => {},
  editScheduled: () =>
    new Promise<string | null>(resolve => {
      finishEdit = resolve
    }),
  sendMessage: (text: string) => {
    evidence.sent = text
  },
}))

const controls = {
  finishEdit: (error: string | null) => finishEdit(error),
  adminPage: () => account.store.getState().adminPage,
  replace: (text: string) => account.store.getState().setDraft('d2', text),
  noFiles: () =>
    account.store.setState(s => ({
      settings: { ...s.settings, asset_uploads: false, p2p_attachments: false },
    })),
  scheduling: (on: boolean) =>
    account.store.setState(s => ({
      settings: { ...s.settings, scheduled_messages: on },
    })),
  encrypt: () =>
    account.store.setState(s => ({
      e2ee: { ...s.e2ee, modes: withLocal(s.e2ee.modes, dm.id, { encrypt: true, ever: true }) },
    })),
}
declare global {
  interface Window {
    composerFixture: typeof controls
  }
}
window.composerFixture = controls

createRoot(document.body.appendChild(document.createElement('main'))).render(
  <AccountProvider session={account}>
    <P2pProvider identity={null}>
      <PlaceProvider place={place}>
        <Composer />
        <ManageMyGifs />
        <ContextMenu />
      </PlaceProvider>
    </P2pProvider>
  </AccountProvider>
)
