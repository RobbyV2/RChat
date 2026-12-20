import { decode } from '../../api/gen'
import { rankMembers } from '../../automation'
import { jsonOr } from '../../schema'
import { docChannel, managesAutomationsIn, memberOf, membersOf } from '../state'
import { assembled, memberRole, waits } from './admission'
import type { ServerCtx } from './context'
import { roomDocs, leaderboardPreferences, LEADERBOARD_HIDDEN_KIND } from './docs'
import * as messages from './messages'
import { roomCounters } from './triggers'
import { ServerError } from './types'

const admit = async (cx: ServerCtx, room: string) => {
  const docs = await roomDocs(cx, room)
  const s = cx.sumOf(room)
  const role = memberRole(assembled(docs), s)
  if (memberOf(s, cx.me)?.m !== 'join' || waits(s, role, cx.me))
    throw new ServerError('Only admitted members can use the leaderboard')
  return { docs, s, role }
}

export async function getLeaderboard(
  cx: ServerCtx,
  room: string,
  counter: string,
  cursor: string | null
) {
  const { docs, s, role } = await admit(cx, room)
  const [values, prefs] = await Promise.all([
    roomCounters(cx, room, docs),
    leaderboardPreferences(cx, room),
  ])
  const rows = rankMembers({
    values,
    counter,
    cursor,
    me: cx.me,
    admitted: membersOf(s)
      .filter(m => m.m === 'join' && !waits(s, role, m.ik))
      .map(m => m.ik),
    hidden: [...prefs].filter(([, p]) => p.hidden).map(([ik]) => ik),
  })
  const board = jsonOr(rows, decode.Leaderboard, null)
  if (!board) throw new ServerError('This leaderboard is unavailable')
  return board
}

export async function setLeaderboardHidden(cx: ServerCtx, room: string, hidden: boolean) {
  const { s } = await admit(cx, room)
  const ch = docChannel(s, cx.local.display)
  if (!ch) throw new ServerError('This server has no public text channel')
  await messages.content(cx, room, LEADERBOARD_HIDDEN_KIND, { ch, v: 1, hidden })
}

export async function memberCounters(cx: ServerCtx, room: string, ik: string) {
  const { docs, s } = await admit(cx, room)
  if (!managesAutomationsIn(s, cx.me) || memberOf(s, ik)?.m !== 'join')
    throw new ServerError('You need Manage automations to read member counters')
  return (await roomCounters(cx, room, docs))
    .filter(v => v.target === ik)
    .map(({ name, value }) => ({ name, value }))
}
