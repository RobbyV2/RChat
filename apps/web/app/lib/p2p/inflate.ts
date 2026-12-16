import { core } from './core_load'

// A small raw DEFLATE (RFC 1951) decoder and a stored-block encoder, in the P2P module. Output is
// capped so a crafted input can't expand without bound.

export class InflateError extends Error {}

export const inflateRaw = (input: Uint8Array, maxOut: number): Uint8Array => {
  try {
    return core().inflateRaw(input, maxOut)
  } catch (e) {
    throw new InflateError(e instanceof Error ? e.message : String(e))
  }
}

// Valid raw DEFLATE made of stored blocks: no compression, but any inflater reads it.
export const storeRaw = (data: Uint8Array): Uint8Array => core().storeRaw(data)
