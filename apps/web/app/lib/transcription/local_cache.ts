import { openDB, type DBSchema, type IDBPDatabase } from 'idb'
import { toHex } from '../bytes'
import type { LocalModel, ModelFile } from './local_models'

// IndexedDB also works on native WebView origins where Cache Storage is unavailable.
// This database is just the public model data. Audio and transcripts never enter it.
interface Models extends DBSchema {
  files: { key: [string, string]; value: ArrayBuffer }
}

const range = (id: string) => IDBKeyRange.bound([id], [id, []])

async function withCache<T>(run: (db: IDBPDatabase<Models>) => Promise<T>) {
  let db: IDBPDatabase<Models> | undefined
  try {
    db = await openDB<Models>('rchat-whisper', 1, {
      upgrade: db => db.createObjectStore('files'),
    })
    return await run(db)
  } catch {
    throw new Error('Couldn’t access local model storage. Allow site storage and check free space.')
  } finally {
    db?.close()
  }
}

export const cachedModel = (model: LocalModel) =>
  withCache(async db => {
    const keys = await db.getAllKeys('files', range(model.id))
    return model.files.every(f => keys.some(([, hash]) => hash === f.sha256))
  })

export const deleteModel = (id: string) => withCache(db => db.delete('files', range(id)))

const verified = async (file: ModelFile, bytes?: ArrayBuffer) =>
  bytes?.byteLength === file.bytes &&
  toHex(new Uint8Array(await crypto.subtle.digest('SHA-256', bytes))) === file.sha256

// Only this adapter supplies data to Transformers.js, even for optional files.
export function modelReader(model: LocalModel) {
  return async (url: string | URL) => {
    const file = model.files.find(f => String(url) === `/models/${model.id}/${f.path}`)
    if (!file) return new Response(null, { status: 404 })
    const bytes = await withCache(db => db.get('files', [model.id, file.sha256]))
    if (!(await verified(file, bytes)))
      throw new Error('Remove the damaged model and download it again.')
    return new Response(bytes)
  }
}

// Count decompressed bytes as they arrive. A server cannot choose our allocation size
// through a header or send an unlimited body while a download is in progress.
async function readFile(response: Response, file: ModelFile, received: (n: number) => void) {
  if (response.status !== 200 || !response.body) {
    await response.body?.cancel()
    throw new Error('Model file unavailable.')
  }
  const bytes = new Uint8Array(file.bytes)
  const reader = response.body.getReader()
  let offset = 0
  while (true) {
    const { value, done } = await reader.read()
    if (done) break
    if (offset + value.byteLength > file.bytes) {
      await reader.cancel()
      throw new Error('Unexpected model file size.')
    }
    bytes.set(value, offset)
    offset += value.byteLength
    received(value.byteLength)
  }
  if (offset !== file.bytes || !(await verified(file, bytes.buffer)))
    throw new Error('Unexpected model file contents.')
  return bytes.buffer
}

export async function ensureModel(
  model: LocalModel,
  allowDownload: boolean,
  progress: (fraction: number) => void,
  request: (id: string, path: string) => Promise<Response>
) {
  if (await cachedModel(model)) return
  if (allowDownload !== true)
    throw new Error('Download this model before using local transcription.')
  const files: ArrayBuffer[] = []
  let received = 0
  try {
    for (const file of model.files) {
      const response = await request(model.id, file.path)
      files.push(await readFile(response, file, n => progress((received += n) / model.bytes)))
    }
  } catch {
    throw new Error(
      'Couldn’t download and verify the model from Hugging Face. Check your connection and retry.'
    )
  }

  // Replace a model in one transaction. A cancelled or failed download cannot look
  // installed, and a removal clears old revisions as well.
  await withCache(async db => {
    const tx = db.transaction('files', 'readwrite')
    await Promise.all([
      tx.done,
      tx.store.delete(range(model.id)),
      ...model.files.map((f, i) => tx.store.put(files[i], [model.id, f.sha256])),
    ])
  })
}
