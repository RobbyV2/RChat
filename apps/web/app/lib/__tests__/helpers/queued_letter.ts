import { PeerLetters } from '../../p2p/letters/adapter'
import { address } from '../../p2p/letters/objects'
import { LOCAL } from '../../p2p/limits'
import type { ManualClock } from '../p2p_net'
import type { Member } from '../p2p_server_net'

// The recipient is offline. A real send commits the signed object, the
// author's copy, the thread and its pending delivery in one transaction.
export async function queueLetter(
  { node, store }: Pick<Member, 'node' | 'store'>,
  peer: string,
  clock: ManualClock
) {
  const letters = new PeerLetters({ node, store, clock, perMinute: LOCAL.sync.pushPerMin })
  try {
    const { cid } = await letters.send({
      subject: 'Garden',
      body: 'Bring the seed packets.',
      to: [address(peer)],
      cc: [],
      bcc: [],
    })
    await letters.update(cid, 'pin')
    return cid
  } finally {
    letters.stop()
  }
}
