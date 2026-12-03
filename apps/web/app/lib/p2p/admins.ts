import { ADMIN_PERM_ITEMS } from '../rules'
import { bit, hasBit, toWire } from '../perms'
import type { AdminFact } from './acl/rules'

// What an admin of a P2P server may be given: the management permissions the room's rules have
// on the wire, and Manage admins (an admin's own flag).
export const roomAdminItems = (rules: number) => {
  const manage = bit('ManageAdmins')
  return ADMIN_PERM_ITEMS.filter(item => item.bit === manage || toWire(item.bit, rules) !== 0)
}

// The admin a canonical mask makes in a room of these rules.
export const roomAdminOf = (mask: bigint, rules: number): AdminFact => {
  const manage = bit('ManageAdmins')
  return { bits: toWire(mask & ~manage, rules), adm: hasBit(mask, manage) }
}
