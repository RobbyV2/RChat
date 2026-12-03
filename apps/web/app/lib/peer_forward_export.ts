import { keepsPhotoDetails } from './photo_details'
import { altToSend } from './alt_text'
import { ask, sendTo } from './asks'
import type { SendOpts } from './api'
import { refusalOf } from './api_errors'
import { client } from './client/client'
import type { AccountSession } from './client/session'
import { forwardReceiptKey, type ForwardClip } from './forward'
import { clipAllowed, peerClipFiles } from './forward_viewing'
import { limitsOf, tooLargeText } from './instance_limits'
import { LIMITS, type Attachment } from './p2p/content'
import { int, jsonOr, lit, obj, record, str } from './schema'
import { sessionStore } from './settings'
import { composer } from './place/composer'
import { featureAt, isUnsupported } from './place/feature'
import { HostedDm, HostedServer } from './place/place'
import { threadKey, viewKey, type View } from './view'

const missing = 'The original attachment is unavailable.'

// The hosted API claims one upload per message. Keep the receipt for each acknowledged
// post and the single-use upload for the next one while this copied message is open.
interface Progress {
  session: AbortSignal
  sent: number
  uploaded?: string
}
const receipts = new WeakMap<ForwardClip, Map<string, Progress>>()
const sending = new WeakSet<ForwardClip>()
const tabReceipt = obj({
  v: lit(1),
  source: str(),
  places: record(
    obj({
      sent: int({ min: 0, max: LIMITS.att }),
      uploaded: str({ min: 1, max: 128 })
        .refine(id => /^[A-Za-z0-9_-]+$/.test(id), 'an upload id')
        .optional(),
    })
  ),
})

type Post = (body: string, prepare: () => Promise<SendOpts>) => Promise<void>

