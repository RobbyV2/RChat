// A real HTTP server and a disposable database, using the same routes as the signup form.
import assert from 'node:assert/strict'
import type {
  AuthResp,
  IssuedRegistrationCode,
  RegistrationAccounts,
  RegistrationCode,
  RegistrationPreview,
} from '../../apps/web/app/lib/api/gen'
import { withSite } from './instance'

await withSite(async ({ register, api, password }) => {
  const admin = await register('owner')
  const path = '/admin/registration_codes'
  const mode = (registration: 'open' | 'codes' | 'closed') =>
    api('/admin/settings', 'PATCH', admin, { registration })
  const create = (username: string, code?: string, status = 200) =>
    api<AuthResp>(
      '/auth/register',
      'POST',
      undefined,
      {
        username,
        password,
        code,
        avatar_kind: 'identicon',
      },
      status
    )
  const issue = (max_uses: number, code?: string) =>
    api<IssuedRegistrationCode>(path, 'POST', admin, { max_uses, code, label: 'internal cohort' })

  await mode('codes')
  const { code, registration } = await issue(1)
  const entry = path + '/' + registration.id
  const check = (status = 200) =>
    api<RegistrationPreview>('/auth/registration/check', 'POST', undefined, { code }, status)
  const preview = await check()
  assert.equal(preview.ok, true)
  assert.equal(preview.label, null)
  assert(!JSON.stringify(preview).includes('internal cohort'))
  await create('visitor', undefined, 400)
  const first = await create('reader', code)
  assert.equal(first.user.is_site_admin, false)
  await check(400)
  const spent = await api<RegistrationCode>(entry, 'GET', admin)
  assert.equal(spent.status, 'used_up')
  assert.equal(spent.uses, 1)
  assert(!Object.hasOwn(spent, 'code'))

  const renewed = await issue(3, code)
  assert.equal(renewed.registration.id, registration.id)
  assert.equal(renewed.registration.uses, 1)
  await create('writer', code)
  await api(entry + '/revoke', 'POST', admin)
  await check(400)
  const history = await api<RegistrationAccounts>(entry + '/accounts', 'GET', admin)
  assert.deepEqual(history.items.map(row => row.username).sort(), ['reader', 'writer'])
  await api('/me/policy', 'GET', first.token)

  await issue(3, code)
  await mode('closed')
  await check(404)
  await create('visitor', code, 404)
  await mode('open')
  await create('visitor')
  assert.equal((await api<RegistrationCode>(entry, 'GET', admin)).uses, 2)
  console.log('Verified signup modes, code history and existing account access after revocation.')
})
