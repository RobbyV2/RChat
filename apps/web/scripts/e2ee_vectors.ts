// Writes assets/e2ee/*.json: what the encryption device code of this build makes of fixed
// inputs, and (with `kept`) the storage and bundle it writes, which every build must read. Run
// with `bun apps/web/scripts/e2ee_vectors.ts [file...]` and commit the result.
import { writeFileSync } from 'node:fs'
import { ensureCrypto } from '../app/lib/__tests__/helpers/crypto'
import { e2eeWasm } from '../app/lib/__tests__/helpers/e2ee'

await ensureCrypto()
const { KEPT, MADE, assetPath, vectorText } = await import('./e2ee_vectors/files')
const { keptVectors } = await import('./e2ee_vectors/kept')
const asked = process.argv.slice(2)
for (const file of asked.length ? asked : Object.keys(MADE)) {
  const make = file === KEPT ? () => keptVectors(e2eeWasm) : MADE[file]
  if (!make) throw new Error(`no vector file ${file}`)
  writeFileSync(assetPath(file), await vectorText(file, await make()))
}
