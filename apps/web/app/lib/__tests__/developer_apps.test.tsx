import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { ApplicationTile } from '../../components/settings/developer/applications'
import type { Editor } from '../../components/settings/developer/editor'
import { ProposalCard } from '../../components/settings/developer/proposal'
import { SignIn, SignInLink } from '../../components/settings/developer/sign_in'
import { ApplicationIdentity } from '../../components/oauth/application_permissions'
import type { ApplicationCard, ApplicationProposal, ApplicationSummary } from '../api/gen'

const app: ApplicationSummary = {
  id: 'app_a',
  name: 'City weather',
  member_id: 12,
  verified: true,
  role: 'owner',
  paused: false,
  icon_color: null,
  icon_kind: 'identicon',
  created_at: 1,
  rev: 1,
}
const proposal: ApplicationProposal = {
  change: 'seat',
  id: 3,
  proposer: 12,
  status: 'open',
  yes: [12],
  no: [],
  voters: [12, 31],
  need: 2,
  created_at: 1,
  closes_at: 2,
  time_locked: false,
  closed_at: null,
  detail: { action: 'seat', server: 'club', overlap: [12] },
}

test('developer entries name the application, role and verification', () => {
  const html = renderToStaticMarkup(<ApplicationTile app={app} open={() => {}} />)
  expect(html).toContain('City weather')
  expect(html).toContain('owner')
  expect(html).toContain('Verified')
  expect(html).toContain('streamer')
})

test('the Open action can wrap to keep the application name readable', () => {
  const html = renderToStaticMarkup(<ApplicationTile app={app} open={() => {}} />)
  const row = html.slice(0, html.indexOf('City weather'))
  expect(row).toContain('flex-wrap')
  expect(row).toContain('basis-40')
  expect(row).toContain('wrap-anywhere')
})

test('a viewer can read a long redirect without gaining edit or sign-in link actions', () => {
  const redirect = 'https://example.test/' + 'callback'.repeat(32)
  const unexpected = () => {
    throw new Error('Viewing an application should not start an action.')
  }
  const editor: Editor = {
    detail: {
      application: { ...app, role: 'viewer' },
      settings: { name: app.name, redirect_uris: [redirect], scopes: ['openid', 'profile'] },
      secrets: [],
      subject_group: app.id,
    },
    owner: false,
    revision: 1,
    saveLabel: 'Save',
    apply: unexpected,
    credential: unexpected,
    confirm: unexpected,
    edit: unexpected,
    refresh: unexpected,
  }
  const html = renderToStaticMarkup(<SignIn editor={editor} />)
  expect(html).toContain('Only owners can change sign-in settings.')
  expect(html).toContain(redirect)
  expect(html).toMatch(/<span[^>]*streamer[^>]*wrap-anywhere[^>]*>https:/)
  expect(html).toMatch(/<fieldset[^>]*disabled/)
  expect(html).not.toMatch(/New redirect address|Add a permission|Make optional|>Remove</)
  expect(renderToStaticMarkup(<SignInLink editor={editor} />)).toBe('')
})

test('a proposal explains manager overlap and offers only eligible voters a vote', () => {
  const mark = (vote?: (yes: boolean) => void) =>
    renderToStaticMarkup(
      <ProposalCard
        proposal={proposal}
        vote={vote}
        members={[
          {
            display_name: 'Lee',
            uid: 12,
            state: 'active',
            role: 'owner',
            added_at: 1,
            expires_at: null,
            inactive_since: null,
          },
        ]}
      />
    )
  expect(mark()).toContain('Needs 2 of 2')
  expect(mark()).toContain('Lee')
  expect(mark()).toContain('cannot vote for it')
  expect(mark()).not.toContain('Vote yes')
  const votes = [...mark(() => {}).matchAll(/<button[^>]*class="([^"]*)"[^>]*>(.*?)<\/button>/g)]
  expect(votes.map(([, , label]) => label)).toEqual(['Vote yes', 'Vote no'])
  expect(votes[0][1]).toBe(votes[1][1])
})

test('application identity only shows server relationships supplied to this account', () => {
  const card: ApplicationCard = {
    ...app,
    owners: ['Lee'],
    run_with: null,
    description: null,
    homepage_url: null,
    terms_url: null,
    privacy_url: null,
  }
  const mark = (application: ApplicationCard) =>
    renderToStaticMarkup(<ApplicationIdentity application={application} />)
  expect(mark(card)).not.toContain('Endorsed by')
  const shown = mark({ ...card, run_with: 'Workshop', endorsed_by: ['Club'] })
  for (const text of ['Run with', 'Workshop', 'Endorsed by', 'Club']) expect(shown).toContain(text)
})
