// Writes assets/e2ee/*.json: what the browser's encryption code of this build makes of fixed
// inputs. Run with `bun apps/web/scripts/e2ee_vectors.ts [file...]` and commit the result.
import { writeFileSync } from 'node:fs'
import { ensureCrypto } from '../app/lib/__tests__/helpers/crypto'

await ensureCrypto()
const { MADE, assetPath, vectorText } = await import('./e2ee_vectors/files')
const asked = process.argv.slice(2)
for (const file of asked.length ? asked : Object.keys(MADE)) {
  const make = MADE[file]
  if (!make) throw new Error(`no vector file ${file}`)
  writeFileSync(assetPath(file), await vectorText(file, await make()))
}
