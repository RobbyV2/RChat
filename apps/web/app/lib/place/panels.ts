import { begin } from '../command_log/capture'
import type { Feedback } from '../actions/types'
import { ask, operation, sendTo } from '../asks'
import { ops } from '../api/gen'
import { refusalOf } from '../api_errors'
import { componentsOf, type Component } from '../automation_components'
import { openMessageLink } from '../link_open'
import { errorText } from '../store'
import type { Message } from '../types'
import { defineFeature, notInDms } from './feature'
import type { HostedServer, P2pRoom } from './place'
import { END, ENTER, LEAVE, REROLL, type Giveaway } from '../giveaway'

// The buttons and menus under an automation's post, the same on both sides: the rows and the
// roles the viewer holds, and a press, which answers the viewer alone.

export interface Panel {
  rows: Component[][]
  // The viewer's role ids.
  held: string[]
  giveaway?: Giveaway
}

export interface PanelsAt {
  // `event`: the post's P2P event.
  of: (m: Message, event: string | undefined) => Promise<Panel | null>
  // What came of a press, in a line for the viewer; empty for nothing to say.
  press: (
    m: Message,
    event: string | undefined,
    cid: string,
    values: string[],
    giveaway?: boolean
  ) => Promise<Feedback>
  // Why the viewer can't press; null when they can.
  disabled: () => string | null
  openLink: (url: string) => void
  openChannel: (channel: string) => void
}

const ROLES_LATER = 'Your roles change in a moment.'
const CANT_CHANGE = "This automation can't change your roles right now."
const NOTHING = 'Nothing changed.'
const GONE = 'This button is gone.'

const hosted = (place: HostedServer): PanelsAt => {
  const { account, server } = place
  const { store } = account
  return {
    of: async m => {
      const rows = componentsOf(m.components)
      if (!rows.length) return null
      if (
        rows.some(row =>
          [ENTER, LEAVE].every(cid =>
            row.some(c => c.cid === cid && c.type === 'button' && c.do === 'run')
          )
        )
      ) {
        try {
          const giveaway = await sendTo(
            account,
            operation(ops.get_giveaway, { path: { id: m.id } })
          )
          return { rows, held: [], giveaway }
        } catch (e) {
          // An ordinary automation may happen to use the same button names.
          if (refusalOf(e).status !== 404) throw e
        }
      }
      const me = store.getState().me?.username
      if (me && store.getState().memberInfo[server]?.[me] === undefined)
        await store.getState().refreshMember(server, me)
      const held = (me ? store.getState().memberInfo[server]?.[me]?.role_ids : undefined) ?? []
      return { rows, held: held.map(String) }
    },
    press: async (m, _event, cid, values, giveaway) => {
      const finish = begin(account, () => ({ kind: 'press', server }))
      const done = (result: Feedback) => {
        finish?.(result.kind, result)
        return result
      }
      try {
        if (giveaway && (cid === END || cid === REROLL)) {
          const path = { id: m.id }
          await sendTo(
            account,
            cid === END
              ? operation(ops.end_giveaway, { path })
              : operation(ops.reroll_giveaway, { path })
          )
          return done({ kind: 'ok', text: '' })
        }
        const got = await sendTo(account, ask.pressComponent(m.id, cid, values))
        const jump = got.jump
        const me = store.getState().me?.username
        if (me && got.kind === 'roles') await store.getState().refreshMember(server, me)
        return done({
          kind: 'ok',
          text: got.text,
          onlyYou: true,
          spans: got.spans,
          open: jump
            ? {
                label: 'Jump',
                run: account.lifetime.inSession(
                  () => void store.getState().openChannel(server, jump.channel_id)
                ),
              }
            : undefined,
        })
      } catch (e) {
        return done({ kind: 'error', text: errorText(e) })
      }
    },
    disabled: () =>
      store.getState().guest
        ? 'Sign in to use this'
        : store.getState().settings.automations === false
          ? 'Automations are off'
          : null,
    openLink: url => openMessageLink(account, url, null, false),
    openChannel: channel => void store.getState().openChannel(server, Number(channel)),
  }
}

const peer = (place: P2pRoom): PanelsAt => {
  const { app, room } = place
  return {
    of: async (_m, event) => {
      if (!event) return null
      const got = await app.p2pServer.panelOf(room, event)
      if (!got) return null
      const rows = componentsOf(got.components)
      return rows.length
        ? { rows, held: got.held, ...(got.giveaway ? { giveaway: got.giveaway } : {}) }
        : null
    },
    press: async (_m, event, cid, values) => {
      const finish = begin(app.owner, () => ({ kind: 'press', server: room, peer: app }))
      const done = (text: string, kind: Feedback['kind'] = 'ok') => {
        const result = { kind, text, onlyYou: true }
        finish?.(kind, result)
        return result
      }
      if (!event) return done(GONE, 'error')
      try {
        const got = await app.p2pServer.press(room, event, cid, values)
        if (!got) return done('', 'error')
        switch (got.kind) {
          case 'roles':
            return done(ROLES_LATER)
          case 'refused':
            return done(CANT_CHANGE, 'error')
          case 'nothing':
            return done(NOTHING, 'info')
          case 'missing':
            return done(GONE, 'error')
          case 'run':
          case 'moderation':
          case 'client':
            return done('')
        }
      } catch (e) {
        return done(errorText(e), 'error')
      }
    },
    disabled: () => null,
    openLink: url => openMessageLink(place.account, url, null, false),
    openChannel: channel => void app.p2pServer.openChannel(channel),
  }
}

export const panels = defineFeature<PanelsAt>('panels', {
  hostedServer: hosted,
  p2pRoom: peer,
  hostedDm: () => notInDms(),
  p2pDm: () => notInDms(),
})
