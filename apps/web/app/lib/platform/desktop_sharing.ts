import type { Invoke } from './desktop'
import type { FileSink, Sharing } from './sharing'
import { saveStream } from './save_stream'
import { canCopyImage, copyImage, openBlob, openOriginal } from './web_sharing'

// Files go to disk in pieces this big, so a large one never sits in memory twice.
export const CHUNK_BYTES = 4 * 1024 * 1024

export type SaveResult = 'saved' | 'cancelled' | 'failed'

// Asks where to save, then streams the file there. The page never learns the path.
export const saveTo = async (call: Invoke, name: string, blob: Blob): Promise<SaveResult> => {
  try {
    const out = await nativeFile(call, name)
    if (!out) return 'cancelled'
    await saveStream(out, new AbortController().signal, async write => {
      for (let at = 0; at < blob.size; at += CHUNK_BYTES)
        await write(new Uint8Array(await blob.slice(at, at + CHUNK_BYTES).arrayBuffer()))
    })
    return 'saved'
  } catch {
    return 'failed'
  }
}

export const SAVE_FAILED = "Couldn't save the file"

export async function nativeFile(call: Invoke, name: string): Promise<FileSink | null> {
  const id = await call<number | null>('save_begin', { name })
  if (id === null) return null
  const headers = { 'x-save': String(id) }
  let closed = false
  return {
    async write(chunk) {
      if (closed) throw new Error('File is closed')
      for (let at = 0; at < chunk.length; at += CHUNK_BYTES)
        await call('save_chunk', chunk.subarray(at, at + CHUNK_BYTES), { headers })
    },
    async close() {
      if (closed) throw new Error('File is closed')
      await call('save_end', { id, ok: true })
      closed = true
    },
    async abort() {
      if (closed) return
      closed = true
      await call('save_end', { id, ok: false })
    },
  }
}

// Clipboard and native save/open dialogs from the desktop shell. There is no share sheet, so
// callers fall back to copying. Saves run in the background; `report` tells the user when one
// fails.
export const desktopSharing = (call: Invoke, report: (message: string) => void): Sharing => {
  const saveBlob = (name: string, blob: Blob) => {
    void saveTo(call, name, blob).then(result => {
      if (result === 'failed') report(SAVE_FAILED)
    })
    return true
  }
  return {
    copyText: text =>
      call('copy_text', { text }).then(
        () => true,
        () => false
      ),
    // The webview's own clipboard, which takes images.
    copyImage,
    canCopyImage,
    // A new window opens in the system browser, which can't read the page's `blob:` addresses.
    canOpenOriginal: src => !src.startsWith('blob:'),
    openOriginal,
    canShare: () => false,
    share: async () => 'failed',
    saveFile: (name, text, mime) => saveBlob(name, new Blob([text], { type: mime })),
    saveBlob,
    saveStream: name => nativeFile(call, name),
    openFile: (accept, maxBytes) =>
      call<string | null>('open_text', { accept, maxBytes }).catch(() => null),
    // The webview's own file picker: the file is streamed from disk, never sent over IPC.
    openBlob,
    canPrint: () => false,
    print: async () => false,
  }
}
