import type { JoinMode } from '../join_modes'
import { sharedRules } from '../perms'
import { signTagged } from './keys'

// A P2P room listed in its member's instance's server search: what the member's device signs
// with its identity key, checked by the rules of `rchat_place::listing` (through the module
// `perms.ready()` loads).

export const LISTING_TAG = 'rchat-p2p-listing1\0'

export interface ListingFields {
  name: string
  about: string
  // The member's display name in the room, shown as "Listed by".
  by: string
  mode: JoinMode
  peers: string[]
}

export interface SignedListing extends ListingFields {
  ik: string
  ts: number
  sig: string
}

export const listingBody = (room: string, ik: string, f: ListingFields, ts: number) => ({
  about: f.about,
  by: f.by,
  ik,
  mode: f.mode,
  name: f.name,
  peers: f.peers,
  room,
  ts,
})

// The first thing wrong with a listing, or null.
export const listingProblem = (room: string, f: ListingFields) =>
  sharedRules().place_listing_check(room, f.name, f.about, f.by, f.mode, f.peers.join('\n')) ?? null

// The lister's name as a listing takes it.
export const listingBy = (name: string) =>
  Array.from(name.replace(/\p{Cc}/gu, ' ').trim())
    .slice(0, sharedRules().place_listing_by_max())
    .join('')

export const signListing = (
  sk: Uint8Array,
  ik: string,
  room: string,
  f: ListingFields,
  ts: number
): SignedListing => ({
  ...f,
  ik,
  ts,
  sig: signTagged(sk, LISTING_TAG, listingBody(room, ik, f, ts)),
})
