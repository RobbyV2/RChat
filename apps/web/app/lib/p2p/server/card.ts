import { sharedRules } from '../../perms'
import { jsonObject, jsonOr } from '../../schema'
import {
  CARD_KIND,
  cardWrite,
  p2pAbout,
  p2pAboutContent,
  type AboutChange,
} from '../../server_about'
import { parseLayout, type PreviewEdit, type PreviewLayout } from '../../server_browser/preview'
import { docChannel } from '../state'
import type { ServerCtx } from './context'
import { ServerError } from './types'

export const NO_CARD_CHANNEL =
  'Sections only members see need a text channel that everyone in the server can view.'

// The sections of a card an invite shows, by the rule hosted servers apply.
const inviteLayout = (layout: PreviewLayout): PreviewLayout | null => {
  const shown = sharedRules().place_preview(JSON.stringify(layout), true)
  return shown === undefined ? null : parseLayout(jsonOr(shown, jsonObject, null))
}

// Within the room's lock: a change of the card writes the sections an invite shows into the
// `about` register, which invitees receive, and the whole card as content, which only members
// are served, when it has more.
export async function writeCard(
  cx: ServerCtx,
  room: string,
  edit: PreviewEdit,
  rest: Omit<AboutChange, 'preview'> = {}
) {
  const sum = cx.sumOf(room)
  const card = cardWrite(p2pAbout(sum.about, cx.rt(room)?.card), edit, inviteLayout)
  const ch = card.members && docChannel(sum, cx.local.display)
  if (card.members && !ch) throw new ServerError(NO_CARD_CHANNEL)
  const members = card.members
    ? await cx.emitNow(room, CARD_KIND, () => ({ ...card.members, ch }), { L: 'c' })
    : null
  return cx.emitNow(room, 'about', () =>
    p2pAboutContent(cx.sumOf(room).about as Record<string, unknown> | null, rest, {
      preview: card.preview,
      members,
    })
  )
}
