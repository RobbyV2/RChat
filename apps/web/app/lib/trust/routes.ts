// The routes that take a sign-in token (the server's sign-in classes): a token bound to the
// device's client id and, when the body names one, to the username. A route this list misses
// still works: the refusal names the token it takes.

const SIGNIN: readonly RegExp[] = [
  /^\/auth\/login$/,
  /^\/auth\/register$/,
  /^\/auth\/move$/,
  /^\/auth\/recovery$/,
  /^\/auth\/recovery\/challenge$/,
  /^\/auth\/second_factor$/,
  /^\/auth\/forward\/exchange$/,
  /^\/auth\/oidc\/exchange$/,
  /^\/auth\/oidc\/exchange\/confirmation$/,
  /^\/servers\/[^/]+\/guest_access$/,
  /^\/widgets\/[^/]+\/guest-access$/,
]

export const SIGNIN_ROUTES = SIGNIN

const bare = (path: string) => path.split('?')[0]

export const isSigninRoute = (path: string): boolean => SIGNIN.some(r => r.test(bare(path)))

// The routes the server never asks a token for (its exempt rows): what a client reads before it
// can solve, the images of addresses, navigations, other services' calls and socket upgrades.
// They go without solving first.
const EXEMPT: readonly (readonly [string, RegExp])[] = [
  ['GET', /^\/auth\/words\/[^/]+$/],
  ['GET', /^\/brand$/],
  ['GET', /^\/health$/],
  ['GET', /^\/instance$/],
  ['GET', /^\/network\/self$/],
  ['POST', /^\/pow\/challenge$/],
  ['POST', /^\/pow\/pass$/],
  ['GET', /^\/pow\/status$/],
  ['POST', /^\/pow\/token$/],
  ['GET', /^\/ready$/],
  ['GET', /^\/settings$/],
  ['GET', /^\/openapi\.json$/],
  ['GET', /^\/applications\/[^/]+\/icon$/],
  ['GET', /^\/avatars\/[^/]+$/],
  ['GET', /^\/avatars\/[^/]+\/[^/]+$/],
  ['GET', /^\/avatars\/[^/]+\/[^/]+\/animated$/],
  ['GET', /^\/auth\/oidc\/[^/]+\/callback$/],
  ['GET', /^\/auth\/oidc\/[^/]+\/start$/],
  ['GET', /^\/widgets\/[^/]+\/framing$/],
  ['POST', /^\/auth\/oidc\/[^/]+\/backchannel_logout$/],
  ['GET', /^\/internal\/bridge\/link$/],
  ['POST', /^\/p2p\/hooks\/[^/]+\/[^/]+$/],
  ['GET', /^\/webhooks\/[^/]+\/[^/]+$/],
  ['POST', /^\/webhooks\/[^/]+\/[^/]+$/],
  ['DELETE', /^\/webhooks\/[^/]+\/[^/]+\/messages\/[^/]+$/],
  ['PATCH', /^\/webhooks\/[^/]+\/[^/]+\/messages\/[^/]+$/],
  ['GET', /^\/move\/relay$/],
  ['GET', /^\/p2p\/pipe$/],
  ['GET', /^\/sfu\/ws$/],
]

export const EXEMPT_ROUTES = EXEMPT

export const isExemptRoute = (method: string, path: string): boolean =>
  EXEMPT.some(([m, r]) => m === method.toUpperCase() && r.test(bare(path)))

// The username a sign-in body names, as the server reads it.
export const bodyUsername = (body: unknown): string | undefined => {
  if (typeof body !== 'object' || body === null || body instanceof Blob) return undefined
  if (typeof FormData !== 'undefined' && body instanceof FormData) return undefined
  const name = (body as { username?: unknown }).username
  return typeof name === 'string' ? name : undefined
}
