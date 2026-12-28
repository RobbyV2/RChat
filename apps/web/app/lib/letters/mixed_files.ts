import { ask, ops, sendTo } from '../asks'
import type { AccountSession } from '../client/session'
import { cleanFile, keepsPhotoDetails } from '../photo_details'
import { ready as coreReady } from '../p2p/core_load'
import { hashBlob } from '../p2p/hashing'
import { fromB64u } from '../p2p/canonical'
import type { Attachment } from '../p2p/content'
import type { LetterFiles } from '../p2p/letters/files'
import type { SignedMessage } from '../p2p/letters/objects'
import type { MixedBridge } from './mixed_auth'
import { checkAttachments, letterFile } from './attachments'

export interface SignedFile {
  name: string
  size: number
  root: string
}

export async function prepareHosted(account: AccountSession, username: string, files: File[]) {
  checkAttachments(files)
  const out: { file: File; meta: Attachment }[] = []
  if (files.length) await coreReady()
  for (const raw of files) {
    const { file, mime } = await letterFile(raw, keepsPhotoDetails(account.conn, username))
    const hashed = await hashBlob(file)
    out.push({
      file,
      meta: {
        h: hashed.h,
        blocks: hashed.blocks.length,
        size: hashed.size,
        name: file.name,
        mime,
      },
    })
  }
  return out
}

export async function uploadPeers(
  bridge: MixedBridge,
  io: LetterFiles | undefined,
  files: Attachment[],
  current: () => boolean
) {
  const tokens: string[] = []
  for (const f of files) {
    const data = await io?.dms.blobs.file(f.h)
    if (!current() || !io?.enabled() || !data || !bridge.upload)
      throw new Error('This attachment is unavailable.')
    if (data.size !== f.size || (await hashBlob(data)).h !== f.h || !current() || !io.enabled())
      throw new Error('This attachment could not be verified.')
    tokens.push(await bridge.upload(new File([data], f.name, { type: f.mime })))
  }
  return tokens
}

export async function downloadMixed(
  account: AccountSession,
  cid: string,
  id: string,
  ord: number,
  meta: SignedFile,
  signal?: AbortSignal
) {
  const mark = account.lifetime.sessionMark()
  const { data } = await sendTo(
    account,
    ask.call(ops.letters_mixed_file, { path: { cid, id, ord }, signal })
  )
  signal?.throwIfAborted()
  if (data.length !== Math.ceil((meta.size * 4) / 3))
    throw new Error('Could not verify this attachment.')
  const bytes = fromB64u(data)
  const file = new File([bytes.slice().buffer], meta.name, { type: 'application/octet-stream' })
  await coreReady()
  const checked = await hashBlob(file)
  signal?.throwIfAborted()
  if (
    account.lifetime.sessionMark() !== mark ||
    meta.size !== checked.size ||
    meta.root !== checked.h
  )
    throw new Error('Could not verify this attachment.')
  return file
}

export async function stageEarlier(
  bridge: MixedBridge,
  io: LetterFiles | undefined,
  path: SignedMessage[],
  current: () => boolean,
  staged: Set<string>
) {
  // Direct uploads were staged locally. A forward's attachments are instead
  // fetched through the accepted new root and its flattened signed file list.
  const needed = path.at(-1)?.snapshots?.length ? path : path.slice(0, -1)
  for (const message of needed) {
    for (const [ord, f] of message.files.entries()) {
      if (!io?.enabled() || !bridge.file || !current())
        throw new Error('Earlier files are unavailable.')
      const file = await cleanFile(
        await bridge.file(message.cid, message.id, ord, { ...f, root: f.h }),
        io.keepDetails()
      )
      const meta = await hashBlob(file)
      if (meta.h !== f.h || meta.size !== f.size || !current() || !io.enabled())
        throw new Error('The earlier attachment changed.')
      // Even if another conversation cached this digest, the exact account
      // holding must authorize this file. A guessed digest grants nothing.
      const record = await io.dms.blobs.record(f.h)
      if (record?.done) continue
      if (!record) staged.add(f.h)
      await io.dms.blobs.putOwn(file, meta)
      if (!(await io.dms.blobs.record(f.h))?.done)
        throw new Error('This device could not store the earlier attachment.')
    }
  }
}
