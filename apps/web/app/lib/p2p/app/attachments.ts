import { Serial } from '../../negotiation'
import { keptPic, P2P_NOT_RUNNING } from './pictures'
import type { pictureFiles } from '../../picture_files'
import { altError, altToSend } from '../../alt_text'
import { instanceLabel } from '../../instance_label'
import { writeLocal } from '../../instances'
import { fitContent, LIMITS as EV, type Attachment } from '../content'
import { assemble, EMPTY_VIEW, offText } from '../blobs'
import type { Hashed } from '../hashing'
import { picFiles, parsePic, type P2pPic, type P2pFile } from '../pictures'
import type { PictureScope } from '../picture_gate'
import { cleanFile, DetailsStay, madeHere, type Cleaned } from '../../photo_details'
import { ANIMATION_TYPE, AVATAR_IMAGES } from '../../avatar_images'
import {
  checkedThumb,
  hashFile,
  imageFits,
  previewOf,
  saveName,
  UrlCache,
  type Preview,
} from '../files'
import { kindOf, NEUTRAL_TYPE } from '../../sniff'
import { sharing } from '../../platform'
import type { FileView, PendingFile } from './store'
import type { IdentityScope, P2pParts } from './scope'
import { time } from '../../platform/time'
import type { Cancel } from '../../clock'

// The attachments of a message: as many thumbnails as fit, the last ones dropped first.
export const fitAttachments = (body: string, list: Attachment[]): Attachment[] | null =>
  fitContent({ body, att: list })?.att ?? null

export const TOO_MANY_FILES = 'These files have names too long to send in one message.'

export const FILES_MAX_TEXT = `You can attach up to ${EV.att} files to a message.`

export const PREPARING_TEXT = 'Files are still being prepared.'

