// Files of encrypted messages: sealed on the sending device in 64 KiB chunks under a key of
// their own, which travels with the real name and type inside the message.
import { sha256 } from '../crypto/hash'
import type { Cleaned } from '../photo_details'
import { int, lit, num, obj, opt, str, type Infer } from '../schema'
import { b64u, cat, hex, lp, u32, u8, unb64u } from './bytes'

export const FILE_CHUNK = 65_536
const TAG = 16
export const THUMB_MAX = 8 * 1024

export const FILE_KEY = obj({
  media_id: opt(str({ max: 64 })),
  p2p_sha256: opt(str({ max: 64 })),
  key: str({ max: 64 }),
  prefix: str({ max: 16 }),
  chunk: lit(FILE_CHUNK),
  size: int({ min: 0 }),
  sha256: str({ max: 64 }),
  name: str({ max: 255 }),
  mime: str({ max: 255 }),
  w: opt(int({ min: 1 })),
  h: opt(int({ min: 1 })),
  duration: opt(num()),
  thumb: opt(str({ max: 12_000 })),
})
export type FileKey = Infer<typeof FILE_KEY>

export const fileAad = (index: number, last: boolean) =>
  cat(lp('rchat file v1'), u32(index), u8(last ? 1 : 0))

const nonceOf = (prefix: Uint8Array, index: number) => cat(prefix, u32(index))

export const fileChunks = (size: number) => Math.max(1, Math.ceil(size / FILE_CHUNK))

// Only whole sealed chunks fit in a server upload, including each chunk's tag.
export const sealedFileCapacity = (uploadBytes: number) =>
  Math.floor(uploadBytes / (FILE_CHUNK + TAG)) * FILE_CHUNK

const aes = (key: Uint8Array, use: 'encrypt' | 'decrypt') =>
  crypto.subtle.importKey('raw', new Uint8Array(key), 'AES-GCM', false, [use])

const gcm = (prefix: Uint8Array, index: number, last: boolean) => ({
  name: 'AES-GCM',
  iv: new Uint8Array(nonceOf(prefix, index)),
  additionalData: new Uint8Array(fileAad(index, last)),
})

// `data`, zero-padded to a multiple of 64 KiB and sealed chunk by chunk.
export async function sealBytes(
  key: Uint8Array,
  prefix: Uint8Array,
  data: Uint8Array
): Promise<Uint8Array<ArrayBuffer>> {
  const n = fileChunks(data.length)
  const k = await aes(key, 'encrypt')
  const out = new Uint8Array(n * (FILE_CHUNK + TAG))
  for (let i = 0; i < n; i++) {
    const chunk = new Uint8Array(FILE_CHUNK)
    chunk.set(data.subarray(i * FILE_CHUNK, (i + 1) * FILE_CHUNK))
    const sealed = await crypto.subtle.encrypt(gcm(prefix, i, i + 1 === n), k, chunk)
    out.set(new Uint8Array(sealed), i * (FILE_CHUNK + TAG))
  }
  return out
}

// The `size` real bytes of a file sealed by `sealBytes`; null when any chunk doesn't open.
export async function openBytes(
  key: Uint8Array,
  prefix: Uint8Array,
  sealed: Uint8Array,
  size: number
): Promise<Uint8Array<ArrayBuffer> | null> {
  const n = fileChunks(size)
  const step = FILE_CHUNK + TAG
  if (sealed.length !== n * step) return null
  const k = await aes(key, 'decrypt')
  const out = new Uint8Array(n * FILE_CHUNK)
  try {
    for (let i = 0; i < n; i++) {
      const plain = await crypto.subtle.decrypt(
        gcm(prefix, i, i + 1 === n),
        k,
        sealed.slice(i * step, (i + 1) * step)
      )
      out.set(new Uint8Array(plain), i * FILE_CHUNK)
    }
  } catch {
    return null
  }
  if (out.subarray(size).some(b => b !== 0)) return null
  return out.slice(0, size)
}

// Seals `file`; its key, real name, type and size go into the message.
export async function sealFile(
  file: Cleaned<Blob & { name?: string }>,
  more: { thumb?: Uint8Array | null; w?: number; h?: number } = {},
  random = (n: number) => crypto.getRandomValues(new Uint8Array(n))
): Promise<{ sealed: Blob; key: FileKey }> {
  const data = new Uint8Array(await file.arrayBuffer())
  const key = random(32)
  const prefix = random(8)
  const sealed = await sealBytes(key, prefix, data)
  return {
    sealed: new Blob([sealed], { type: 'application/octet-stream' }),
    key: {
      key: b64u(key),
      prefix: b64u(prefix),
      chunk: FILE_CHUNK,
      size: data.length,
      sha256: hex(sha256(data)),
      name: (file.name || 'file').slice(0, 255),
      mime: (file.type || 'application/octet-stream').slice(0, 255),
      ...(more.w && more.h ? { w: more.w, h: more.h } : {}),
      ...(more.thumb && more.thumb.length <= THUMB_MAX ? { thumb: b64u(more.thumb) } : {}),
    },
  }
}

// The file `k` names, from its sealed bytes; null when it doesn't open or isn't the file sealed.
export async function openFile(sealed: Blob, k: FileKey): Promise<Blob | null> {
  const key = unb64u(k.key)
  const prefix = unb64u(k.prefix)
  if (!key || key.length !== 32 || !prefix || prefix.length !== 8) return null
  const data = await openBytes(key, prefix, new Uint8Array(await sealed.arrayBuffer()), k.size)
  if (!data || hex(sha256(data)) !== k.sha256) return null
  return new Blob([data], { type: k.mime })
}

// The smallest thumbnail that fits: `encode(side, quality)` makes a JPEG at most `side` pixels
// on its longer side; null when none fits.
export async function fitThumb(
  encode: (side: number, quality: number) => Promise<Uint8Array | null>
): Promise<Uint8Array | null> {
  for (const [side, quality] of [
    [160, 0.7],
    [128, 0.6],
    [96, 0.5],
    [64, 0.4],
  ] as const) {
    const made = await encode(side, quality)
    if (made && made.length <= THUMB_MAX) return made
  }
  return null
}

// The size of an image file and a small JPEG of it, made on this device; null for other files
// or where images can't be drawn.
export async function imageFacts(
  file: Blob
): Promise<{ thumb: Uint8Array | null; w: number; h: number } | null> {
  if (
    !file.type.startsWith('image/') ||
    typeof createImageBitmap !== 'function' ||
    typeof OffscreenCanvas === 'undefined'
  )
    return null
  let image: ImageBitmap
  try {
    image = await createImageBitmap(file)
  } catch {
    return null
  }
  const { width: w, height: h } = image
  const thumb = await fitThumb(async (side, quality) => {
    const scale = Math.min(1, side / Math.max(w, h))
    const canvas = new OffscreenCanvas(
      Math.max(1, Math.round(w * scale)),
      Math.max(1, Math.round(h * scale))
    )
    canvas.getContext('2d')?.drawImage(image, 0, 0, canvas.width, canvas.height)
    const blob = await canvas.convertToBlob({ type: 'image/jpeg', quality })
    return new Uint8Array(await blob.arrayBuffer())
  }).catch(() => null)
  image.close()
  return { thumb, w, h }
}
