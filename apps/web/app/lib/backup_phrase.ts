import { hkdf } from './crypto/kdf'
import { ready } from './crypto/load'
import {
  entropyToMnemonic,
  generateMnemonic,
  mnemonicToEntropy,
  mnemonicToSeed,
  validateMnemonic,
} from '@scure/bip39'
import { wordlist } from '@scure/bip39/wordlists/english.js'
import { utf8 } from './p2p/canonical'

export type KeyPurpose = 'account' | 'p2p' | 'backup' | 'e2ee'

export const WORDS: readonly string[] = wordlist
export const PHRASE_LENGTH = 12
export const P2P_PHRASE_LENGTH = 24
const KNOWN = new Set(WORDS)
const qrPrefix = (p2p: boolean) => (p2p ? 'rchat-p2p-key:1:' : 'rchat-backup:1:')
const PREFIX_LETTERS = 4
export const CHECK_COUNT = 3
// Format characters (zero-width spaces and joiners, direction marks, soft hyphens) never show.
const INVISIBLE = /\p{Cf}/gu
const POSITION = /^\d{1,2}[.)]?$/

const clean = (text: string) => text.normalize('NFKD').replace(INVISIBLE, '').toLowerCase()

// Words from typed or pasted text. Position numbers, as in a copied list, are never list words.
export const tokens = (text: string) =>
  clean(text)
    .split(/[\s,]+/u)
    .filter(t => t && !POSITION.test(t))

// A list word as typed, or the one list word that starts with at least 4 typed letters.
export const expand = (token: string): string | null => {
  if (KNOWN.has(token)) return token
  if (token.length < PREFIX_LETTERS) return null
  const hits = WORDS.filter(w => w.startsWith(token))
  return hits.length === 1 ? hits[0] : null
}

export const generate = () => generateMnemonic(wordlist, 128).split(' ')

export const normalize = (text: string, p2p = false): string[] | null => {
  const parts = tokens(text)
  if (parts.length !== (p2p ? P2P_PHRASE_LENGTH : PHRASE_LENGTH)) return null
  const words = parts.map(expand)
  if (words.some(w => w === null)) return null
  const full = words as string[]
  return validateMnemonic(full.join(' '), wordlist) ? full : null
}

// These words encode the existing identity key directly. They never go through seed().
export const p2pKeyWords = (bytes: Uint8Array): string[] => {
  if (bytes.length !== 32) throw new Error('Invalid P2P identity key')
  return entropyToMnemonic(bytes, wordlist).split(' ')
}

export const p2pKeySeed = (words: string[]): Uint8Array => {
  const full = words.length === P2P_PHRASE_LENGTH && normalize(words.join(' '), true)
  if (!full) throw new Error('Check the 24 words of your P2P identity')
  return mnemonicToEntropy(full.join(' '), wordlist)
}

// The phrase's seed. The keys derived from it go through the crypto module, loaded here.
export const seed = async (words: string[]) => {
  await ready()
  return mnemonicToSeed(words.join(' '), '')
}

export const derive = (seed: Uint8Array, purpose: KeyPurpose) =>
  hkdf('sha256', seed, new Uint8Array(0), utf8(`rchat-${purpose}-v1`), 32)

// What a backup phrase proof signs with the account key: the purpose, account and challenge
// nonce it answers, and what the purpose is about.
export const phraseMessage = (purpose: string, username: string, nonce: string, context: string) =>
  utf8(['rchat-recovery1', purpose, username, nonce, context].join('\0'))

export const qrPayload = (words: string[]) =>
  `${qrPrefix(words.length === P2P_PHRASE_LENGTH)}${words.join(' ')}`

// Only what `qrPayload` writes: exact list words, one space apart, with a good checksum.
export const parseQr = (text: string, p2p = false) => {
  const payload = text.trim()
  const prefix = qrPrefix(p2p)
  if (!payload.startsWith(prefix)) return null
  const body = payload.slice(prefix.length)
  const words = body.split(' ')
  if (words.length !== (p2p ? P2P_PHRASE_LENGTH : PHRASE_LENGTH)) return null
  return words.every(w => KNOWN.has(w)) && validateMnemonic(body, wordlist) ? words : null
}

