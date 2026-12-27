import type { AuthInfo } from './api/gen'

type RegistrationPolicy = Pick<AuthInfo, 'registration' | 'password_login'>

// A code may assign a profile that permits passwords even when the default
// profile doesn't. If discovery and settings disagree, keep the stricter rule.
export function registrationOffer(
  site: RegistrationPolicy,
  auth: RegistrationPolicy = site,
  signupPage = false
) {
  const allows = (p: RegistrationPolicy) => p.registration === 'open' || p.registration === 'codes'
  if (!allows(site) || !allows(auth)) return 'closed'
  if (site.registration === 'codes' || auth.registration === 'codes') return 'codes'
  if (site.password_login && auth.password_login) return 'open'
  return signupPage ? 'codes' : 'closed'
}

export const acceptsRegistration = (auth: RegistrationPolicy) =>
  registrationOffer(auth) !== 'closed'

// Never accept a code in the query string. Only the sign-up route may consume
// the fragment, which is removed before the recipient enters credentials.
export function codeFromLink(path: string) {
  if (!/^\/signup\/?#/.test(path)) return null
  const codes = new URLSearchParams(path.slice(path.indexOf('#') + 1)).getAll('code')
  return codes.length === 1 && codes[0].length <= 1024 ? codes[0] : null
}

export function registrationLinks(origin: string, code: string) {
  const site = new URL(origin)
  const fragment = '#code=' + encodeURIComponent(code)
  return {
    web: site.origin + '/signup/' + fragment,
    app: 'rchat://' + site.host + '/signup' + fragment,
  }
}
