'use client'

import { useEffect, useId, useState } from 'react'
import { Globe, Lock, Users } from 'lucide-react'
import { useAccount, useStore } from '../../lib/client/react'
import { profileEditBlock } from '../../lib/policy'
import {
  AUDIENCES,
  choices,
  postProblem,
  type Audience,
  type Post,
  type PostSource,
  type SocialDraft,
} from '../../lib/profile_posts/model'
import { mayAttach, mediaKind, photoLimit, photoProblem } from '../../lib/profile_posts/photo'
import { pollProblem, warningProblem, type ProfilePollInput } from '../../lib/profile_posts/polls'
import {
  socialAccess,
  useSocialAccess,
  type SocialPolicy,
} from '../../lib/profile_posts/social_access'
import { Button, CheckRow, Select, TextArea, TextField } from '../controls'
import { Row, Stack } from '../layout'
import { useAction } from '../loaded'
import { DialogActions, FieldError } from '../ui'
import { PollEditor } from './interaction/polls'
import { usePostDraft } from './media_picker'
import { PhotoPicker } from './photo'

type EditorProps = {
  source: PostSource
  original?: Post
  cancel: () => void
  saved: () => void
}

type Sharing = Pick<SocialDraft, 'activitypub' | 'recommend' | 'remote'>
type Permission = Pick<
  SocialPolicy,
  | 'profile_posts'
  | 'public_posts'
  | 'guest_posts'
  | 'activitypub'
  | 'activitypub_publish'
  | 'recommend_posts'
>

// A public audience makes sharing possible. It never opts a post into any feed.
// Editing can retain or withdraw an existing export, never start a new one.
export function publicationOptions(
  policy: Permission | null,
  audience: Audience,
  native: boolean,
  original?: Post,
  sensitive = false
) {
  if (
    audience !== 'public' ||
    !policy?.profile_posts ||
    !policy.public_posts ||
    !policy.guest_posts ||
    (original && original.audience !== 'public')
  )
    return { activitypub: false, recommend: false, remote: false }
  return {
    activitypub:
      policy.activitypub && policy.activitypub_publish && (!original || !!original.activitypub),
    recommend: policy.recommend_posts && !sensitive && (!original || !!original.recommend),
    remote: native && (!original || !!original.remote),
  }
}

export function publicationGrants(available: Required<Sharing>, selected: Sharing) {
  return {
    activitypub: available.activitypub && !!selected.activitypub,
    recommend: available.recommend && !!selected.recommend,
    remote: available.remote && !!selected.remote,
  }
}

export function PostEditor(props: EditorProps) {
  const account = useAccount()
  const { source, original } = props
  const current = useStore(
    s =>
      !s.guest &&
      !s.signedOut &&
      !s.authExpired &&
      !s.streamer &&
      (source.kind === 'peer' || s.me?.username === source.viewer)
  )
  if (!current || !source.viewer || (original && original.author !== source.viewer)) return null
  const key = JSON.stringify([
    account.renderKey,
    source.kind,
    source.viewer,
    source.server,
    original?.id,
  ])
  return source.kind === 'peer' ? (
    <Composer key={key} {...props} policy={null} />
  ) : (
    <HostedEditor key={key} {...props} />
  )
}

function HostedEditor(props: EditorProps) {
  const policy = useSocialAccess()
  const federated = useStore(s => !!(s.settings.fed && s.settings.fed_profiles))
  const privacy = useStore(s => s.privacy)
  const loadPrivacy = useStore(s => s.loadPrivacy)
  useEffect(() => {
    if (federated && policy?.public_posts && !privacy) void loadPrivacy()
  }, [federated, policy, privacy, loadPrivacy])
  return (
    <Composer
      {...props}
      policy={policy}
      native={
        federated && (privacy?.profile_remote === 'everyone' || privacy?.profile_remote === 'known')
      }
    />
  )
}

