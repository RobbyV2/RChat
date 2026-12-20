import { b64u, canonicalBytes, jsonText } from './canonical'
import { answer, core } from './core_load'
import { storeRaw } from './inflate'
import { cleanName, keyId, type Cert, type KeyPair } from './keys'

// A contact card: `rcp1.` + base64url(deflate-raw(canonical JSON)). The P2P module reads it. It carries what a contact
// needs to dial us: the identity, its device certificates (each signed by the identity key), a
// claimed name and the instance whose signaling server we use. The name is only a claim, like
// any name: a petname wins, and the safety number is what proves who it is.

export const PREFIX = 'rcp1.'
export const CARD_MAX = 2048
export const CERTS_MAX = 4

export interface Card {
  v: 1
  ik: string
  certs: Cert[]
  name: string
  // Unauthenticated hint, like the name: anyone relaying the card can change it. Never trust it
  // for routing or security; only the certs are signed.
  sig_host: string
}

export class CardError extends Error {}

export const makeCard = (ik: KeyPair, certs: Cert[], name: string, host: string): Card => ({
  v: 1,
  ik: keyId(ik.pk),
  certs,
  name: cleanName(name),
  sig_host: host,
})

const deflate = async (data: Uint8Array): Promise<Uint8Array> => {
  if (typeof CompressionStream === 'undefined') return storeRaw(data)
  try {
    // WebKit reads a Blob stream through an internal URL. A last card refresh during
    // pagehide can outlive that URL, so feed the bytes directly to the compressor.
    const input = new ReadableStream({
      start(controller) {
        controller.enqueue(data)
        controller.close()
      },
    })
    const stream = input.pipeThrough(new CompressionStream('deflate-raw'))
    return new Uint8Array(await new Response(stream).arrayBuffer())
  } catch {
    return storeRaw(data)
  }
}

export const encodeCard = async (card: Card): Promise<string> => {
  const text = PREFIX + b64u(await deflate(canonicalBytes(card)))
  if (text.length > CARD_MAX) throw new CardError('Contact card is too large')
  return text
}

export const BAD_CARD = "That isn't a valid P2P contact code"

// Checks shape and every signature.
export const checkCard = (x: unknown): Card => {
  // Fields a newer version adds are ignored and not kept (forward compatibility).
  const card = core().checkCard(jsonText(x))
  if (card === undefined) throw new CardError(BAD_CARD)
  return answer(card)
}

export const decodeCard = async (text: string): Promise<Card> => {
  const card = core().decodeCard(text)
  if (card === undefined) throw new CardError(BAD_CARD)
  return answer(card)
}

export const looksLikeCard = (text: string) => text.trim().startsWith(PREFIX)
