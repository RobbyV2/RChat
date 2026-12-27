'use client'

import { useContext, useId, useState } from 'react'
import { useAccount, useStore } from '../../lib/client/react'
import { notAName } from '../../lib/label'
import type { SocialPolicy } from '../../lib/profile_posts/social_access'
import {
  changeSocialPreference,
  readSocialPreferences,
} from '../../lib/social_preferences/requests'
import {
  needsReview,
  newestFirst,
  reviews,
  socialAccount,
  socialChoices,
  socialGroups,
  unavailableReason,
  type Preference,
  type Review,
} from '../../lib/social_preferences'
import { ActivityPubConnections } from '../activitypub/feed'
import { Button } from '../controls'
import { Stack } from '../layout'
import { Refreshed, useAccountWork, useAction } from '../loaded'
import { Choice, SettingNotes, SettingSwitch } from '../settings_fields'
import { PageGroups, PageRow } from '../settings_page'
import { SettingsSectionVisible } from '../settings_section_visible'
import { useConfirmation } from '../sso/use_confirmation'
import { Dialog, DialogActions, FieldError } from '../ui'

function Connections() {
  const [open, setOpen] = useState(false)
  const panel = useId()
  return (
    <SettingNotes>
      <p className="text-sm text-on-surface-variant">
        You can unfollow accounts and withdraw past replies, likes and boosts even when ActivityPub
        is off.
      </p>
      <Button
        variant="tonal"
        aria-controls={panel}
        aria-expanded={open}
        onClick={() => setOpen(!open)}
      >
        Manage ActivityPub connections
      </Button>
      <div id={panel} hidden={!open}>
        {open && <ActivityPubConnections />}
      </div>
    </SettingNotes>
  )
}

export function SocialOptions({
  policy,
  busy,
  choose,
  changing,
  error,
}: {
  policy: SocialPolicy | null
  busy: boolean
  choose: (key: Preference, value: boolean) => void
  changing?: Preference
  error?: string | null
}) {
  function row(key: Preference) {
    const [label, hint] = socialChoices[key]
    if (!policy)
      return (
        <SettingNotes key={key}>
          <p className="text-sm text-on-surface-variant">{label}</p>
        </SettingNotes>
      )
    const reason = unavailableReason(policy, key)
    const saved = policy.preferences[key]
    const paused =
      key === 'chronological' ? !saved && newestFirst(policy) : saved && (!!reason || !policy[key])
    return (
      <Stack key={key} gap="none">
        {key === 'chronological' ? (
          <Choice
            label={label}
            options={[
              { value: 'newest', label: 'Newest first', disabled: busy },
              { value: 'ranked', label: 'Personalized', disabled: busy || !!reason },
            ]}
            value={newestFirst(policy) ? 'newest' : 'ranked'}
            onChange={next => choose(key, next === 'newest')}
            note={reason ? 'Newest first is used while personalized ranking is unavailable.' : hint}
          />
        ) : (
          <SettingSwitch
            label={notAName(label)}
            hint={notAName(reason ?? hint)}
            value={!reason && policy[key] && saved}
            onChange={value => choose(key, value)}
            disabled={busy || !!reason || paused}
          />
        )}
        {paused && (
          <SettingNotes>
            <p className="text-xs text-on-surface-variant">
              Your saved choice will resume if it becomes available.
            </p>
            <Button
              disabled={busy}
              label={notAName(
                key === 'chronological' ? 'Keep newest first' : 'Keep off for ' + label
              )}
              onClick={() => choose(key, key === 'chronological')}
            >
              {key === 'chronological' ? 'Keep newest first' : 'Keep off'}
            </Button>
          </SettingNotes>
        )}
        {changing === key && (busy || error) && (
          <SettingNotes>
            {busy ? (
              <p role="status" className="text-xs text-on-surface-variant">
                Saving…
              </p>
            ) : (
              <FieldError message={error ?? null} />
            )}
          </SettingNotes>
        )}
      </Stack>
    )
  }
  return (
    <PageGroups
      groups={socialGroups.map(group => ({
        label: group.label,
        body: (
          <PageRow id={group.id}>
            {group.keys.map(row)}
            {group.id === 'user_social_activitypub' && <Connections />}
          </PageRow>
        ),
      }))}
    />
  )
}

function AccountSettings() {
  const account = useAccount()
  const current = useConfirmation()
  const [load, source] = useAccountWork(readSocialPreferences, [
    useStore(s => s.policyHint),
    useStore(s => s.policyRevision),
    useStore(s => s.settings),
    useStore(s => s.policyPending),
    useStore(s => s.token),
  ])
  const action = useAction()
  const [changing, setChanging] = useState<Preference>()
  const [review, setReview] = useState<{ key: Review; policy: SocialPolicy } | null>(null)
  const save = (policy: SocialPolicy, key: Preference, enabled: boolean, confirmation?: Review) =>
    action.run(
      async () => {
        if (!current()) return
        setChanging(key)
        const next = await changeSocialPreference(account, policy, key, enabled, confirmation)
        if (next && current()) {
          source.change(() => next)
          setReview(null)
        }
      },
      { ignore: () => !current() }
    )
  const cancel = () => {
    if (action.busy) return
    action.fail(null)
    setReview(null)
  }
  return (
    <Refreshed<SocialPolicy | null> load={load} known={null} what="post and feed settings">
      {(policy, notice) => (
        <Stack gap="md">
          {notice}
          <SettingNotes>
            <p className="text-sm text-on-surface-variant">
              These choices apply to this account on this site. Each post keeps its own audience.
            </p>
          </SettingNotes>
          <SocialOptions
            policy={policy}
            busy={action.busy}
            changing={review?.policy === policy ? undefined : changing}
            error={action.error}
            choose={(key, enabled) => {
              if (!policy || action.busy || !current()) return
              if (enabled && needsReview(key)) {
                action.fail(null)
                setReview({ key, policy })
              } else void save(policy, key, enabled)
            }}
          />
          {review && review.policy === policy && (
            <Dialog title={reviews[review.key].title} onClose={cancel} top>
              <p>{reviews[review.key].detail}</p>
              <FieldError message={action.error} />
              <DialogActions onCancel={cancel} busy={action.busy} focus wrap>
                <Button
                  variant="filled"
                  busy={action.busy}
                  onClick={() => void save(review.policy, review.key, true, review.key)}
                >
                  {reviews[review.key].accept}
                </Button>
              </DialogActions>
            </Dialog>
          )}
        </Stack>
      )}
    </Refreshed>
  )
}

export function SocialSettings() {
  const account = useAccount()
  const visible = useContext(SettingsSectionVisible)
  const username = useStore(s => (socialAccount(s) ? s.me?.username : null))
  return visible && username ? (
    <AccountSettings key={JSON.stringify([account.renderKey, username])} />
  ) : null
}