export const suggest = (prefix: string, max = 4) => {
  const p = clean(prefix).trim()
  if (!p) return []
  const out: string[] = []
  for (const w of WORDS) {
    if (out.length >= max) break
    if (w.startsWith(p)) out.push(w)
  }
  return out
}

const randomUnit = () => crypto.getRandomValues(new Uint32Array(1))[0] / 2 ** 32

export const pickCheck = (rand: () => number = randomUnit): [number, number, number] => {
  const spots = Array.from({ length: PHRASE_LENGTH }, (_, i) => i)
  for (let i = 0; i < CHECK_COUNT; i++) {
    const j = i + Math.min(PHRASE_LENGTH - i - 1, Math.floor(rand() * (PHRASE_LENGTH - i)))
    ;[spots[i], spots[j]] = [spots[j], spots[i]]
  }
  const [a, b, c] = spots.slice(0, CHECK_COUNT).sort((x, y) => x - y)
  return [a, b, c]
}

export const checkAnswers = (words: string[], picks: number[], answers: string[]) =>
  picks.length === CHECK_COUNT &&
  answers.length === CHECK_COUNT &&
  picks.every((p, i) => words[p] !== undefined && expand(clean(answers[i]).trim()) === words[p])

// A QR payload or a whole phrase replaces every slot. Other input fills from `at`.
export const spread = (slots: string[], at: number, text: string) => {
  const t = text.trim()
  const prefix = qrPrefix(slots.length === P2P_PHRASE_LENGTH)
  const qr = t.startsWith(prefix) ? tokens(t.slice(prefix.length)) : null
  const parts = qr ?? tokens(t)
  const whole = qr !== null || parts.length === slots.length
  const start = whole ? 0 : Math.max(0, Math.min(at, slots.length - 1))
  const next = whole ? Array<string>(slots.length).fill('') : slots.slice()
  parts.slice(0, slots.length - start).forEach((w, i) => (next[start + i] = w))
  return { slots: next, overflow: parts.length > slots.length - start }
}

export const OVERFLOW = "That's more than 12 words"
export const WRONG_WORDS = 'Check the words: one of them is wrong'

// A full set that fails is reported once the focused field holds a word, not while it is typed.
export const phraseProblem = (slots: string[], overflow: boolean, focus: number | null) => {
  const p2p = slots.length === P2P_PHRASE_LENGTH
  if (overflow) return p2p ? "That's more than 24 words" : OVERFLOW
  if (slots.some(s => !s)) return null
  if (focus !== null && expand(slots[focus]) === null) return null
  return normalize(slots.join(' '), p2p) ? null : WRONG_WORDS
}

// Typing into field `at`. A whole phrase (words or QR text) fills every field; a word
// followed by a space or comma is done and focus moves on; anything else stays as typed, so a space
// inside a word never writes into the next field.
export const typeInto = (slots: string[], at: number, value: string) => {
  const t = value.trim()
  const prefix = qrPrefix(slots.length === P2P_PHRASE_LENGTH)
  const body = t.startsWith(prefix) ? t.slice(prefix.length) : t
  if (tokens(body).length === slots.length) return { ...spread(slots, at, value), next: null }
  const done = /^([^\s,]+)[\s,]+$/u.exec(value)
  const word = /^[\s,]*$/u.test(value) ? '' : (done?.[1] ?? value).toLowerCase()
  return {
    slots: slots.map((s, i) => (i === at ? word : s)),
    overflow: false,
    next: done && at < slots.length - 1 ? at + 1 : null,
  }
}

// Enter takes the one suggestion left, else moves on; in the last field it submits the form.
export const enterAction = (slots: string[], at: number): { take: string } | 'next' | 'submit' => {
  const typed = slots[at]
  const hits = typed ? suggest(typed, 2) : []
  if (hits.length === 1 && hits[0] !== typed) return { take: hits[0] }
  return at < slots.length - 1 ? 'next' : 'submit'
}