function Composer({
  source,
  original,
  cancel,
  saved,
  policy,
  native = false,
}: EditorProps & { policy: SocialPolicy | null; native?: boolean }) {
  const account = useAccount()
  const [session] = useState(() => account.lifetime.sessionMark())
  const hosted = source.kind === 'hosted'
  const { body, write: setBody, photo, choose } = usePostDraft(original?.body)
  const [audience, setAudience] = useState<Audience>(
    original?.audience ?? (hosted ? 'private' : 'only_me')
  )
  const [warning, setWarning] = useState(original?.content_warning ?? '')
  const [sensitive, setSensitive] = useState(original?.sensitive ?? false)
  const [poll, setPoll] = useState<ProfilePollInput>()
  // A permission refresh must not silently restore a previously hidden choice.
  const [selection, select] = useState<{ policy: SocialPolicy | null; flags: Sharing } | null>(null)
  const share = (flags: Sharing) => select({ policy, flags })
  const sharing = selection
    ? selection.policy === policy
      ? selection.flags
      : {}
    : (original ?? {})
  const action = useAction()
  const countId = useId()
  const audienceId = useId()
  const options = choices(source.kind)
  const canPost = !hosted || policy?.profile_posts === true
  const canPublish = canPost && policy?.public_posts === true
  const sitePolls = useStore(s => s.settings.polls !== false)
  const canPoll = !original && canPost && policy?.post_polls && sitePolls
  const available = publicationOptions(
    policy,
    audience,
    native,
    original,
    sensitive || !!warning.trim()
  )
  const grants = publicationGrants(available, sharing)
  const limit = useStore(s => photoLimit(s, source.kind))
  const max = source.imagesEnabled() ? limit : 0
  const mayUpload = useStore(s => !hosted || !photo || mayAttach(s, policy, mediaKind(photo.type)))
  const photoError = photo ? photoProblem(photo, source.kind, mayUpload ? max : 0) : null
  const denied = useStore(s => (hosted ? profileEditBlock(s) : null))
  const accessError =
    hosted && !policy
      ? 'Posting permissions are unavailable.'
      : !canPost && !(original && audience === 'private')
        ? original
          ? 'Choose Only me to withdraw this post.'
          : 'Posting is unavailable for this account.'
        : audience === 'public' && !canPublish
          ? 'Public posting is unavailable. Choose a smaller audience.'
          : null
  const bodyError = postProblem(body, source.kind)
  const warningError = warningProblem(warning)
  const pollError =
    poll && !canPoll ? 'Polls are unavailable. Remove the poll to continue.' : pollProblem(poll)
  // The attachment picker already explains why a selected file is no longer allowed.
  const error =
    denied ?? accessError ?? (mayUpload ? photoError : null) ?? warningError ?? pollError
  const problem = error ?? photoError ?? bodyError
  const privatePost = audience === 'private' || audience === 'only_me'
  const Icon = privatePost ? Lock : audience === 'public' ? Globe : Users
  const busy = action.busy
  const withdraw = !!original && !canPost && audience === 'private'
  return (
    <Stack
      as="form"
      gap="md"
      aria-label={original ? 'Edit post' : 'New post'}
      onSubmit={event => {
        event.preventDefault()
        if (problem) return action.fail(problem)
        if (session.aborted || (hosted && socialAccess(account).get() !== policy))
          return action.fail('Posting permissions changed. Review your audience and try again.')
        void action.run(async () => {
          const social: SocialDraft | undefined = hosted
            ? withdraw
              ? grants
              : {
                  ...grants,
                  ...(poll ? { poll } : {}),
                  sensitive,
                  content_warning: warning.trim(),
                }
            : undefined
          await source.save(
            withdraw ? original.body : body.trim(),
            audience,
            original,
            photo,
            social
          )
          if (!session.aborted) saved()
        })
      }}
    >
      <Stack gap="2xs">
        <TextArea
          label={original ? 'Edit post' : 'New post'}
          autoFocus
          rows={4}
          resize="y"
          textSize="base"
          dir="auto"
          placeholder="What’s on your mind?"
          value={body}
          disabled={busy || (!!original && !canPost)}
          aria-describedby={countId}
          wrong={!!body.trim() && !!bodyError}
          onChange={event => setBody(event.target.value)}
        />
        <Row
          as="p"
          id={countId}
          gap="xs"
          justify="end"
          text="xs"
          ink={body.trim() && bodyError ? 'error' : 'muted'}
          look="tabular-nums"
        >
          {Array.from(body.trim()).length} / 500 characters
        </Row>
      </Stack>
      <PhotoPicker
        source={source}
        original={original}
        max={max}
        value={photo}
        choose={(value, recorded) => {
          action.fail(null)
          choose(value, recorded)
        }}
        busy={busy}
      />
      {canPoll ? (
        <PollEditor value={poll} onChange={setPoll} disabled={busy} />
      ) : poll ? (
        <Button
          variant="danger"
          disabled={busy}
          place="self-start"
          onClick={() => setPoll(undefined)}
        >
          Remove poll
        </Button>
      ) : null}
      {hosted && (
        <Stack gap="xs">
          <TextField
            label="Content warning (optional)"
            placeholder="What should readers know first?"
            value={warning}
            dir="auto"
            wrong={!!warningError}
            disabled={busy || !canPost}
            onChange={event => {
              if (event.target.value.trim() && grants.recommend)
                share({ ...grants, recommend: false })
              setWarning(event.target.value)
            }}
          />
          <CheckRow
            label="Mark as sensitive"
            line="Readers choose when to reveal a sensitive post or one with a warning."
            checked={sensitive}
            disabled={busy || !canPost}
            onChange={value => {
              if (value && grants.recommend) share({ ...grants, recommend: false })
              setSensitive(value)
            }}
          />
        </Stack>
      )}
      <Stack gap="xs">
        <Select
          label="Who can read this post?"
          fill
          aria-describedby={audienceId}
          value={audience}
          disabled={busy}
          onChange={event => {
            const next = options.find(value => value === event.target.value)
            if (!next || (next === 'public' && !canPublish)) return
            setAudience(next)
            share({})
            action.fail(null)
          }}
        >
          {options.map(value => (
            <option
              key={value}
              value={value}
              disabled={value === 'public' ? !canPublish : value === 'profile' && !canPost}
            >
              {value === 'public' && !policy?.post_rss ? 'Public' : AUDIENCES[value]}
            </option>
          ))}
        </Select>
        <Row id={audienceId} gap="xs" align="start" text="sm" ink="muted">
          <Icon size={16} aria-hidden className="shrink-0" />
          <span className="wrap-anywhere">
            {audience === 'public'
              ? policy?.guest_posts
                ? 'Where your profile is public, visitors can read your post and view attachments. Others may keep copies even after you edit or delete it.'
                : 'Guest access is off. Visitors may see public posts if guest access is enabled later.'
              : audience === 'profile'
                ? 'Only signed-in people who can see your profile can read this post.'
                : audience === 'contacts'
                  ? 'Mutual contacts can read this post while your P2P identities are connected.'
                  : 'Only you can read this post, even if someone has the link.'}
          </span>
        </Row>
        {(available.activitypub || available.remote || available.recommend) && (
          <Stack as="fieldset" gap="2xs" disabled={busy}>
            <legend className="text-sm font-medium">Also share this post</legend>
            {available.activitypub && (
              <CheckRow
                label="Share via ActivityPub"
                line="Followers on other services may receive a copy."
                checked={grants.activitypub}
                onChange={activitypub => share({ ...grants, activitypub })}
              />
            )}
            {available.remote && (
              <CheckRow
                label="Share with other RChat sites"
                line="Let people on connected sites read this post under your profile settings."
                checked={grants.remote}
                onChange={remote => share({ ...grants, remote })}
              />
            )}
            {available.recommend && (
              <CheckRow
                label="Recommend this post"
                line="Let RChat suggest it to people who don’t follow you."
                checked={grants.recommend}
                onChange={recommend => share({ ...grants, recommend })}
              />
            )}
          </Stack>
        )}
        {((original?.activitypub && !grants.activitypub) ||
          (original?.remote && !grants.remote) ||
          (original?.recommend && !grants.recommend)) && (
          <p className="text-sm text-on-surface-variant" role="status">
            Saving withdraws any sharing you’ve turned off. Other sites may keep earlier copies.
          </p>
        )}
      </Stack>
      <FieldError message={error ?? (body.trim() && bodyError ? bodyError : action.error)} />
      <DialogActions onCancel={cancel} busy={busy} wrap>
        <Button
          type="submit"
          variant="filled"
          place="max-w-full"
          icon={Icon}
          disabled={!!problem}
          busy={busy}
        >
          {original
            ? 'Save changes'
            : privatePost
              ? 'Save privately'
              : audience === 'public'
                ? 'Publish publicly'
                : 'Post'}
        </Button>
      </DialogActions>
    </Stack>
  )
}
