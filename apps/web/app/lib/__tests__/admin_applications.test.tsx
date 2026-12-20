import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { ApplicationReviewPanel } from '../../components/admin/applications'
import type { ApplicationReview } from '../api/gen'
import { rowAbout } from '../reports'

const review: ApplicationReview = {
  application: {
    id: 'weather',
    name: 'Weather map',
    paused: false,
    verified: false,
    may_ask_admin: false,
    admin_requested: true,
    grants: 3,
  },
  owners: [
    { uid: 4, username: 'lee', seat: '', state: 'active' },
    { uid: 5, username: 'fran', seat: '', state: 'lapsed' },
  ],
  source: 'manual',
  kind: 'oauth',
  paused_by: null,
  scopes: ['openid', 'profile'],
  scopes_off: ['profile'],
  redirect_uris: ['https://weather.example/login'],
  last_used_at: null,
  reports: 2,
  audit: [{ id: 3, action: 'site.pause', actor: null, at: 50, detail: {} }],
}

const panel = (data: ApplicationReview) =>
  renderToStaticMarkup(<ApplicationReviewPanel review={data} refresh={() => {}} />)

test('site reviews show owners, current permissions, grants, destinations and recent changes', () => {
  const html = panel(review)
  for (const label of [
    'Weather map',
    '3 grants',
    '2 reports',
    'Never used',
    'weather.example',
    'Turn on',
    'Turn off',
    'Assign owner',
    'Pause',
    'Verify',
    'Delete application',
    'site.pause',
  ])
    expect(html).toContain(label)
  expect(html.match(/Remove lapsed owner/g)).toHaveLength(1)
  expect(html).toContain('streamer')
})

test('the site can only approve a request the owners made', () => {
  const pending = panel(review)
  expect(pending).toContain('Approve request')
  expect(pending).toContain('Decline request')
  expect(pending).not.toContain('Withdraw approval')
  const application = { ...review.application, admin_requested: false }
  const noRequest = panel({ ...review, application })
  expect(noRequest).not.toContain('Approve request')
  expect(noRequest).not.toContain('Decline request')
  const approved = panel({
    ...review,
    application: { ...application, may_ask_admin: true, paused: true, verified: true },
    paused_by: 'site',
  })
  expect(approved).toContain('Withdraw approval')
  expect(approved).toContain('Resume')
  expect(approved).toContain('Unverify')
  expect(approved).not.toContain('Approve request')
})

test('instance reports distinguish an application from a server using the same reasons', () => {
  expect(rowAbout({ target_kind: 'application', form_label: 'Report a server' })).toBe(
    'Application'
  )
})
