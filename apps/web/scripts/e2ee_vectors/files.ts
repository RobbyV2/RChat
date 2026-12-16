// Every vector file of the encryption device code: the ones made again on every run, and the
// one made once and kept.
import { fileURLToPath } from 'node:url'
import { format, resolveConfig } from 'prettier'
import { deviceVectors, policyVectors } from './device'

export const MADE: Record<string, () => Promise<unknown>> = {
  device: deviceVectors,
  policy: policyVectors,
}

export const KEPT = 'kept'

export const assetPath = (file: string) =>
  fileURLToPath(new URL(`../../../../assets/e2ee/${file}.json`, import.meta.url))

// A file as it is committed: what it holds, as JSON holds it.
export const vectorText = async (file: string, made: unknown) =>
  format(JSON.stringify(made), { ...(await resolveConfig(assetPath(file))), parser: 'json' })