export function createAttachmentsPart(
  parts: Pick<P2pParts, 'dms' | 'store' | 'account'>,
  scope: IdentityScope
) {
  const state = parts.store
  const { useP2p, p2pHost, readAuto, autoKey } = state

  // ----- Attachments -----

  function channelTextOnly(key: string) {
    const [room, ch] = key.split('#')[0].split('/')
    return !!ch && useP2p.getState().servers[room]?.channels.some(c => c.id === ch && c.text_only)
  }

  const sizes = new Map<string, number>()

  const fileTimers = new Map<string, Cancel>()

  const recordOf = async (h: string) => {
    const s = await parts.dms.readDb()
    return s ? s.db.get('blobs', h).catch(() => undefined) : Promise.resolve(undefined)
  }

  const refreshFile = async (h: string) => {
    const size = sizes.get(h)
    if (size === undefined) return
    const current = parts.dms.currentSession()
    const remote = await state.reader?.pages?.file(h, size)
    if (!current()) return
    const rec = remote === undefined ? await recordOf(h) : remote
    if (!current() || sizes.get(h) !== size) return
    const v = state.dms ? state.dms.blobs.view(h, size) : { ...EMPTY_VIEW, total: size }
    const paused =
      ((!rec || ('wanted' in rec && !rec.wanted)) &&
        v.state === 'none' &&
        state.dms?.paused.get(h)) ||
      null
    const next: FileView = rec?.done
      ? {
          ...v,
          state: 'done',
          got: size,
          type: rec.type,
          own: rec.own,
          paused: null,
          tooBig: big.has(h),
        }
      : { ...v, own: false, paused }
    if (!rec?.done) dropUrl(h)
    const cur = useP2p.getState().files[h]
    if (cur && JSON.stringify(cur) === JSON.stringify(next)) return
    useP2p.setState(st => ({ files: { ...st.files, [h]: next } }))
  }

  const scheduleFile = (h: string) => {
    if (fileTimers.has(h)) return
    fileTimers.set(
      h,
      time().after(100, () => {
        fileTimers.delete(h)
        void refreshFile(h)
      })
    )
  }

  // Object URLs of stored files shown inline (only of types sniffing allows).
  const urls = new UrlCache(24)

  // Stored images whose header says they are too large to show inline.
  const big = new Set<string>()

  // Object URLs of stored profile picture files.
  const pictureUrls = new UrlCache(64)

  const dropUrl = (h: string) => {
    urls.drop(h)
    pictureUrls.drop(h)
  }

  let pendingSeq = 0

  const setPending = (room: string, fn: (list: PendingFile[]) => PendingFile[]) =>
    useP2p.setState(st => ({
      attaching: { ...st.attaching, [room]: fn(st.attaching[room] ?? []) },
    }))

  const patchPending = (room: string, id: number, patch: Partial<PendingFile>) =>
    setPending(room, list => list.map(p => (p.id === id ? { ...p, ...patch } : p)))

  const clipText = (s: string, chars: number, bytes: number) => {
    let out = Array.from(s).slice(0, chars).join('')
    while (new TextEncoder().encode(out).length > bytes) out = Array.from(out).slice(0, -1).join('')
    return out
  }

  const cleanMime = (t: string) => (/^[\x21-\x7e]{1,127}$/.test(t) ? t : 'application/octet-stream')

  function descriptor(
    file: File,
    hashed: Hashed,
    pv: Preview,
    spoiler: boolean,
    description?: string
  ) {
    const a: Attachment = {
      h: hashed.h,
      size: hashed.size,
      blocks: hashed.blocks.length,
      name: clipText(file.name.trim() || 'file', EV.attName, EV.attNameBytes) || 'file',
      mime: cleanMime(file.type),
    }
    if (spoiler) a.spoiler = true
    if (pv.w) a.w = pv.w
    if (pv.h_px) a.h_px = pv.h_px
    if (pv.dur !== undefined) a.dur = pv.dur
    if (pv.thumb) a.thumb = pv.thumb
    if (pv.th) a.th = pv.th
    const alt = altToSend(description)
    if (alt) a.alt = alt
    return a
  }

  const pictureBlob = async (h: string) => {
    const s = await parts.dms.readDb()
    const blob = s ? await assemble(s.db, h).catch(() => null) : null
    const known = [...AVATAR_IMAGES.types, ANIMATION_TYPE].includes(blob?.type ?? '')
    return blob && known && (await imageFits(blob)) ? blob : null
  }

  // A bulk request schedules a transfer. Wait for its verified last block before reading.
  async function readAvailable(
    file: P2pFile,
    read: () => Promise<Blob | null>,
    outside?: AbortSignal
  ): Promise<Blob | null> {
    const current = parts.dms.currentSession()
    const signal = outside ? AbortSignal.any([scope.resetSignal(), outside]) : scope.resetSignal()
    const available = () => current() && !signal.aborted
    if (!available()) return null
    const blob = await read()
    if (!available()) return null
    if (blob) return blob
    const d = state.dms
    if (!d || p2pHost.textOnly()) return null
    sizes.set(file.h, file.size)
    await d.blobs.download(file)
    if (!available()) return null
    const ready = Promise.withResolvers<boolean>()
    const stop = () => ready.resolve(false)
    const idle = () => time().after(state.limits.bulk.stallMs, stop)
    let cancel = idle()
    let got = 0
    const check = () => {
      const view = useP2p.getState().files[file.h]
      if (!available() || view?.state === 'failed' || view?.state === 'removed') return stop()
      if (view?.state === 'done') return ready.resolve(true)
      if (view && view.got > got) {
        got = view.got
        cancel()
        cancel = idle()
      }
    }
    const off = useP2p.subscribe(check)
    signal.addEventListener('abort', stop, { once: true })
    try {
      await refreshFile(file.h)
      check()
      if (!(await ready.promise) || !available()) return null
      const completed = await read()
      return available() ? completed : null
    } finally {
      off()
      cancel()
      signal.removeEventListener('abort', stop)
    }
  }

  const pictureEdits = new Serial()
  const currentPicture = (key: PictureScope) => {
    if (key === 'identity') return state.node?.pic
    const view = state.servers?.views.view(key.slice(key.indexOf(':') + 1))
    if (!view || view.awaitingAcl || view.me !== 'join') return undefined
    return key.startsWith('about:')
      ? (view.about.pic ?? null)
      : (parsePic(view.profile.rpic) ?? null)
  }

  const p2pFiles = {
    // A tile is shown: keep its state current and ask who has it.
    watch(att: Pick<Attachment, 'h' | 'size'>) {
      sizes.set(att.h, att.size)
      void refreshFile(att.h).then(async () => {
        const d = state.dms
        const v = useP2p.getState().files[att.h]
        if (!d || v?.state === 'done' || p2pHost.textOnly()) return
        await d.blobs.availability(att.h).catch(() => 0)
        void refreshFile(att.h)
      })
    },

    async download(att: Attachment) {
      sizes.set(att.h, att.size)
      const d = state.dms
      if (!d) return
      d.paused.delete(att.h)
      try {
        await d.blobs.download(att)
      } catch (e) {
        p2pHost.toast(e instanceof Error ? e.message : String(e))
      }
      void refreshFile(att.h)
    },

    async cancel(h: string) {
      await state.dms?.blobs.cancel(h).catch(() => {})
      void refreshFile(h)
    },

    // The stored file as a URL, for the passive players only (by its sniffed type). Each call is
    // one tile using it until `unuse`.
    url(h: string): Promise<string | null> {
      return urls.use(h, async () => {
        const s = await parts.dms.readDb()
        const blob = s ? await assemble(s.db, h).catch(() => null) : null
        if (!blob || kindOf(blob.type) === null) return null
        if (kindOf(blob.type) === 'image' && !(await imageFits(blob))) {
          big.add(h)
          void refreshFile(h)
          return null
        }
        return URL.createObjectURL(blob)
      })
    },

    unuse: (h: string) => urls.unuse(h),

    // A profile picture's file is fetched by itself, small as it is; one that can't be fetched
    // now says nothing and the built-in avatar stays.
    async fetchPicture(file: P2pFile) {
      sizes.set(file.h, file.size)
      const d = state.dms
      if (!d || p2pHost.textOnly()) return
      await d.blobs.download(file).catch(() => {})
      void refreshFile(file.h)
    },

    // A stored profile picture file as a URL, when its bytes are an image of a type pictures
    // have. Each call is one avatar using it until `unusePicture`.
    pictureUrl(h: string): Promise<string | null> {
      return pictureUrls.use(h, async () => {
        const blob = await pictureBlob(h)
        return blob ? URL.createObjectURL(blob) : null
      })
    },

    readPicture: (file: P2pFile) => readAvailable(file, () => pictureBlob(file.h)),

    readForExport(file: Attachment, signal: AbortSignal): Promise<Blob | null> {
      return readAvailable(
        file,
        async () => {
          const db = (await parts.dms.readDb())?.db
          if (!db) return null
          const rec = await db.get('blobs', file.h)
          if (!rec?.done) return null
          if (rec.size !== file.size || (rec.file && rec.file.size !== file.size))
            throw new Error('The original file size has changed.')
          const blob = await assemble(db, file.h)
          return blob?.size === file.size ? blob : null
        },
        signal
      )
    },

    unusePicture: (h: string) => pictureUrls.unuse(h),

    pictureScopes: async (h: string) => (await recordOf(h))?.pic ?? [],

    reconcilePictures(scopes: ReadonlyMap<PictureScope, readonly string[]>) {
      const d = state.dms
      const current = parts.dms.currentSession()
      return pictureEdits.run(async () => {
        for (const [key, candidates] of scopes) {
          if (!current() || !d) return
          const live = currentPicture(key)
          if (live !== undefined)
            await d.blobs.releasePicture(
              key,
              picFiles(live).map(f => f.h),
              candidates
            )
        }
      })
    },

    editPicture(
      key: PictureScope,
      source: Awaited<ReturnType<typeof pictureFiles>> | null,
      publish: (pic: P2pPic | null) => Promise<string | null>
    ): Promise<string | null> {
      const current = parts.dms.currentSession()
      const d = state.dms
      return pictureEdits.run(async () => {
        if (!d || !current()) return P2P_NOT_RUNNING
        const candidates = picFiles(currentPicture(key)).map(f => f.h)
        const keeper = {
          async keepPicture(files: readonly Blob[]) {
            const kept: P2pFile[] = []
            for (const file of files.map(madeHere)) {
              const hashed = await hashFile(file)
              candidates.push(hashed.h)
              await d.blobs.putOwn(file, hashed, undefined, key)
              kept.push({ h: hashed.h, size: hashed.size })
            }
            return kept
          },
        }
        try {
          const made = source && (await keptPic(keeper, source, key))
          if (typeof made === 'string') return made
          return current() ? await publish(made) : P2P_NOT_RUNNING
        } finally {
          const live = current() ? currentPicture(key) : undefined
          if (live !== undefined)
            await d.blobs.releasePicture(
              key,
              picFiles(live).map(f => f.h),
              candidates
            )
        }
      })
    },

    // The stored file's URL while it is live (made by `url` and not dropped since).
    liveUrl: (h: string) => urls.current(h),

    thumb: (thumb: string | undefined) => checkedThumb(thumb, state.limits),

    // The size and a small JPEG of a picture, as a message carries them.
    picture: (file: File) => previewOf(file, state.limits.files),

    // Saves a stored file under a safe name, as plain bytes (never opened).
    async save(att: Attachment) {
      const current = parts.dms.currentSession()
      const s = await parts.dms.readDb()
      const blob = s ? await assemble(s.db, att.h).catch(() => null) : null
      if (!current()) return
      if (!blob) return p2pHost.toast('This file is not on this device yet.')
      sharing(scope.owner, current).saveBlob(
        saveName(att.name),
        new Blob([blob], { type: NEUTRAL_TYPE })
      )
    },

    add(room: string, files: File[]) {
      if (p2pHost.textOnly() || channelTextOnly(room) || files.length === 0) return
      const have = useP2p.getState().attaching[room]?.length ?? 0
      const take = files.slice(0, Math.max(0, EV.att - have))
      if (take.length < files.length) p2pHost.toast(FILES_MAX_TEXT)
      for (const file of take) {
        const id = ++pendingSeq
        setPending(room, list => [
          ...list,
          {
            id,
            file,
            sent: null,
            spoiler: false,
            progress: 0,
            hashed: null,
            preview: null,
            error: null,
          },
        ])
        let last = 0
        const hashing = (sent: Cleaned<File>) =>
          hashFile(sent, n => {
            if (n - last < 0.02 && n < 1) return
            last = n
            patchPending(room, id, { progress: n })
          }).then(hashed => patchPending(room, id, { sent, hashed, progress: 1 }))
        cleanFile(file, p2pHost.keepsPhotoDetails())
          .then(hashing)
          .catch((e: unknown) =>
            patchPending(room, id, {
              error: e instanceof DetailsStay ? e.message : "Couldn't read this file",
            })
          )
        void previewOf(file, state.limits.files).then(preview =>
          patchPending(room, id, { preview })
        )
      }
    },

    remove: (room: string, id: number) => setPending(room, list => list.filter(p => p.id !== id)),

    toggleSpoiler: (room: string, id: number) =>
      setPending(room, list => list.map(p => (p.id === id ? { ...p, spoiler: !p.spoiler } : p))),

    setAlt: (room: string, id: number, alt: string) =>
      setPending(room, list => list.map(p => (p.id === id ? { ...p, alt } : p))),

    clear: (room: string) => setPending(room, () => []),

    shareRoom: () => state.dms?.blobs.shareRoom() ?? Promise.resolve(null),

    // Prepare a single authorized file independently of any ordinary draft attachments.
    async keepForwarded(
      room: string,
      source: {
        file: File
        spoiler: boolean
        alt?: string
        available: () => Promise<boolean>
      },
      current: () => boolean
    ): Promise<Attachment | null> {
      const d = state.dms
      if (!d || !current() || p2pHost.textOnly() || channelTextOnly(room)) return null
      const { file, spoiler, alt } = source
      const err = altError(alt ?? '')
      if (err) throw new Error(err)
      const sent = await cleanFile(file, p2pHost.keepsPhotoDetails())
      const [hashed, preview] = await Promise.all([
        hashFile(sent),
        previewOf(file, state.limits.files),
      ])
      if (!current() || !(await source.available()) || !current()) return null
      const att = descriptor(file, hashed, preview, spoiler, alt)
      await d.blobs.putOwn(sent, hashed, room.split('#')[0].split('/')[0])
      return current() ? att : null
    },

    // Keeps the files here and returns them as message attachments; null (with a toast) when they
    // can't go yet.
    async stage(room: string, body: string): Promise<Attachment[] | null> {
      const list = useP2p.getState().attaching[room] ?? []
      const d = state.dms
      if (!list.length || !d) return []
      if (channelTextOnly(room)) {
        p2pHost.toast('Remove the files to send text in this channel.')
        return null
      }
      if (p2pHost.textOnly()) {
        p2pHost.toast(offText(instanceLabel(scope.owner.conn.info, scope.owner.conn.host)))
        return null
      }
      if (list.some(p => p.error)) {
        p2pHost.toast('Remove the files that could not be read.')
        return null
      }
      if (list.some(p => !p.hashed || !p.sent || p.preview === null)) {
        p2pHost.toast(PREPARING_TEXT)
        return null
      }
      const tooLong = list.map(p => altError(p.alt ?? '')).find(e => e !== null)
      if (tooLong) {
        p2pHost.toast(tooLong)
        return null
      }
      const seen = new Set<string>()
      const att: Attachment[] = []
      for (const p of list) {
        const hashed = p.hashed as Hashed
        if (seen.has(hashed.h)) continue
        seen.add(hashed.h)
        att.push(descriptor(p.file, hashed, p.preview ?? {}, p.spoiler, p.alt))
      }
      const fitted = fitAttachments(body, att)
      if (!fitted) {
        p2pHost.toast(TOO_MANY_FILES)
        return null
      }
      try {
        const target = room.split('#')[0].split('/')[0]
        for (const p of list) if (p.sent && p.hashed) await d.blobs.putOwn(p.sent, p.hashed, target)
      } catch (e) {
        p2pHost.toast(e instanceof Error ? e.message : String(e))
        return null
      }
      return fitted
    },

    async usage() {
      const u = state.dms ? await state.dms.blobs.usage().catch(() => null) : null
      useP2p.setState({ fileUsage: u })
      return u
    },

    async clearOlder(days: number) {
      const n = (await state.dms?.blobs.clearOlder(days).catch(() => 0)) ?? 0
      for (const h of sizes.keys()) void refreshFile(h)
      await p2pFiles.usage()
      void parts.account.p2p.refreshStorage()
      return n
    },

    readAuto: () => readAuto(useP2p.getState().account),

    writeAuto(patch: Partial<{ dm: number; server: number; daily: number }>) {
      const user = useP2p.getState().account
      if (!user || !scope.current(user)) return
      writeLocal(scope.scoped(autoKey(user)), JSON.stringify({ v: 1, ...readAuto(user), ...patch }))
    },
  }

  scope.onReset(() => {
    for (const timer of fileTimers.values()) timer?.()
    fileTimers.clear()
    sizes.clear()
    big.clear()
    urls.clear()
    pictureUrls.clear()
  })
  return { scheduleFile, fitAttachments, TOO_MANY_FILES, FILES_MAX_TEXT, PREPARING_TEXT, p2pFiles }
}
