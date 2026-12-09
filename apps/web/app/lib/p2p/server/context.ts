import type { Servers } from './index'

// What the server modules read and call of the facade: the Servers instance itself, seen
// through the members they use (private ones too).
export interface ServerCtx {
  aimed: Servers['aimed']
  arriveFns: Servers['arriveFns']
  author: Servers['author']
  changed: Servers['changed']
  check: Servers['check']
  checkMigrated: Servers['checkMigrated']
  clock: Servers['clock']
  coAsks: Servers['coAsks']
  codeOpen: Servers['codeOpen']
  codeUseOf: Servers['codeUseOf']
  content: Servers['content']
  db: Servers['db']
  deps: Servers['deps']
  dropEmpty: Servers['dropEmpty']
  emit: Servers['emit']
  emitNow: Servers['emitNow']
  ensureRt: Servers['ensureRt']
  evictForSpace: Servers['evictForSpace']
  followDelivery: Servers['followDelivery']
  frozen: Servers['frozen']
  gossip: Servers['gossip']
  holding: Servers['holding']
  host: Servers['host']
  idents: Servers['idents']
  isDmId: Servers['isDmId']
  joinedOthers: Servers['joinedOthers']
  learn: Servers['learn']
  load: Servers['load']
  local: Servers['local']
  loadChannel: Servers['loadChannel']
  loadThread: Servers['loadThread']
  locked: Servers['locked']
  lostByCascade: Servers['lostByCascade']
  markRead: Servers['markRead']
  may: Servers['may']
  me: Servers['me']
  memberFrames: Servers['memberFrames']
  modSeq: Servers['modSeq']
  moderate: Servers['moderate']
  myMembership: Servers['myMembership']
  nameOf: Servers['nameOf']
  profileName: Servers['profileName']
  pausedCodes: Servers['pausedCodes']
  pinRows: Servers['pinRows']
  prefer: Servers['prefer']
  purge: Servers['purge']
  putRoom: Servers['putRoom']
  readOnly: Servers['readOnly']
  redeemers: Servers['redeemers']
  redeemersOf: Servers['redeemersOf']
  redeeming: Servers['redeeming']
  redeems: Servers['redeems']
  reportsChanged: Servers['reportsChanged']
  request: Servers['request']
  rooms: Servers['rooms']
  rootOf: Servers['rootOf']
  rows: Servers['rows']
  rt: Servers['rt']
  rts: Servers['rts']
  saving: Servers['saving']
  searchCache: Servers['searchCache']
  started: Servers['started']
  stopped: Servers['stopped']
  storageFull: Servers['storageFull']
  storeLimits: Servers['storeLimits']
  sumOf: Servers['sumOf']
  sync: Servers['sync']
  take: Servers['take']
  updateRoom: Servers['updateRoom']
  voice: Servers['voice']
  vouchedBy: Servers['vouchedBy']
  waiters: Servers['waiters']
  withDevice: Servers['withDevice']
  xferAsks: Servers['xferAsks']
}

// A module's operations with the facade already handed over: each `fn(cx, ...rest)` named
// becomes `fn(...rest)`.
export type Bound<M, K extends keyof M> = {
  readonly [N in K]: M[N] extends (cx: ServerCtx, ...rest: infer A) => infer R
    ? (...rest: A) => R
    : never
}

export const bindModule = <M, K extends keyof M>(
  mod: M,
  cx: ServerCtx,
  names: readonly K[]
): Bound<M, K> => {
  const out: Partial<Record<K, unknown>> = {}
  for (const name of names) {
    const fn = mod[name] as (cx: ServerCtx, ...rest: unknown[]) => unknown
    out[name] = (...rest: unknown[]) => fn(cx, ...rest)
  }
  return out as Bound<M, K>
}
