import type { MediaRef } from '../api/gen'
import { ask, asked, ops } from '../asks'

// Shared rooms use a fixed notice until this instance has a copy. Other
// removed attachments can still carry the sender's original filename.
const unavailable = 'File unavailable on the local copy'
export function sharedFileNotice(media: MediaRef) {
  return media.kind === 'server' &&
    media.removed &&
    media.id === '' &&
    media.filename === unavailable
    ? unavailable
    : null
}

// The server binds this receipt to the uploader and destination. A failed
// send can retry with the same receipt while it is still in the composer.
export type RemoteFile = { file: File; receipt?: string }

export function uploadFile(host: string, channel: number, file: File, signal: AbortSignal) {
  const body = new FormData()
  body.append('file', file, file.name)
  return asked(
    ask.call(ops.remote_upload, { path: { host }, query: { channel }, body, signal }),
    receipt => receipt.id
  )
}

// Only the carrying message id is meaningful on this path. A remote media
// id is never a browser URL or a key in the local instance's media store.
export function downloadFile(host: string, message: number, signal: AbortSignal, max?: number) {
  return asked(ask.call(ops.remote_media, { path: { host, id: message }, signal }), response => {
    if (max === undefined) return response.blob()
    // A preview is bounded even if the remote instance understated the size.
    if (!response.body || Number(response.headers.get('content-length')) > max) {
      void response.body?.cancel().catch(() => {})
      throw new Error('Attachment unavailable')
    }
    let received = 0
    const limit = new TransformStream<Uint8Array, Uint8Array>({
      transform(chunk, out) {
        received += chunk.byteLength
        if (received > max) throw new Error('Attachment too large to preview')
        out.enqueue(chunk)
      },
    })
    return new Response(response.body.pipeThrough(limit, { signal })).blob()
  })
}
