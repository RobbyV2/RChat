import type { Cleaned } from '../photo_details'
import { placeholderOf } from '../picture_files'
import { b64u } from './canonical'
import { hashBlob, type Hashed } from './hashing'
import { thumbBytes } from './blobs'
import { downloadName, GIF_MAX, guessKind, IMAGE_HEAD, imageSize, inlineImageOk } from '../sniff'
import { LIMITS as EV } from './content'
import type { Local } from './limits'
import { time } from '../platform/time'
import { rulesBase } from '../perms_load'
import { postWithCore } from './core_load'

// Browser side of P2P attachments: hashing in a worker, thumbnails made by the sender and
// checked again by the receiver, safe download names and free space.

type Job = { done: (h: Hashed) => void; fail: (e: Error) => void; progress?: (n: number) => void }

let worker: Worker | null = null
let seq = 0
const jobs = new Map<number, Job>()

const hashWorker = () => {
  if (worker) return worker
  const w = new Worker(new URL('./p2p.worker.ts', import.meta.url), { type: 'module' })
  w.onmessage = (e: MessageEvent) => {
    const m = e.data as { id: number; progress?: [number, number]; ok?: Hashed; err?: string }
    const job = jobs.get(m.id)
    if (!job) return
    if (m.progress) return job.progress?.(m.progress[1] ? m.progress[0] / m.progress[1] : 1)
    jobs.delete(m.id)
    if (m.ok) job.done(m.ok)
    else job.fail(new Error(m.err ?? "Couldn't read the file"))
  }
  w.onerror = () => {
    for (const j of jobs.values()) j.fail(new Error("Couldn't read the file"))
    jobs.clear()
    worker = null
  }
  worker = w
  return w
}

// Hashes a file as it leaves this device, off the main thread where there is a worker;
// `progress` gets 0..1.
export const hashFile = (file: Cleaned<Blob>, progress?: (n: number) => void): Promise<Hashed> => {
  if (typeof window === 'undefined' || typeof Worker === 'undefined')
    return hashBlob(file, (d, t) => progress?.(t ? d / t : 1))
  return new Promise((done, fail) => {
    const id = ++seq
    jobs.set(id, { done, fail, progress })
    try {
      postWithCore(hashWorker(), { id, file, base: rulesBase() })
    } catch {
      jobs.delete(id)
      void hashBlob(file, (d, t) => progress?.(t ? d / t : 1)).then(done, fail)
    }
  })
}

export interface Preview {
  thumb?: string
  // The image's ThumbHash (base64url), shown while it loads.
  th?: string
  w?: number
  h_px?: number
  dur?: number
}

// limits.ts `files`: the preview's side and the JPEG qualities tried, how long decoding may take,
// where an image header is looked for (JPEG metadata may come first), the largest image the
// sender's own preview decodes, and the checked thumbnails kept. With `bulk.thumbSide`, the
// largest side a thumbnail may say it has.
export type FileLimits = Pick<Local, 'files' | 'bulk'>

const withTimeout = async <T>(pending: Promise<T>, ms: number) => {
  const timeout = Promise.withResolvers<never>()
  const cancel = time().after(ms, () => timeout.reject(new Error('slow')))
  try {
    return await Promise.race([pending, timeout.promise])
  } finally {
    cancel()
  }
}

const withBitmap = async <T>(
  decoding: Promise<ImageBitmap>,
  ms: number,
  use: (image: ImageBitmap) => T | Promise<T>
) => {
  try {
    return await use(await withTimeout(decoding, ms))
  } finally {
    // The browser may finish decoding after the deadline.
    void decoding.then(
      image => image.close(),
      () => {}
    )
  }
}

const jpegOf = async (
  src: CanvasImageSource,
  w: number,
  h: number,
  lim: Local['files']
): Promise<string | undefined> => {
  const scale = Math.min(1, lim.side / Math.max(w, h))
  const tw = Math.max(1, Math.round(w * scale))
  const th = Math.max(1, Math.round(h * scale))
  for (const q of lim.qualities) {
    let blob: Blob | null
    if (typeof OffscreenCanvas !== 'undefined') {
      const c = new OffscreenCanvas(tw, th)
      const ctx = c.getContext('2d')
      if (!ctx) return undefined
      ctx.drawImage(src, 0, 0, tw, th)
      blob = await c.convertToBlob({ type: 'image/jpeg', quality: q })
    } else {
      const c = document.createElement('canvas')
      c.width = tw
      c.height = th
      const ctx = c.getContext('2d')
      if (!ctx) return undefined
      ctx.drawImage(src, 0, 0, tw, th)
      blob = await new Promise<Blob | null>(r => c.toBlob(r, 'image/jpeg', q))
    }
    if (blob && blob.size <= EV.thumb) return b64u(new Uint8Array(await blob.arrayBuffer()))
  }
  return undefined
}

