import { loaded, sharedRules } from '../perms'
import { loadPermissionRules } from '../perms_load'
import { Perm, hasPerm } from '../types'
import { myPerms } from '../selectors'
import { viewCan } from '../p2p/roles'
import { P } from '../p2p/state'
import {
  parseLayout,
  samePreview,
  type PreviewFacts,
  type PreviewLayout,
  type SavedPreview,
} from '../server_browser/preview'
import { about } from './about'
import { defineFeature, featureAt, isUnsupported, notInDms, type Unsupported } from './feature'
import { featureOf, HostedAccount, P2pIdentity } from './holder'
import { built, type Live } from './live'
import type { HostedServer, P2pRoom } from './place'
import { serverCards } from './server_cards'

export interface PreviewEditor {
  key: string
  saved: SavedPreview
  facts: PreviewFacts
  commit(layout: PreviewLayout): Promise<void>
}

export type EditState = { reason: string } | PreviewEditor
const inaccessible: EditState = { reason: 'This server is unavailable.' }
const locked: EditState = { reason: 'Only members with Manage server can change the preview.' }
const changed = () => new Error('The server preview changed. Reload it before saving.')

function editor(
  place: HostedServer | P2pRoom,
  canEdit: () => boolean,
  reload?: () => Promise<void>
): Live<EditState> | Unsupported {
  const { account } = place
  const target = featureAt(about, place)
  if (isUnsupported(target)) return target
  const hosted = place.kind === 'hostedServer'
  const cards = featureOf(
    serverCards,
    hosted ? HostedAccount.of(account) : P2pIdentity.of(place.app)
  )
  if (isUnsupported(cards)) return cards
  const id = hosted ? place.server : place.room
  const read = () => cards.get().cards.find(card => card.id === id)
  const get = built(
    () => [read(), canEdit(), account.lifetime.sessionMark()] as const,
    ([card, allowed, session]): EditState => {
      if (!card || !card.detailed) return inaccessible
      if (!allowed) return locked
      const saved = card.preview
      if (!saved) return { reason: 'This preview uses a format this device cannot edit.' }
      const { facts } = card
      if (saved.layout.blocks.some(b => b.kind === 'channel' && !facts.channels.has(b.id)))
        return { reason: 'Open each featured channel before editing this preview.' }
      return {
        key: JSON.stringify([
          account.renderKey,
          hosted ? null : place.app.localId,
          id,
          cards.get().owner,
        ]),
        saved,
        facts,
        async commit(input) {
          if (!loaded()) await loadPermissionRules()
          const layout = parseLayout(input)
          if (!layout || !sharedRules().place_preview(JSON.stringify(layout), false))
            throw new Error('Check the preview text, topics and channel choices.')
          const now = read()
          if (
            account.lifetime.sessionMark() !== session ||
            !canEdit() ||
            !now?.detailed ||
            !now.preview ||
            !samePreview(now.preview, saved)
          )
            throw changed()
          for (const block of [...layout.blocks, ...saved.layout.blocks]) {
            if (block.kind === 'channel' && !now.facts.channels.has(block.id)) throw changed()
          }
          await target.save({ preview: { before: saved, layout } })
          if (session === account.lifetime.sessionMark()) await reload?.()
        },
      }
    }
  )
  return { get, subscribe: cards.subscribe }
}

export const previewEditor = defineFeature<Live<EditState>>('server preview', {
  hostedServer: place => {
    const state = place.account.store.getState
    return editor(
      place,
      () => hasPerm(myPerms(state(), place.server), Perm.ManageServer),
      () => state().discoverChannels(place.server, true)
    )
  },
  p2pRoom: place =>
    editor(place, () => {
      const room = place.app.useP2p.getState().servers[place.room]
      return !!room && !room.readOnly && viewCan(room, P.ManageServer)
    }),
  hostedDm: () => notInDms(),
  p2pDm: () => notInDms(),
})
