// Contact cards, raw DEFLATE and safety numbers: p2p/card.ts, p2p/inflate.ts, p2p/safety.ts.
import { b64u, canonicalBytes, fromB64u, utf8 } from '../../app/lib/p2p/canonical'
import {
  BAD_CARD,
  CARD_MAX,
  CERTS_MAX,
  checkCard,
  decodeCard,
  encodeCard,
  looksLikeCard,
  makeCard,
  PREFIX,
  type Card,
} from '../../app/lib/p2p/card'
import { inflateRaw, storeRaw } from '../../app/lib/p2p/inflate'
import { signCert } from '../../app/lib/p2p/keys'
import {
  checkVerifyCode,
  parseVerifyCode,
  safetyDigits,
  safetyGroups,
  verifyCheckText,
  verifyCode,
  VERIFY_PREFIX,
} from '../../app/lib/p2p/safety'
import { AT, bytesOfName, errorOf, hex, id, key, patternBytes } from './fixed'

const stored = (card: unknown) => PREFIX + b64u(storeRaw(canonicalBytes(card)))

// Raw-DEFLATE encoders are allowed to choose different valid blocks. Keep protocol fixtures
// independent of the Bun/Node zlib version by using one canonical byte stream for compressed
// inputs. Runtime encodeCard behavior is covered separately by p2p_crypto tests.
const CARD_COMPRESSED =
  'rcp1.nY7dboIwGEBfZfmumRFwoL3TVTfL-NEpIstCaqnAWmCBimxm774YsxfYuT855wKMN6oF9HYB1nCqeApIty1jNLyha5AKQGB' +
  'vzGioRHY2wuHJ73fxd0Txel9jS252-OloL2NxX2y_MncMGhRXJbfmZL3VCzrNDivRRjkRj0dnzGYknKSLxH_oJqtE-FWQXhVJD1w' +
  'CAsy7gvE7HTRoiwwQeAE1HUuGqq8yt6qLdFm_GulL3M9xYDF_KsW8Mb0ziVRgOUSvmmOwLWcfu7ZzT_Y68mLhSGO1fxbEDxd0lCe' +
  'mUeIpaNAB0n_e_zVb0ZIDgpA39PaZ5HWrAAHLqRrwnpafkg_qJvvL_AI'
const CARD_FULL_COMPRESSED =
  'rcp1.rdBJj6JQAATgvzJ5Z-mwCcqNTRBEQGWdTAwCAs2mgPB4nfnvk073eJt0Mum6V1JfvYE47YYecD_fQNyl0ZAmgCNYhqTxjxA' +
  'LkJSAA-yJ8vGhzCbSxR8m9ELkR9IhaCWmOnmScmW3YYkVzpwZK7AAxXslZ2Tt4BBFxGcXu-z9XCvFq76KBc1dJ5uzuRzX9rk0Gyt' +
  '5r1TRJa0AB6R0LOL0BwEWoC8ywIG9FVE6U7kDbDKjaYtk2x7JZBdCWbKY2OSrUu6o_aT5g8XoGtF0V8uphVevH40He_D3YalXpB2' +
  'opWa6m4jOzxRZSzxYgBFwxO_FP9zkp9vLMFbONRyK1B4aq5seNlPg-F7YE0k5yYyBdu2piySdNr7FTT7dFnagbFt64ApzZOfmavA' +
  'jv9dFSTTErR2JhwrBEMqpgMEQqR4xHWdCoBWJWLdeNaxjlHXI2le-fzepAL9h7PxKDEL2lZv6dPdEFll2aef-IGj4evnKr7B8gyE' +
  'EfRaz2KsSUsot0wxpRX-Lm3q6bZ_W-8eR9CzhOE9qtRHVDTxRjdW0fN4klFotL3tHsVQ8YGkPu7hxL25Z9VE35MFaFrsCQZ5q9Cv' +
  'cyKd8t0RNMabil276012k5xpn6Tt9Ux3toW4TopDFu0PvrrHksK9s0CthCbWOl-JvcdNPd1ueFXx9b3ZDII9VM7UT6sdb7Ztrl0e' +
  'GSqvmfcbNDT_XhIhmczrZOTN4JxrVq-CyY9pbpE-wnpHQ3Sc3UpEh-oJo_3X_-q-xTVSngANu2kUfO8952w-AA3EeDS8pjOpblb6' +
  '03fPePw'