const mediaMeta = async (file: Blob, kind: 'video' | 'audio', lim: Local['files']) => {
  const el = document.createElement(kind)
  const url = URL.createObjectURL(file)
  try {
    const { promise, resolve, reject } = Promise.withResolvers<Preview>()
    el.preload = 'metadata'
    el.muted = true
    el.onerror = () => reject(new Error('no media'))
    el.onloadedmetadata = () => {
      el.onloadedmetadata = null
      const dur = Number.isFinite(el.duration) ? Math.round(el.duration * 1000) : undefined
      if (kind === 'audio' || !(el instanceof HTMLVideoElement)) return resolve({ dur })
      el.onseeked = () => {
        el.onseeked = null
        const { videoWidth: w, videoHeight: h } = el
        void jpegOf(el, w, h, lim)
          .catch(() => undefined)
          .then(thumb => resolve({ thumb, w: w || undefined, h_px: h || undefined, dur }))
      }
      try {
        el.currentTime = Math.min(0.5, (el.duration || 1) / 2)
      } catch (error) {
        reject(error)
      }
    }
    el.src = url
    return await withTimeout(promise, lim.timeoutMs)
  } finally {
    el.onerror = null
    el.onloadedmetadata = null
    el.onseeked = null
    URL.revokeObjectURL(url)
    el.removeAttribute('src')
    el.load()
  }
}

const dim = (n: number | undefined) =>
  n !== undefined && Number.isSafeInteger(n) && n >= 1 && n <= EV.dims ? n : undefined

// Size, length and a small JPEG preview, made from the file here. What fails is left out.
export const previewOf = async (file: File, lim: Local['files']): Promise<Preview> => {
  const kind = guessKind(file.name) ?? (file.type.startsWith('image/') ? 'image' : null)
  try {
    if (kind === 'image' && typeof createImageBitmap !== 'undefined') {
      // The size from the header first: an image too large to decode safely gets no preview,
      // and the rest is decoded straight to thumbnail size.
      const size = imageSize(new Uint8Array(await file.slice(0, lim.headBytes).arrayBuffer()))
      if (!size || size.w < 1 || size.h < 1 || size.w * size.h > lim.previewPixels) return {}
      const scale = Math.min(1, lim.side / Math.max(size.w, size.h))
      const thumb = await withBitmap(
        createImageBitmap(file, {
          resizeWidth: Math.max(1, Math.round(size.w * scale)),
          resizeHeight: Math.max(1, Math.round(size.h * scale)),
          resizeQuality: 'medium',
        }),
        lim.timeoutMs,
        bmp => jpegOf(bmp, bmp.width, bmp.height, lim).catch(() => undefined)
      )
      const th = await placeholderOf(file)
      return { thumb, w: dim(size.w), h_px: dim(size.h), ...(th ? { th } : {}) }
    }
    if (kind === 'video' || kind === 'audio') {
      const p = await mediaMeta(file, kind, lim)
      return { ...p, w: dim(p.w), h_px: dim(p.h_px) }
    }
  } catch {
    // No preview; the file still goes.
  }
  return {}
}

const thumbUrls = new Map<string, Promise<string | null>>()

// A sender's thumbnail is only shown after it checks out here: JPEG bytes of at most 6 KiB whose
// header says at most 1024 px a side (checked before anything is decoded), which the browser
// then decodes, scaled down, as an image. Cached per thumbnail.
export const checkedThumb = (
  thumb: string | undefined,
  lim: FileLimits
): Promise<string | null> => {
  if (!thumb) return Promise.resolve(null)
  const hit = thumbUrls.get(thumb)
  if (hit) return hit
  const run = (async () => {
    const t = thumbBytes(thumb, lim.bulk)
    if (!t || typeof createImageBitmap === 'undefined') return null
    const blob = new Blob([t.bytes as BlobPart], { type: 'image/jpeg' })
    try {
      const scale = Math.min(1, lim.files.side / Math.max(t.w, t.h))
      const ok = await withBitmap(
        createImageBitmap(blob, {
          resizeWidth: Math.max(1, Math.round(t.w * scale)),
          resizeHeight: Math.max(1, Math.round(t.h * scale)),
          resizeQuality: 'low',
        }),
        3000,
        bmp => bmp.width > 0 && bmp.height > 0
      )
      return ok ? URL.createObjectURL(blob) : null
    } catch {
      return null
    }
  })()
  thumbUrls.set(thumb, run)
  if (thumbUrls.size > lim.files.thumbUrls) {
    const [old] = thumbUrls.keys()
    const p = thumbUrls.get(old)
    thumbUrls.delete(old)
    void p?.then(u => u && URL.revokeObjectURL(u))
  }
  return run
}

