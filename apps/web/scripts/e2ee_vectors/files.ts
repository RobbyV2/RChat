// Every vector file of the encryption device code: the ones made again on every run, and the
// one made once and kept.
import { readFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { format, resolveConfig } from 'prettier'
import { deviceVectors, policyVectors } from './device'

export const MADE: Record<string, () => Promise<unknown>> = {
  device: deviceVectors,
  policy: policyVectors,
}

export const KEPT = 'kept'

// Sections whose code went from the browser: the files keep them as they were, and the device
// core alone is held to them.
export const FROZEN: Record<string, readonly string[]> = { device: ['leaf_map'] }

export const assetPath = (file: string) =>
  fileURLToPath(new URL(`../../../../assets/e2ee/${file}.json`, import.meta.url))

// A file as it is committed: what it holds, as JSON holds it, with its frozen sections as kept.
export const vectorText = async (file: string, made: unknown) => {
  const frozen = FROZEN[file] ?? []
  const kept: Record<string, unknown> = frozen.length
    ? (JSON.parse(readFileSync(assetPath(file), 'utf8')) as Record<string, unknown>)
    : {}
  const whole = { ...(made as Record<string, unknown>) }
  for (const k of frozen) if (k in kept) whole[k] = kept[k]
  return format(JSON.stringify(whole), {
    ...(await resolveConfig(assetPath(file))),
    parser: 'json',
  })
}