const CARD_OVERSIZE_COMPRESSED =
  'rcp1.7djNboJAGIXhW2m-NTUCFnR2WrQVqoBVRJqGjDACHX4MjEhreu-NbXoDXTbfs3-Tsz4XiFgtGiAvF4hqRgWLgci6pgz6P2Q' +
  'JYg4E9LXq9wVPzorXP9ndNvjwqbHaVYaWr7fGw0GfB_w227wniyFIkF2TVJuaq42c0XGyd3njpya_P1jDaGJ6o3gW2nftyA25XTr' +
  'xNcnpnuVAwGBtFrEbGSRosgQILB2qWlruia5MFmWVxfPqWYmfgm5qOFpkj3M-rdXl2fSFo1mmXNYHZ1NM3rZNuzjpK38ZcCtX3N0' +
  'jN21vRgdpqCqFMQYJWiDy5-ufxpa0YEDAYzUFCY40BgIdQgghhBBCCCGE_j34PizCtGoEEIhSKnqso8UxZ72qTn7_hi8'
const INFLATE_COMPRESSED_TEXT = 'S0xKThxJCAA'
const INFLATE_COMPRESSED_NOISE =
  'AbgLR_Rjn3qQNv_oy5tvWn5STq6V7TnuiVf05i0h6nqc1lnj34FkYkISnvhqbbY9lzZpcb206DtIWTjgvsZcz6BbQrgisri5sIbx' +
  'M1XzYFd2BuGQdBCHRSgwep5VCchReZgPlZ2ZVcAF-ZY_7z6z2rnn7HccHwPVVlyp8HK15QAFCoZOEk3eSfGDTZdZUlkR_i5j5Vhz' +
  'MUqFENl5XIjP7SZhEw6JWdW-qPP7iH4pXlfsZsPuExDElek0QLIeNQRBwoPHUUu_pBjgyqk1CK00HipPL_d5clk7PWU46IVhaTTF' +
  'iFXo6e-X6ddAg5NowLHpZdttvvyEbVe98kE6I6dEFhy9Ffk2091TSj3bbtI2DVNNMuZPUKhjlSzf_Z1Ol0BKu6MD_EjFiw59XyVj' +
  'PdfmBpitqBBus4A5zuM02CGxbkWX777AepWaZzn5--RmYD7F_dxlt5Tw8BZubM-JeW1AlKyKimRrhuY8yBEYOM6BeGM5g3JOQhu_' +
  'mFmY3h74NY7U-JJPXwBPLgH7X114tt9fyg2XyjY-ZuK7YDyT3QRnkrh9VZl5XR0YvyRS0JMpEiH1PUQKIpB3LRHZ4EbdyVXtB0Jb' +
  'l9DvjisPGw2ZS_KmTfaS6HQYhmZbwJ6_cQoyR6CbUlse1GW21CM8ZAU2oRza8tgX7nSxwAuCC8myJfN3FWS6Q6VLsRxkvmbjhb6J' +
  '6CEg35cB5OWJv6QDo83CgRIVY44zSE4LvA04_satIcRz385-ZNttOzTdCOukqEkXPNGw5IDGS-4F6nvp_zZzLRk1XIqsT2USrK8j' +
  'rdhP9rMK23TXs4QBGNv1CZQ2_ZdkK6k_49LReAlNZP-2_-_ZFogr8IWKiYeOlBDz78IESs3sJP9nbXyjBukNO_eM3NfHsxx1EfSB' +
  'RpT8_uRts20ZkJXzOvxJDTwxxqIG56mNpw9-bmmhGLz6uFRoFAXLg2aZVMifiWPn6Pmc_Ch-MZzW_c9DSV9NLrXHTdpWM36zZ5lH' +
  't_T87g6kDZra-juzyMRjgSOieyFu3dYQxAv2-IwnAoQ7EUVTLb1jYd5pHnPzpddj-RYmVbgpOjh7LdMVxIMOEi_jWSuS2DQGjviu' +
  'aiaCsjYVXpjd7KiP1DdF0GkzL7nv12swRi7s_RJVu_NEiTUUsSlCC-OOu7RoFHV6ONevwQvWvcammEN_g4BcfF9tcN1-TqO9w8UW' +
  'zOoTcN590F6sSTcBHYIIfL_LQxpa0US3tDz-cvEOXcM-yBd9k-ZiasKEZnU4RVyMBs6zxSNhpGICfRi37onHH7Xf6Xit1PfWDYY0' +
  'aSCPGLnh5svE74tJnffI4Iz9LhXbIYQ20cpdHHhgENhC4jJfniHhaQ9dfhJohJf-H24oAP2zfY6LCUyB-U3X6niPNPwq2wBPNo0g' +
  'AJdfWXyzk9rj3eMHZD4NHvrZLIRomDrSXqFp-CNZJwc70wFvyZ_D178pbdARFv4FgmgasbJD_HmUmmbzcS5SgA6XqjG6TlfpNuFP' +
  '_NLSiOg0zfbxjy3zzFb_tY6l_r2K6DRb6IU-sAyRW8wjx8bZX1EDZccnID6k_hF62xOomdpaztrTxgIucrxBa0_02qa5P9fPrAj3' +
  'AQqIYh5f8Z2c1x1dsiV7QDmARo_4AUGJJfiF7F8MI6NnPZfZTxNY4v-dCq4vAwm0PM1jloEreuMT0dG4BkjNKpqwcLH9ZUgSgPwh' +
  'YGWJNiukKOv8WTVRjK-w84V4s8CjzAv9e102olpgeYTnKcQtieSRWrkX-li7vbDhcSyXGDswKM0Y6dwte2VKeowVuH_Ecz7PHJjL' +
  'CTyEpbJuYDBYMwEVEMBdIJPL2Vxua4daHufMlg7E-GnAb88UpUMSrmTgeRed_rs_YzWIT-90opVhEW03f6icDb1H7jgYiQc2hava' +
  'pO6xR-sONcV3r2tMRwVz1_EuECtjJEu1_pOwx99qD2lmHw2LSevdZNuF6S1DJ1WTy8uZj4j9mXwHvPietyOebT30mVPzNNTAN21Z' +
  'tU9MEiv8qDb3EjbeHatheJy-JvwzO9EvsfYIUbb8hPwWJloYLPG_KtcGnWD48nMalehL4gyowf_502gkqE4O5UV1nukqTKsP5uLo' +
  '9PGbB50gHtAdTP5xjMWAO656A3H-_eDFHbvhrNIfk68JcBhUkps7V41N7DOu8mdM5JepOAG7_eVeebmltMB-bZxfjrlgJRLkJmlW' +
  '_I6gZEhR7X4TgMJWc2sEEh5LTXqEQS_YtUGiZeLzA1ForjbJwxHseNPfF2lLFv1bQ4CN0jch0oPuQ7vtHA59KrPfW1wx14o9b1WF' +
  'qaxGDDrkj4pGr_bB0i1I2lfFqUJev0n8Ve7oQSoD75p9OvbaiHUKlQj4Efi5XQcxQ3IJvqESZkxjOB4OT8yMpz78NBdSDdY_wgNV' +
  '9OSRCbNFHIZg2tYHvqcw5nNvL-LEPF0jdNloLWCNozq7sPysGOYgjZ4j2E8Ntt5CdQKxeMm4LfmpkeabE_qRy9Mu-CPco0Ce8MyL' +
  'szSZK8meNf2qVOmeAm8jiwG3C2qpSCYBdUDroU_TWAQBds7novzo46nJ-kmchm3-le84rAaqELh6RyTMR8Z8_FZWR8KNH61VeU0I' +
  'Jzqwf4zgom2-qgwa4uK6pa5DUCXTJp5oVNoezWnxySeaYrOfI7_7CefyBihnLiO7mRX3cYg4XAsWcJFFW77tXGOvWkRYY2nfU8yz' +
  'zVW11aZDoUqzw6jffmjImMOJYSmiqs90HGNSnzcSvbNV3KDim8Pf13LN476Ci-_SrHYttOj7htMJIGSUzBrbKb1R7yLCmNw1aZSv' +
  '0UyliGYYyUqJD0WpTR4NxoTOQdS9uC1yMjejuPuGqSE0hsHI_dJNtWTv2yS-pFD77eBF5puqDNFyDCmqxe1DpUtNzXjEW_A-yVF0' +
  '9gMar9aRGcbkca6whQVE1Pg29Tv6uDOc927nxon99Ssw_y-XgXoESDhzk_3c1NewAPAoDzNmPeM2MFwEDgqMgPqZyBd68KIz21rY' +
  '-_mKsy8ynEbguIHkPbvCWAYZvrxXjbv-45GEZtRfYLbZ0pi3JxPnQXVDehYpnmQqSsqrIvY6VB9T7Ag2W-ZFFeUxMrnQPIJAN-MH' +
  'NAiP1dZ0FidJCGJWq2MDlG_bKU2UlrRQf8hZIZ40_SATIM5dFErFTbaefbhXsqWC4E9zPoSEzq3IECt96h5GAv6dMsRQt3P63ioU' +
  'dAyE8XHMkaNm7GzEy0IOh1LnS8svsYwkV6nKj9Esg8eK58JeRetiLZKELrDslIpVYIy06mxe4KHp9LVfN__mR_o49rQkZ2YZF7zP' +
  'ghlUspJtA_dWwapvO8-5z_pWqPBdzYZQEHriJQPNtXn6HhAXT0CsVhd8r_MY4zOTTR1upuIMh6Xk9m0NGg5EeK-LR6-wpxq2hy36' +
  'CvKBU6EYPYxuxcYrbPWKkG0iuvU8DLRv0-5xE6NXqow3Foy8ue4tMBQJDpDBXG5HeXM1BFtOse9AVXSTSIkL3OBmasbEOCZ8yMT5' +
  'DWSGHABK92dkjIdeJRdHh8d5c67RUFcCfcwyJ4ccIaQquDVUodswurqunltg3jeIFKrDNMq09MShAO3xWwhfK6XFfBl_DjAfYcFN' +
  'DOR-r1cQ9nWCmB_ZoaazTAv359CybTfHsmennwhn6iKa60RL2IYb38CBhzkNtFsIv0x43GCoXtGpl025b4xwgO-h4b30dHqmXD7G' +
  '2QSnlKwaQt_8Xq8urM7DjU3NSMKbvSZrx5cPGMYH_JwTAQ4bmfCzo7_bDz69NBPYwCLDcH93jlxEs7yhj7ZcqdQILtUE1GyvyAqI' +
  'yr4yIoEI890vClXijyA7F2GionV0n5z-x_MjMlPOIRCzumP_wrJGJ9fuVB5IWyjuSvhIz2iIySscRPq5QZxcz3oVpi213afmZbAz' +
  'MyoKd0Xy3Gho0zkbEyOnOq2SD_cjSoIepVw9Jhb6rHYGP1YoUpPtCbLo8aTMUJ-KrL8bN5zsCzLSmxlWYtwPZm31e0CACx1zkbuA' +
  '-R04hVQ'
