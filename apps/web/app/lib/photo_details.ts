// Photo details: where, when and with what a picture was taken, and what an editor wrote beside
// it. They leave a file before this device seals it, hashes it or offers it to peers, as an
// instance takes them out of an upload. The module that reads the files is built from the same
// rules and fetched the first time a file is sent.

import { builtModule, rulesBase } from './perms_load'
import { jsonObject, jsonOr } from './schema'
import { defineSetting, type SettingPlace } from './settings'

export interface PhotoModule {
  // The bytes of the start of a file `photo_kind` reads at most.
  photo_head(): number
  // The kind of photo a file that starts with `head` is; empty for every other file.
  photo_kind(head: Uint8Array): string
  // The file without its details; nothing for a file that is no photo. Throws for a photo whose
  // structure does not read.
  photo_without_details(bytes: Uint8Array): Uint8Array | undefined
}

export const PHOTO_MODULE = 'rchat_media_strip_wasm'

let loaded: Promise<PhotoModule> | null = null

// The photo module, loaded once from `load` (by default the build served with the app); a
// failed load is tried again on the next call.
export const loadPhotoModule = (
  load: () => Promise<PhotoModule> = builtModule<PhotoModule>(rulesBase(), PHOTO_MODULE)
): Promise<PhotoModule> => {
  loaded ??= load().catch((e: unknown) => {
    loaded = null
    throw e
  })
  return loaded
}

declare const cleaned: unique symbol

// A file as it may leave this device: without its photo details, or with them by its sender's
// choice. Only `cleanFile` and `madeHere` make one.
export type Cleaned<F extends Blob = File> = F & { readonly [cleaned]: true }

// The largest photo read into memory to take its details out.
export const PHOTO_MAX_BYTES = 128 * 1024 * 1024

export const PHOTO_REFUSALS = {
  module: "Photo details can't be removed on this device",
  unreadable: "Photo details can't be removed from this file",
  large: 'This photo is too large to remove its details',
} as const

// Why a file's details stayed in it: the file does not leave this device as it is.
export class DetailsStay extends Error {
  constructor(readonly why: keyof typeof PHOTO_REFUSALS) {
    super(PHOTO_REFUSALS[why])
    this.name = 'DetailsStay'
  }
}

const same = (a: Uint8Array, b: Uint8Array) =>
  a.length === b.length && a.every((x, i) => x === b[i])

// `file` as it may leave this device: as it is when its sender keeps photo details (`keep`) or
// when it is no photo, else without them. Throws `DetailsStay` when they cannot be taken out.
export async function cleanFile(
  file: File,
  keep: boolean,
  load: () => Promise<PhotoModule> = () => loadPhotoModule()
): Promise<Cleaned<File>> {
  if (keep) return file as Cleaned<File>
  let photos: PhotoModule
  try {
    photos = await load()
  } catch {
    throw new DetailsStay('module')
  }
  const head = new Uint8Array(await file.slice(0, photos.photo_head()).arrayBuffer())
  if (photos.photo_kind(head) === '') return file as Cleaned<File>
  if (file.size > PHOTO_MAX_BYTES) throw new DetailsStay('large')
  const bytes = new Uint8Array(await file.arrayBuffer())
  let clean: Uint8Array | undefined
  try {
    clean = photos.photo_without_details(bytes)
  } catch {
    throw new DetailsStay('unreadable')
  }
  if (clean === undefined || same(clean, bytes)) return file as Cleaned<File>
  const made = new File([new Uint8Array(clean)], file.name, {
    type: file.type,
    lastModified: file.lastModified,
  })
  return made as Cleaned<File>
}

// A file this app made on this device (a picture it encoded), which carries no details.
export const madeHere = <F extends Blob>(file: F) => file as Cleaned<F>

export const photoDetailsKey = (username: string) => `rchat_photo_details:${username}`

// Whether the account keeps the details of the photos it sends. Off unless it says so.
export function parsePhotoDetails(raw: string | null): boolean {
  const data = jsonOr(raw, jsonObject, null)
  return data !== null && data.v === 1 && data.keep === true
}

export const photoDetailsValue = (keep: boolean) => JSON.stringify({ v: 1, keep })

export const photoDetailsSetting = defineSetting<boolean, [string]>({
  scope: 'account',
  key: photoDetailsKey,
  decode: parsePhotoDetails,
  encode: photoDetailsValue,
})

// Whether the account `username` at `place` keeps the details of the photos it sends; nobody
// signed in keeps none.
export const keepsPhotoDetails = (place: SettingPlace, username: string | undefined) =>
  username !== undefined && photoDetailsSetting.read(place, username)
