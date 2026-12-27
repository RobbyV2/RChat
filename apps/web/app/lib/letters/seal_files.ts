import { create } from '@bufbuild/protobuf'
import { sha256 } from '../crypto/hash'
import { b64u, cat, hex, unhex } from '../e2ee/bytes'
import { FILE_CHUNK, fileChunks, openFile, sealFile } from '../e2ee/file_seal'
import { bytes } from '../e2ee/letter_key'
import {
  LetterFileSchema,
  SealedFileSchema,
  type LetterFile,
  type SealedFile,
} from '../fed/gen/rchat/fed/v1/letters_pb'
import { cleanFile } from '../photo_details'
import { CANNOT_OPEN } from './seal_crypto'

const MAX_BYTES = 1_100_000
const paddedSize = (size: number) => 8 + fileChunks(size) * (FILE_CHUNK + 16)

export function checkFileBudget(files: readonly { size: number | bigint }[]) {
  if (files.length > 10 || files.reduce((n, f) => n + paddedSize(Number(f.size)), 0) > MAX_BYTES)
    throw new Error('Attach up to 10 files totaling 1 MiB after padding.')
}

// Check both halves before displaying names, starting downloads or forwarding.
export function checkFilePairs(metas: LetterFile[], secrets: SealedFile[]) {
  if (metas.length !== secrets.length) throw new Error(CANNOT_OPEN)
  checkFileBudget(secrets)
  metas.forEach((meta, i) => {
    const secret = secrets[i]
    if (
      meta.name ||
      meta.mime ||
      meta.sha256.length !== 32 ||
      meta.size !== BigInt(paddedSize(Number(secret.size))) ||
      secret.key.length !== 32 ||
      secret.sha256.length !== 32 ||
      !secret.name ||
      secret.name.length > 255 ||
      secret.mime.length > 255
    )
      throw new Error(CANNOT_OPEN)
  })
}

export async function encryptedFiles(files: File[], keepDetails: boolean) {
  checkFileBudget(files)
  return Promise.all(
    files.map(async file => {
      const { key, sealed } = await sealFile(await cleanFile(file, keepDetails))
      // The public nonce prefix is part of the hashed ciphertext blob.
      const data = cat(bytes(key.prefix), new Uint8Array(await sealed.arrayBuffer()))
      const meta = create(LetterFileSchema, { size: BigInt(data.length), sha256: sha256(data) })
      const hash = unhex(key.sha256)
      if (!hash) throw new Error('Invalid file hash.')
      const secret = create(SealedFileSchema, {
        name: key.name,
        mime: key.mime,
        key: bytes(key.key),
        size: BigInt(key.size),
        sha256: hash,
      })
      return { data: b64u(data), meta, secret }
    })
  )
}

export async function fileContents(text: string, meta: LetterFile, secret: SealedFile) {
  checkFilePairs([meta], [secret])
  if (text.length !== Math.ceil((Number(meta.size) * 4) / 3)) throw new Error(CANNOT_OPEN)
  const data = bytes(text)
  if (BigInt(data.length) !== meta.size || hex(sha256(data)) !== hex(meta.sha256))
    throw new Error(CANNOT_OPEN)
  const opened = await openFile(new Blob([data.slice(8)]), {
    key: b64u(secret.key),
    prefix: b64u(data.subarray(0, 8)),
    name: secret.name,
    mime: secret.mime,
    chunk: FILE_CHUNK,
    size: Number(secret.size),
    sha256: hex(secret.sha256),
  })
  if (!opened) throw new Error(CANNOT_OPEN)
  return opened
}