// Extensions a saved file may keep; anything else is saved as `.bin`, so a received file can't
// pass for a program or a web page.
const SAFE_EXT = new Set([
  'png',
  'jpg',
  'jpeg',
  'gif',
  'webp',
  'avif',
  'mp4',
  'm4v',
  'webm',
  'mp3',
  'ogg',
  'oga',
  'opus',
  'wav',
  'weba',
  'm4a',
  'flac',
  'txt',
  'md',
  'csv',
  'json',
  'log',
  'pdf',
  'zip',
  '7z',
  'tar',
  'gz',
  'xz',
  'rar',
  'doc',
  'docx',
  'xls',
  'xlsx',
  'ppt',
  'pptx',
  'odt',
  'ods',
  'odp',
  'epub',
  'rtf',
  'mkv',
  'mov',
  'heic',
])

export const saveName = (name: string) => {
  const clean = downloadName(name)
  const m = /^(.*)\.([^.]+)$/.exec(clean)
  if (!m || !m[1]) return `${clean}.bin`
  const ext = m[2].toLowerCase()
  return SAFE_EXT.has(ext) ? clean : `${m[1]}.bin`
}

// Bytes this site may still store, or null when the browser doesn't say.
// A stored image is shown inline only when its header says it is small enough to decode safely
// (sniff.ts inlineImageOk); otherwise it stays a file to save. Nothing is decoded here.
export const imageFits = async (blob: Blob) => {
  try {
    const gif = blob.type === 'image/gif'
    if (gif && blob.size > GIF_MAX) return false
    const n = gif ? blob.size : Math.min(blob.size, IMAGE_HEAD)
    return inlineImageOk(new Uint8Array(await blob.slice(0, n).arrayBuffer()))
  } catch {
    return false
  }
}

export const storageSpace = async (): Promise<{ free: number; quota: number } | null> => {
  try {
    const est = await navigator.storage?.estimate?.()
    if (!est || est.quota === undefined) return null
    return { free: Math.max(0, est.quota - (est.usage ?? 0)), quota: est.quota }
  } catch {
    return null
  }
}

export const freeSpace = async (): Promise<number | null> => (await storageSpace())?.free ?? null

// Object URLs of files shown inline, newest last: past `max`, the oldest that nothing on screen
// uses is revoked; one in use stays until its last user lets go.
export class UrlCache {
  private urls = new Map<string, Promise<string | null>>()
  private refs = new Map<string, number>()
  private made = new Map<string, string | null>()

  constructor(
    private max: number,
    private revoke: (url: string) => void = u => URL.revokeObjectURL(u)
  ) {}

  // `make` runs once per file until it is dropped; each call is one user until `unuse`.
  use(h: string, make: () => Promise<string | null>) {
    let hit = this.urls.get(h)
    if (hit) this.urls.delete(h)
    else {
      const made = make()
      hit = made
      void made.then(
        url => this.urls.get(h) === made && this.made.set(h, url),
        () => {}
      )
    }
    this.urls.set(h, hit)
    this.refs.set(h, (this.refs.get(h) ?? 0) + 1)
    this.trim()
    return hit
  }

  unuse(h: string) {
    const n = (this.refs.get(h) ?? 0) - 1
    if (n > 0) this.refs.set(h, n)
    else this.refs.delete(h)
    this.trim()
  }

  // The file is gone: its URL goes, in use or not.
  drop(h: string) {
    const u = this.urls.get(h)
    if (!u) return
    this.urls.delete(h)
    this.made.delete(h)
    void u.then(x => x && this.revoke(x))
  }

  // The file's URL while it is live: made and not dropped since.
  current(h: string) {
    return this.made.get(h) ?? null
  }

  clear() {
    for (const h of this.urls.keys()) this.drop(h)
    this.refs.clear()
  }

  private trim() {
    for (const h of [...this.urls.keys()]) {
      if (this.urls.size <= this.max) return
      if (!this.refs.get(h)) this.drop(h)
    }
  }
}
