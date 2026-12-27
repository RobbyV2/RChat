// Permission bits as the client names them.
import { hasBit } from './perms'

export const Perm = {
  ManageChannels: 1n,
  DeleteMessages: 2n,
  Kick: 4n,
  DeleteServer: 8n,
  ManageAdmins: 16n,
  MentionEveryone: 32n,
  ViewAuditLog: 64n,
  TimeoutMembers: 128n,
  ManageWebhooks: 256n,
  ManageReports: 512n,
  MoveMembers: 1024n,
  ManageAutomations: 2048n,
  ManageServer: 4096n,
  ManageInvites: 8192n,
  ManageRoles: 16384n,
  AssignRoles: 32768n,
  ManageProfiles: 65536n,
  PinMessages: 536870912n,
  BypassSlowmode: 1073741824n,
  ManageApps: 4294967296n,
  BanMembers: 8589934592n,
  CreateInvites: 17179869184n,
} as const

export const ALL_PERMS = 14495645695n

// The permissions a channel rule can allow or deny besides Manage messages and Mention everyone.
export const ChannelPermBit = {
  MoveMembers: Perm.MoveMembers,
  ViewChannels: 131072n,
  SendMessages: 262144n,
  ReadHistory: 524288n,
  AddReactions: 1048576n,
  AttachFiles: 2097152n,
  EmbedLinks: 4194304n,
  CreatePolls: 8388608n,
  StartThreads: 16777216n,
  Connect: 33554432n,
  Speak: 67108864n,
  Video: 134217728n,
  PinMessages: 536870912n,
  BypassSlowmode: 1073741824n,
  ViewMembers: 34359738368n,
} as const

// Change server profile: everyone starts with it, and a role can hold it. No channel rule does.
export const CHANGE_PROFILE = 268435456n

// Every bit a role may hold: the management bits and the ones everyone starts with.
export const ROLE_BITS = 66571993087n

export const hasPerm = (perms: bigint, perm: bigint) => hasBit(perms, perm)