const INFLATE_ZEROS_CAP = '7cEBDQAAAMKg909tDwcUAAAA0LkB'
const INFLATE_ZEROS_OVER = '7cEBDQAAAMKg909tDwcUAAAA0LsB'
const INFLATE_ZEROS_MEG =
  '7cExAQAAAMKg9U9tCF-gAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA' +
  'AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA' +
  'AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA' +
  'AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA' +
  'AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA' +
  'AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA' +
  'AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA' +
  'AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA' +
  'AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA' +
  'AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA' +
  'AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA' +
  'AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA' +
  'AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA' +
  'AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA-Aw'
const INFLATE_CUT = 'S0xKThw'
const fixedRaw = (text: string) => fromB64u(text)

const be = (hexText: string) => Uint8Array.from(Buffer.from(hexText, 'hex'))

export const cardsVectors = async () => {
  const ik = key('ik vera')
  const certs = [1, 2, 3, 4, 5].map(n =>
    signCert(ik, key(`dk vera ${n}`).pk, AT + n, `Device ${n}`)
  )
  const card = makeCard(ik, [certs[0]], '  Vera  ', 'chat.example.org')
  const full = makeCard(ik, certs.slice(0, CERTS_MAX), 'Vera', 'chat.example.org')
  const others = signCert(key('ik mallory'), key('dk mallory 1').pk, AT, 'Other')
  const texts: [string, string][] = [
    ['a card, compressed', CARD_COMPRESSED],
    ['a card, stored', stored(card)],
    ['four certificates', CARD_FULL_COMPRESSED],
    ['spaces around it', `  ${stored(card)}\n`],
    ['a field this version does not know', stored({ ...card, avatar: 'x' })],
    ['five certificates', stored({ ...card, certs })],
    ['no certificates', stored({ ...card, certs: [] })],
    ['a certificate of another identity', stored({ ...card, certs: [others] })],
    ['a certificate with a field added', stored({ ...card, certs: [{ ...certs[0], x: 1 }] })],
    ['a name that is not clean', stored({ ...card, name: ' Vera' })],
    ['an empty name', stored({ ...card, name: '' })],
    ['an empty host', stored({ ...card, sig_host: '' })],
    ['a host of 254 characters', stored({ ...card, sig_host: 'h'.repeat(254) })],
    ['version 2', stored({ ...card, v: 2 })],
    ['JSON that is not canonical', PREFIX + b64u(storeRaw(utf8(JSON.stringify(card))))],
    ['not JSON', PREFIX + b64u(storeRaw(utf8('hello')))],
    ['more JSON than a card may hold', CARD_OVERSIZE_COMPRESSED],
    ['a longer text than a card may be', PREFIX + b64u(storeRaw(patternBytes(1, 1600)))],
    ['not deflate', `${PREFIX}AAAA`],
    ['not base64url', `${PREFIX}***`],
    ['another prefix', `rcp2.${stored(card).slice(PREFIX.length)}`],
    ['empty', ''],
  ]
  const cards = []
  for (const [name, text] of texts) {
    let read: Card | null = null
    let error: string | null = null
    try {
      read = await decodeCard(text)
    } catch (e) {
      error = e instanceof Error ? e.message : String(e)
    }
    cards.push({ name, text, looks: looksLikeCard(text), card: read, error })
  }

  const inflated: [string, Uint8Array, number][] = [
    ['stored bytes', storeRaw(utf8('hello')), 100],
    ['an empty stored block', storeRaw(new Uint8Array(0)), 100],
    ['fixed codes', be('cb48cdc9c907003f'.slice(0, 14)), 100],
    ['compressed text', fixedRaw(INFLATE_COMPRESSED_TEXT), 1000],
    ['compressed noise', fixedRaw(INFLATE_COMPRESSED_NOISE), 4096],
    ['zeros, at the cap', fixedRaw(INFLATE_ZEROS_CAP), 4096],
    ['zeros, one past the cap', fixedRaw(INFLATE_ZEROS_OVER), 4096],
    ['a megabyte of zeros', fixedRaw(INFLATE_ZEROS_MEG), 4096],
    ['a cut stream', fixedRaw(INFLATE_CUT).subarray(0, 5), 1000],
    ['bytes after the end', Uint8Array.from([...storeRaw(utf8('hi')), 0]), 100],
    ['a stored length that does not match', be('010500fbff68656c6c6f'), 100],
    ['a reserved block type', be('07'), 100],
    ['a distance before the start', be('4b040200'.slice(0, 6)), 100],
    ['empty', new Uint8Array(0), 100],
  ]

  const a = id('ik vera')
  const b = id('ik bob')
  const nonce = bytesOfName('verify nonce', 16)
  const code = verifyCode(a, b, nonce)
  const codes: [string, string][] = [
    ['a code', code],
    ['spaces around it', ` ${code} `],
    ['another prefix', `rcv2.${code.slice(VERIFY_PREFIX.length)}`],
    ['a fourth field', VERIFY_PREFIX + b64u(canonicalBytes({ a, b, n: b64u(nonce), x: 1 }))],
    ['a short nonce', verifyCode(a, b, nonce.subarray(0, 15))],
    ['a key that is none', VERIFY_PREFIX + b64u(canonicalBytes({ a: 'x', b, n: b64u(nonce) }))],
    [
      'JSON that is not canonical',
      VERIFY_PREFIX + b64u(utf8(JSON.stringify({ b, a, n: b64u(nonce) }))),
    ],
    ['over 400 characters', VERIFY_PREFIX + 'A'.repeat(400)],
    ['not base64url', `${VERIFY_PREFIX}***`],
  ]

  return {
    v: 1,
    prefix: PREFIX,
    card_max: CARD_MAX,
    certs_max: CERTS_MAX,
    bad_card: BAD_CARD,
    made: { card, canonical: hex(canonicalBytes(card)), stored: stored(card) },
    // Stored blocks: what an encoder without compression writes.
    store: [0, 1, 5, 65_535, 65_536, 70_000].map(n => {
      const data = patternBytes(n, n)
      const out = storeRaw(data)
      return {
        len: n,
        seed: n,
        out_len: out.length,
        head: hex(out.subarray(0, 5)),
        out: out.length <= 64 ? hex(out) : null,
      }
    }),
    cards,
    checked: [
      ['a card', card],
      ['a field this version does not know', { ...card, avatar: 'x' }],
      ['not an object', 'card'],
    ].map(([name, x]) => {
      const error = errorOf(() => checkCard(x))
      return { name, x, card: error === null ? checkCard(x) : null, error }
    }),
    inflate: inflated.map(([name, input, max]) => {
      let out: Uint8Array | null = null
      const error = errorOf(() => {
        out = inflateRaw(input, max)
      })
      const got = out as Uint8Array | null
      return {
        name,
        input: b64u(input),
        max,
        error,
        out_len: got ? got.length : null,
        out: got && got.length <= 300 ? b64u(got) : null,
      }
    }),
    safety: {
      prefix: VERIFY_PREFIX,
      pairs: [
        [a, b],
        [b, a],
        [a, a],
      ].map(([x, y]) => ({ a: x, b: y, digits: safetyDigits(x, y), groups: safetyGroups(x, y) })),
      code: { a, b, nonce: b64u(nonce), text: code },
      codes: codes.map(([name, text]) => ({
        name,
        text,
        parsed: parseVerifyCode(text),
        // Scanned by `b` of `a`, by `a` of `b`, and by `b` of someone else.
        by_b_of_a: checkVerifyCode(text, b, a),
        by_a_of_b: checkVerifyCode(text, a, b),
        by_b_of_other: checkVerifyCode(text, b, id('ik mallory')),
      })),
      texts: (['ok', 'not_them', 'not_me', 'bad'] as const).map(c => ({
        c,
        text: verifyCheckText(c),
      })),
    },
  }
}