export async function exportPeerFiles(
  account: AccountSession,
  clip: ForwardClip,
  view: View,
  thread: number | null,
  username: string,
  session: AbortSignal,
  shown: number,
  post: Post,
  outside?: AbortSignal
): Promise<boolean> {
  const source = clip.source
  if (sending.has(clip)) return false
  if (!source || source.kind === 'channel' || !clip.ev) throw new Error(missing)
  const peer = account.identities.get(source.identity)
  if (!peer?.isCurrent()) throw new Error(missing)
  const parent = viewKey(view)
  const key = thread === null ? parent : threadKey(thread)
  const place = view.kind === 'channel' ? `c:${view.channelId}` : `d:${view.dmId}`
  const destination =
    view.kind === 'channel'
      ? HostedServer.open(account, view.server)
      : HostedDm.open(account, view.dmId)
  const surface = featureAt(composer, destination)
  if (isUnsupported(surface)) throw new Error(surface.line)
  const compose = surface.at(thread === null ? 'main' : 'thread')
  let selected: readonly Attachment[] = []
  const stopped = new AbortController()
  const signal = AbortSignal.any([session, stopped.signal, ...(outside ? [outside] : [])])

  const check = () => {
    signal.throwIfAborted()
    const s = account.store.getState()
    if (
      client.shownVersion() !== shown ||
      !client.canWritePage(account) ||
      s.guest ||
      s.me?.username !== username ||
      s.forwardClip !== clip ||
      !s.view ||
      viewKey(s.view) !== parent ||
      (thread !== null &&
        (s.panel?.kind !== 'thread' ||
          s.panel.root.id !== thread ||
          (view.kind === 'channel'
            ? s.panel.root.channel_id !== view.channelId
            : s.panel.root.dm_id !== view.dmId)))
    )
      throw new DOMException('The destination changed', 'AbortError')
    if (
      !peer.isCurrent() ||
      account.identities.get(source.identity) !== peer ||
      !clipAllowed(s, clip, account)
    )
      throw new Error(missing)
    if (compose.forwardTo.get()?.key !== key) throw new Error("You can't forward messages here.")
    const exists =
      view.kind === 'channel'
        ? s.servers[view.server]?.channels.some(c => c.id === view.channelId)
        : s.dms.some(dm => dm.id === view.dmId)
    const gate = compose.gate.get()
    if (!exists || gate.first || gate.then || (gate.until ?? 0) > account.time.now())
      throw new Error("You can't send messages here.")
    if (!s.settings.asset_uploads || !compose.files.get().add)
      throw new Error("You can't upload files here.")
    const max = limitsOf(s.instance).upload_bytes
    if (selected.some(file => file.size > max)) throw new Error(tooLargeText(max))
  }
  const watch = () => {
    if (!signal.aborted) {
      try {
        check()
      } catch (error) {
        stopped.abort(error)
      }
    }
  }
  const authorize = async () => {
    check()
    const files = await peerClipFiles(account, clip)
    selected = files ?? []
    check()
    if (!files?.length) throw new Error(missing)
    return files
  }

  const off = [
    account.store.subscribe(watch),
    client.subscribe(watch),
    peer.useP2p.subscribe(watch),
  ]
  sending.add(clip)
  const places = receipts.get(clip) ?? new Map<string, Progress>()
  receipts.set(clip, places)
  const slot = forwardReceiptKey(account.conn, username)
  // One signed row, on one identity and one site. A fresh copy or a discard clears the slot.
  const origin = JSON.stringify([account.conn.origin, peer.localId, clip.ev])
  const saved = jsonOr(sessionStore.getItem(slot), tabReceipt, null)
  const durable = saved?.source === origin ? saved.places : {}
  let progress = places.get(key)
  if (!progress || progress.session !== session) {
    progress = { session, ...(durable[key] ?? { sent: 0 }) }
    places.set(key, progress)
  }
  const keep = (state: Progress) => {
    if (session.aborted || account.store.getState().forwardClip !== clip) return
    durable[key] = { sent: state.sent, uploaded: state.uploaded }
    sessionStore.setItem(slot, JSON.stringify({ v: 1, source: origin, places: durable }))
  }
  try {
    const list = await authorize()
    if (progress.sent > list.length) throw new Error(missing)
    while (progress.sent < list.length) {
      const index = progress.sent
      const original = list[index]
      const receipt = progress
      const liveFile = async (): Promise<Attachment> => {
        const next = (await authorize())[index]
        if (
          !next ||
          next.h !== original.h ||
          next.size !== original.size ||
          next.name !== original.name
        )
          throw new Error(missing)
        return next
      }
      const body = index === 0 ? (clip.body ?? clip.snippet) : ''
      try {
        await post(body, async () => {
          let file = await liveFile()
          if (!receipt.uploaded) {
            const bytes = await peer.p2pFiles.readForExport(file, signal)
            check()
            if (!bytes || bytes.size !== file.size) throw new Error(missing)
            file = await liveFile()
            const upload = new File([bytes], file.name, { type: file.mime })
            const asIs = keepsPhotoDetails(account.conn, account.store.getState().me?.username)
            receipt.uploaded = (
              await sendTo(account, ask.uploadMedia(upload, place, { keep: asIs, signal }))
            ).id
            keep(receipt)
            file = await liveFile()
          }
          return {
            media_id: receipt.uploaded,
            media_spoiler: !!file.spoiler,
            media_alt: altToSend(file.alt),
          }
        })
      } catch (error) {
        if (signal.aborted) throw signal.reason
        const why = refusalOf(error)
        // Only this operation knows the upload id. A repeated post can find the first
        // one already committed if the original response was lost.
        if (
          !receipt.uploaded ||
          why.status !== 400 ||
          why.message !== 'This file is already attached to a message'
        ) {
          if (why.status === 400 && why.message === 'Unknown media') {
            delete receipt.uploaded
            keep(receipt)
          }
          throw error
        }
      }
      delete receipt.uploaded
      receipt.sent++
      keep(receipt)
    }
    return true
  } catch (error) {
    if (signal.aborted) throw signal.reason
    if (progress.sent)
      throw new Error(
        `Sent ${progress.sent} file${progress.sent === 1 ? '' : 's'}. ${refusalOf(error).message}`,
        { cause: error }
      )
    throw error
  } finally {
    for (const unsubscribe of off) unsubscribe()
    sending.delete(clip)
  }
}
