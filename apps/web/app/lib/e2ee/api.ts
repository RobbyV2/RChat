// The end-to-end encryption routes of an instance, one request each, for `sendTo`.
import { asked, operation } from '../asks'
import { ops } from '../api/gen'
import type { ArgsOf } from '../api/ops'

type Body<O> = ArgsOf<O> extends { body?: infer B } ? NonNullable<B> : never
type Query<O> = ArgsOf<O> extends { query?: infer Q } ? Q : never

export const e2eeApi = {
  me: () => operation(ops.e2ee_me, {}),
  applicationDevice: (grant: number) => operation(ops.e2ee_application_device, { path: { grant } }),
  registerApplication: (body: Body<typeof ops.e2ee_register_application_device>) =>
    operation(ops.e2ee_register_application_device, { body }),
  updateApplication: (grant: number, body: Body<typeof ops.e2ee_update_application_device>) =>
    operation(ops.e2ee_update_application_device, { path: { grant }, body }),
  putIdentity: (body: Body<typeof ops.e2ee_put_identity>) =>
    operation(ops.e2ee_put_identity, { body }),
  putAccount: (body: Body<typeof ops.e2ee_put_account>) =>
    operation(ops.e2ee_put_account, { body }),
  registerDevice: (body: Body<typeof ops.e2ee_register_device>) =>
    operation(ops.e2ee_register_device, { body }),
  bindChallenge: (id: string) => operation(ops.e2ee_bind_challenge, { path: { id } }),
  bind: (id: string, body: Body<typeof ops.e2ee_bind>) =>
    operation(ops.e2ee_bind, { path: { id }, body }),
  userDevices: (username: string, query: Query<typeof ops.e2ee_user_devices> = {}) =>
    operation(ops.e2ee_user_devices, { path: { username }, query }),
  uploadKeyPackages: (id: string, body: Body<typeof ops.e2ee_upload_keypackages>) =>
    operation(ops.e2ee_upload_keypackages, { path: { id }, body }),
  approve: (id: string, body: Body<typeof ops.e2ee_approve>) =>
    operation(ops.e2ee_approve, { path: { id }, body }),
  approval: (id: string) => operation(ops.e2ee_approval, { path: { id } }),
  revoke: (id: string, body: Body<typeof ops.e2ee_revoke>) =>
    operation(ops.e2ee_revoke, { path: { id }, body }),
  share: (id: string) => operation(ops.e2ee_share, { path: { id } }),
  rename: (id: string, body: Body<typeof ops.e2ee_rename_device>) =>
    operation(ops.e2ee_rename_device, { path: { id }, body }),
  group: (gid: string) => operation(ops.e2ee_group, { path: { gid } }),
  createGroup: (gid: string, body: Body<typeof ops.e2ee_create_group>) =>
    operation(ops.e2ee_create_group, { path: { gid }, body }),
  commit: (gid: string, body: Body<typeof ops.e2ee_commit>) =>
    operation(ops.e2ee_commit, { path: { gid }, body }),
  handshakes: (gid: string, query: Query<typeof ops.e2ee_handshakes> = {}) =>
    operation(ops.e2ee_handshakes, { path: { gid }, query }),
  welcomes: (query: Query<typeof ops.e2ee_welcomes> = {}) =>
    operation(ops.e2ee_welcomes, { query }),
  deleteWelcome: (id: number) => operation(ops.e2ee_delete_welcome, { path: { id } }),
  groupInfo: (gid: string, query: Query<typeof ops.e2ee_group_info> = {}) =>
    operation(ops.e2ee_group_info, { path: { gid }, query }),
  externalCommit: (gid: string, body: Body<typeof ops.e2ee_external_commit>) =>
    operation(ops.e2ee_external_commit, { path: { gid }, body }),
  selfUpdate: (gid: string) => operation(ops.e2ee_self_update, { path: { gid } }),
  leave: (gid: string) => operation(ops.e2ee_leave, { path: { gid } }),
  rejoin: (gid: string) => operation(ops.e2ee_rejoin, { path: { gid } }),
  problem: (gid: string, body: Body<typeof ops.e2ee_problem>) =>
    operation(ops.e2ee_problem, { path: { gid }, body }),
  members: (gid: string, query: Query<typeof ops.e2ee_members> = {}) =>
    operation(ops.e2ee_members, { path: { gid }, query }),
  dmGroup: (id: number, body: Body<typeof ops.e2ee_dm_group>) =>
    operation(ops.e2ee_dm_group, { path: { id }, body }),
  getBackup: () => operation(ops.e2ee_get_backup, {}),
  putBackup: (body: Body<typeof ops.e2ee_put_backup>) => operation(ops.e2ee_put_backup, { body }),
  deleteBackup: (body: Body<typeof ops.e2ee_delete_backup>) =>
    operation(ops.e2ee_delete_backup, { body }),
  backupItems: (query: Query<typeof ops.e2ee_backup_items> = {}) =>
    operation(ops.e2ee_backup_items, { query }),
  putBackupItems: (body: Body<typeof ops.e2ee_put_backup_items>) =>
    operation(ops.e2ee_put_backup_items, { body }),
  annotate: (id: number, body: Body<typeof ops.e2ee_annotate>) =>
    operation(ops.e2ee_annotate, { path: { id }, body }),
  annotations: (id: number, query: Query<typeof ops.e2ee_annotations> = {}) =>
    operation(ops.e2ee_annotations, { path: { id }, query }),
  removeAnnotation: (id: number, aid: number) =>
    operation(ops.e2ee_remove_annotation, { path: { id, aid } }),
  edit: (id: number, e2ee: NonNullable<Body<typeof ops.edit_message>['e2ee']>) =>
    operation(ops.edit_message, { path: { id }, body: { e2ee } }),
  forwardPlain: (id: number, body: Body<typeof ops.e2ee_forward_plain>) =>
    operation(ops.e2ee_forward_plain, { path: { id }, body }),
}

// The tree of a group at an epoch, as the download's bytes.
export const treeOf = (gid: string, epoch: number) =>
  asked(
    operation(ops.e2ee_tree, { path: { gid }, query: { epoch } }),
    async (res: Response) => new Uint8Array(await res.arrayBuffer())
  )
