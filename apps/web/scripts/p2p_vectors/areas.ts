// Every vector area and the file it is kept in. The crypto module is loaded before this file.
import { fileURLToPath } from 'node:url'
import { format, resolveConfig } from 'prettier'
import { blobsVectors } from './blobs'
import { canonicalVectors } from './canonical'
import { cardsVectors } from './cards'
import { chainVectors } from './chain'
import { claimsVectors } from './claims'
import { contentVectors } from './content'
import { eventsVectors } from './events'
import { framesVectors } from './frames'
import { handshakeVectors } from './handshake'
import { keysVectors } from './keys'
import { limitsVectors } from './limits'
import { recordsVectors } from './records'
import { registersVectors } from './registers'
import { searchVectors } from './search'
import { sessionVectors } from './session'
import { signalVectors } from './signal'
import {
  filtersVectors,
  gossipVectors,
  hashingVectors,
  presenceVectors,
  reconcileVectors,
} from './sync'

export const AREAS: Record<string, () => unknown | Promise<unknown>> = {
  blobs: blobsVectors,
  canonical: canonicalVectors,
  cards: cardsVectors,
  chain: chainVectors,
  claims: claimsVectors,
  content: contentVectors,
  events: eventsVectors,
  filters: filtersVectors,
  frames: framesVectors,
  gossip: gossipVectors,
  handshake: handshakeVectors,
  hashing: hashingVectors,
  keys: keysVectors,
  limits: limitsVectors,
  presence: presenceVectors,
  reconcile: reconcileVectors,
  records: recordsVectors,
  registers: registersVectors,
  search: searchVectors,
  session: sessionVectors,
  signal: signalVectors,
}

export const assetPath = (area: string) =>
  fileURLToPath(new URL(`../../../../assets/p2p/${area}.json`, import.meta.url))

// The file of an area as it is committed: what the area makes, as JSON holds it.
export const vectorText = async (area: string, made: unknown) =>
  format(JSON.stringify(made), { ...(await resolveConfig(assetPath(area))), parser: 'json' })

// The files an area writes: its own, unless it names several.
export const filesOf = (area: string, made: unknown): Record<string, unknown> =>
  typeof made === 'object' && made !== null && '$files' in made
    ? (made.$files as Record<string, unknown>)
    : { [area]: made }
