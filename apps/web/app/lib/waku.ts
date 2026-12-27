import { wakuAccounts } from './waku/relay'

export type { WakuMesh, WakuNode } from './waku/relay'

export const { bindWakuNode, wakuMeshAvailable, openWakuMesh } = wakuAccounts()
