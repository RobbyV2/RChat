import { defineSetting } from '../../settings'
import {
  addToFolder,
  emptyLayout,
  mergeServers,
  moveFolder,
  moveAmong,
  mergeOrder,
  moveIntoFolder,
  moveServer,
  newFolderId,
  parseLayout,
  renameFolder,
  setFolderColor,
  toggleFolder,
  ungroupFolder,
  type Layout,
  type RailEntry,
} from '../../nav_layout'
import { dmListPrefs, type DmListPrefs } from '../../dm_list'
import { dmRoomId } from '../dm'
import { pinnedContacts } from '../conversations'
import type { IdentityScope, P2pParts } from './scope'

// ----- Rail layout -----

// P2P servers' order and folders in the rail, per account in this browser (the instance layout's
// shape, only its server list used). { v: 2, servers, ... } as nav_layout parses it.
export const p2pLayoutKey = (username: string) => `rchat_p2p_layout:${username}`

const layoutSetting = defineSetting<Layout, [string]>({
  scope: 'account',
  key: p2pLayoutKey,
  decode: parseLayout,
  encode: layout => JSON.stringify(layout),
})

export function createRailPart(parts: Pick<P2pParts, 'store'>, scope: IdentityScope) {
  const state = parts.store
  const { useP2p } = state

  const readLayout = (username: string | null) => {
    if (!username) return state.initial.layout
    const layout = layoutSetting.read(scope, username)
    return layout === emptyLayout ? state.initial.layout : layout
  }

  const saveLayout = (layout: Layout) => {
    const user = useP2p.getState().account
    if (!scope.current(user ?? undefined)) return
    useP2p.setState({ layout })
    if (user) layoutSetting.write(scope, layout, user)
  }

  const railRooms = () => Object.keys(useP2p.getState().servers).sort()

  const p2pRail = {
    pinConversation(ik: string, pin: boolean, index?: number) {
      const { layout, contacts, me, enabled } = useP2p.getState()
      if (!me || !enabled || !contacts.some(c => c.ik === ik && c.state === 'mutual' && !c.ignored))
        return
      const room = dmRoomId(me, ik)
      const pins = layout.peerPinned ?? []
      const shown = pinnedContacts(contacts, me, pins).map(c => dmRoomId(me, c.ik))
      const peerPinned = pin
        ? moveAmong(pins, shown, room, index ?? shown.length)
        : pins.filter(id => id !== room)
      saveLayout({ ...layout, peerPinned })
    },
    setDmList(patch: Partial<DmListPrefs>) {
      const { layout } = useP2p.getState()
      saveLayout({ ...layout, dmList: { ...dmListPrefs(layout), ...patch } })
    },
    placeRecent(ik: string, shown: string[], index: number) {
      const { me, enabled, contacts, layout } = useP2p.getState()
      if (!me || !enabled || !contacts.some(c => c.ik === ik && c.state === 'mutual' && !c.ignored))
        return
      const id = dmRoomId(me, ik)
      const prefs = dmListPrefs(layout)
      const peerPinned = layout.peerPinned?.filter(room => room !== id)
      const peerOrder =
        prefs.sort === 'custom'
          ? moveAmong(mergeOrder(layout.peerOrder ?? [], shown), shown, id, index)
          : layout.peerOrder
      saveLayout({ ...layout, peerPinned, peerOrder })
    },
    move: (room: string, index: number) =>
      saveLayout(moveServer(useP2p.getState().layout, railRooms(), room, index)),
    moveFolder: (id: string, index: number) =>
      saveLayout(moveFolder(useP2p.getState().layout, railRooms(), id, index)),
    moveIntoFolder: (room: string, id: string, index: number) =>
      saveLayout(moveIntoFolder(useP2p.getState().layout, railRooms(), room, id, index)),
    addToFolder: (room: string, id: string) =>
      saveLayout(addToFolder(useP2p.getState().layout, railRooms(), room, id)),
    merge: (room: string, target: string) => {
      const layout = useP2p.getState().layout
      saveLayout(mergeServers(layout, railRooms(), room, target, newFolderId(layout.servers)))
    },
    toggleFolder: (id: string) => saveLayout(toggleFolder(useP2p.getState().layout, id)),
    rename: (id: string, name: string) =>
      saveLayout(renameFolder(useP2p.getState().layout, id, name)),
    setFolderColor: (id: string, color: string | null) =>
      saveLayout(setFolderColor(useP2p.getState().layout, id, color)),
    ungroup: (id: string) => saveLayout(ungroupFolder(useP2p.getState().layout, id)),
    // From an imported config (its layout section).
    apply: (servers: RailEntry[]) => saveLayout({ ...useP2p.getState().layout, servers }),
    reload: () => useP2p.setState({ layout: readLayout(useP2p.getState().account) }),
  }
  return { p2pLayoutKey, readLayout, p2pRail }
}
