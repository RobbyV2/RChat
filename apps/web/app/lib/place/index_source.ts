import type { IndexSource } from '../palette_sync'
import { createIndexSource } from '../p2p/palette_source'
import { defineHolderFeature } from './holder'

// A holder's documents in the search index: whether one may be shown now, the line that says
// where it is, and opening the place it points to.
export const indexSource = defineHolderFeature<IndexSource>('indexSource', {
  hostedAccount: ({ account }) => account.indexer.instanceSource,
  p2pIdentity: ({ app }) => createIndexSource(app),
})
