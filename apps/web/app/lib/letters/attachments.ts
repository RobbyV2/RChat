import { cleanFile } from '../photo_details'

export const MAX_FILES = 10
export const MAX_BYTES = 25 * 1024 * 1024

const totalBytes = (files: readonly { size: number }[]) => files.reduce((n, f) => n + f.size, 0)

export function nextFileLimit(files: readonly { size: number }[]) {
  return files.length >= MAX_FILES ? 0 : Math.max(0, MAX_BYTES - totalBytes(files))
}

export function checkAttachments(files: readonly { size: number }[]) {
  if (files.length > MAX_FILES || totalBytes(files) > MAX_BYTES)
    throw new Error('Attach up to 10 files totalling 25 MiB.')
}

// Signed names and types must match the instance's stored upload exactly
// (api/media.rs). Multipart also escapes double quotes in a filename.
function filename(raw: string) {
  const name = raw
    .split(/[/\\]/)
    .at(-1)!
    .replace(/[\p{Cc}\u202a-\u202e\u2066-\u2069]/gu, '')
    .replaceAll('"', "'")
    .trim()
  if (!name || name === '.' || name === '..') return 'file'
  const utf8 = new TextEncoder()
  const bytes = utf8.encode(name)
  if (bytes.length <= 255) return name
  const dot = name.lastIndexOf('.')
  const ext = dot > 0 ? name.slice(dot) : ''
  const suffix = utf8.encode(ext).length <= 16 ? ext : ''
  // Streaming leaves any incomplete UTF-8 character at the cut in the decoder.
  const stem = bytes.subarray(0, 255 - utf8.encode(suffix).length)
  return new TextDecoder().decode(stem, { stream: true }).trimEnd() + suffix
}

export async function letterFile(raw: File, keepDetails: boolean) {
  const name = filename(raw.name)
  const mime = raw.type.split(';', 1)[0].trim().toLowerCase()
  const type =
    mime.length <= 127 && /^[a-z0-9!#$&^_.+-]+\/[a-z0-9!#$&^_.+-]+$/.test(mime)
      ? mime
      : 'application/octet-stream'
  const file =
    raw.name === name && raw.type === type
      ? raw
      : new File([raw], name, { type, lastModified: raw.lastModified })
  // Some runtimes append a charset to File.type even when constructed with
  // a bare media type. The instance always stores the bare type.
  return { file: await cleanFile(file, keepDetails), mime: type }
}
