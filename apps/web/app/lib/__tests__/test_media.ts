import { createIceCache } from '../ice'
import { createHomeConnection } from '../instances'
import { P2pManager } from '../p2p'
import { createRelayBook } from '../relays'
import { OPEN_GATE } from '../mic_gate'
import { RAW_MIC, type MicSource } from '../mic'
import { PLAIN_SHARE } from '../screen'

export function createTestMedia(conn = createHomeConnection()) {
  const ice = createIceCache(conn)
  const relays = createRelayBook(ice)
  return {
    conn,
    ice,
    relays,
    createFileManager: (mic: MicSource = RAW_MIC) =>
      new P2pManager(conn, ice, relays, OPEN_GATE, mic, PLAIN_SHARE),
  }
}
