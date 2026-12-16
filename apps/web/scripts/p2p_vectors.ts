// Writes assets/p2p/*.json: what the P2P protocol code of this build makes of fixed inputs, one
// file per area, for every implementation of the protocol to agree with. Run with
// `bun apps/web/scripts/p2p_vectors.ts [area...]` and commit the result.
import { writeFileSync } from 'node:fs'
import { ensureCrypto } from '../app/lib/__tests__/helpers/crypto'
import { ensureP2pCore } from '../app/lib/__tests__/helpers/p2p_core'
import { ensurePerms } from '../app/lib/__tests__/helpers/perms'

await ensureCrypto()
await ensurePerms()
await ensureP2pCore()
const { AREAS, assetPath, filesOf, vectorText } = await import('./p2p_vectors/areas')
const asked = process.argv.slice(2)
for (const area of asked.length ? asked : Object.keys(AREAS)) {
  const make = AREAS[area]
  if (!make) throw new Error(`no vector area ${area}`)
  for (const [file, made] of Object.entries(filesOf(area, await make())))
    writeFileSync(assetPath(file), await vectorText(file, made))
}
