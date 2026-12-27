import { expect, test } from 'bun:test'
import type { AuthInfo } from '../api/gen'
import { passwordSignup, siteSettings } from '../features'
import {
  acceptsRegistration,
  codeFromLink,
  registrationLinks,
  registrationOffer,
} from '../registration'
import { invalidCode, registrationCode } from '../registration_code'

const auth = (registration: AuthInfo['registration']): AuthInfo => ({
  registration,
  password_login: true,
  providers: [],
  client_return: null,
  confirm_login: null,
})

test('registration codes use one validation rule on the client', () => {
  expect(registrationCode('  one-two-three-four  ')).toBe('one-two-three-four')
  expect(registrationCode('a custom code with enough length')).toBe(
    'a custom code with enough length'
  )
  expect(registrationCode('not-a-code')).toBeNull()
  expect(registrationCode('one-two-three-four\n')).toBe('one-two-three-four')
  expect(registrationCode('a-me-up-it')).toBe('a-me-up-it')
  expect(registrationCode('xx-me-up-it')).toBeNull()
  expect(registrationCode('one-two-\nthree-four')).toBeNull()
  expect(registrationCode('x'.repeat(200))).toHaveLength(200)
  expect(registrationCode('x'.repeat(201))).toBeNull()
  expect(invalidCode).toContain('code')
})

test('registration mode accepts password accounts only when the site allows them', () => {
  expect(acceptsRegistration(auth('open'))).toBe(true)
  expect(acceptsRegistration(auth('codes'))).toBe(true)
  expect(acceptsRegistration(auth('closed'))).toBe(false)
  expect(acceptsRegistration({ ...auth('codes'), password_login: false })).toBe(true)
  const off = { ...auth('open'), password_login: false }
  expect(registrationOffer(off)).toBe('closed')
  expect(registrationOffer(off, auth('open'), true)).toBe('codes')
  expect(registrationOffer(auth('open'), off, true)).toBe('codes')
  expect(registrationOffer(auth('open'), auth('codes'))).toBe('codes')
  expect(registrationOffer(auth('open'), auth('closed'), true)).toBe('closed')
  expect(registrationOffer(auth('sso'), auth('codes'), true)).toBe('closed')
  expect(
    passwordSignup(
      siteSettings({
        registration: 'codes',
        password_login: true,
        e2ee_compliance_key: null,
        asset_previews: true,
        asset_uploads: true,
        guests_enabled: true,
        profanity_filter: true,
      })
    )
  ).toBe(true)
  expect(acceptsRegistration(auth('sso'))).toBe(false)
})

test('signup code fragments are consumed only on the signup path', () => {
  expect(codeFromLink('/signup/#code=one-two-three-four')).toBe('one-two-three-four')
  expect(codeFromLink('/login/#code=one-two-three-four')).toBeNull()
  expect(codeFromLink('/signup/?code=one-two-three-four')).toBeNull()
  const links = registrationLinks('https://chat.example', 'one-two-three-four')
  expect(links.web).toBe('https://chat.example/signup/#code=one-two-three-four')
  expect(links.app).toBe('rchat://chat.example/signup#code=one-two-three-four')
})

test('links round-trip reserved text and reject ambiguous fragments', () => {
  const code = 'a+b=# and /% é'
  const links = registrationLinks('https://host.test:3443/', code)
  for (const link of [links.web, links.app]) {
    const url = new URL(link)
    expect(url.host).toBe('host.test:3443')
    expect(url.search).toBe('')
    expect(codeFromLink(url.pathname + url.hash)).toBe(code)
  }
  expect(codeFromLink('/signup/#code=one&code=two')).toBeNull()
  expect(codeFromLink('/signup/#code=' + 'x'.repeat(1025))).toBeNull()
  expect(registrationCode('  ' + '🎁'.repeat(100) + '  ')).toHaveLength(200)
  expect(registrationCode('🎁'.repeat(101))).toBeNull()
  expect(registrationCode(' '.repeat(1020) + 'valid secret')).toBeNull()
})
