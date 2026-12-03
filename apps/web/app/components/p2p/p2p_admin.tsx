'use client'

import { p2pName } from '../../lib/names'
import { adminMaskOf } from '../../lib/p2p/acl/rules'
import { roomAdminItems, roomAdminOf } from '../../lib/p2p/admins'
import { useP2p, useP2pApp, withP2pIdentity } from '../../lib/client/p2p_react'
import { AdminDialog } from '../admin_dialog'

// Making a member of a P2P server an admin, or changing their admin permissions, signed as an
// `admin` event.
function P2pAdminDialogBody({ room, ik }: { room: string; ik: string }) {
  const { p2p, p2pServer } = useP2pApp()!
  const v = useP2p(s => s.servers[room])
  const m = v?.members.find(x => x.ik === ik)
  if (!v || !m?.adminActs || (!m.adminActs.appoint && !m.adminActs.set)) return null
  const rules = v.rules
  return (
    <AdminDialog
      onClose={p2p.closeDialog}
      source={{
        name: p2pName(m.name),
        appointing: !m.admin,
        items: roomAdminItems(rules),
        value: m.admin ? adminMaskOf(m.admin, rules) : 0n,
        allowed: mask => p2pServer.mayGiveAdmin(room, ik, mask),
        save: mask => p2pServer.setAdmin(room, ik, roomAdminOf(mask, rules)),
      }}
    />
  )
}

export const P2pAdminDialog = withP2pIdentity(P2pAdminDialogBody)
