import { ask, sendTo } from '../asks'
import { componentsOf, type Component } from '../automation_components'
import { openMessageLink } from '../link_open'
import { errorText } from '../store'
import type { Message } from '../types'
import { defineFeature, notInDms } from './feature'
import type { HostedServer, P2pRoom } from './place'

// The buttons and menus under an automation's post, the same on both sides: the rows and the
// roles the viewer holds, and a press, which answers the viewer alone.

export interface Panel {
  rows: Component[][]
  // The viewer's role ids.
  held: string[]
}

export interface PanelsAt {
  // `event`: the post's P2P event.
  of: (m: Message, event: string | undefined) => Promise<Panel | null>
  // What came of a press, in a line for the viewer; empty for nothing to say.
  press: (m: Message, event: string | undefined, cid: string, values: string[]) => Promise<string>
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
      const me = store.getState().me?.username
      if (me && store.getState().memberInfo[server]?.[me] === undefined)
        await store.getState().refreshMember(server, me)
      const held = (me ? store.getState().memberInfo[server]?.[me]?.role_ids : undefined) ?? []
      return { rows, held: held.map(String) }
    },
    press: async (m, _event, cid, values) => {
      try {
        const got = await sendTo(account, ask.pressComponent(m.id, cid, values))
        if (got.jump) void store.getState().openChannel(server, got.jump.channel_id)
        const me = store.getState().me?.username
        if (me && got.kind === 'roles') await store.getState().refreshMember(server, me)
        return got.text
      } catch (e) {
        return errorText(e)
      }
    },
    disabled: () => (store.getState().guest ? 'Sign in to use this' : null),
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
      return rows.length ? { rows, held: got.held } : null
    },
    press: async (_m, event, cid, values) => {
      if (!event) return GONE
      try {
        const got = await app.p2pServer.press(room, event, cid, values)
        if (!got) return ''
        switch (got.kind) {
          case 'roles':
            return ROLES_LATER
          case 'refused':
            return CANT_CHANGE
          case 'nothing':
            return NOTHING
          case 'missing':
            return GONE
          case 'run':
          case 'client':
            return ''
        }
      } catch (e) {
        return errorText(e)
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
