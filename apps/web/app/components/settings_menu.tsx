'use client'
import { policyOf, profileEditBlock } from '../lib/policy'
import { CommandLogSettings } from './settings/command_log'
import { hasAuthenticator } from '../lib/identity/protections'
import { MoveSection } from './move/move_section'
import { ProfileBanner } from './profile_banner'
import { OwnLoadNotice } from './own_load'
import { Name } from './name'
import {
  instanceAddress,
  instanceName,
  personCalled,
  handleName,
  serverName,
  unnamed,
} from '../lib/names'
import { asAccount, pictured } from '../lib/people'
import { AccountLimits } from './settings/account_limits'
import { SocialSettings } from './settings/social'
import { socialAccount } from '../lib/social_preferences'
import { SessionsSection } from './sessions'
import { DeviceKeySection } from './p2p/device_key'
import { useP2p } from '../lib/client/p2p_react'

import { SignInLinks, SignInMethods } from './sso/sign_in_methods'
import { useConfirmation } from './sso/use_confirmation'
import { ReAuthPrompt, useHasBackupPhrase } from './backup_phrase/reauth_prompt'
import { Loaded } from './loaded'
import { PhraseInput } from './backup_phrase/phrase_input'
import { phraseProof } from './backup_phrase/proof'
import { errorText } from '../lib/slices/ctx'
import { ProtectionBanner } from './protection_banner'
import { SecondProof } from './settings/security/code_field'
import { ModeratorReminders } from './server_safety'
import { DeveloperApps } from './settings/developer/applications'
import { PluginManagerSection } from './settings/plugins'
import { ConnectedApps } from './settings/connected_apps'
import { PersonalTokens } from './settings/security/tokens'
import { FactorSettings } from './settings/security/two_factor'
import { BackupPhrase } from './settings/security/phrase'
import { RememberedDevices } from './settings/security/devices'
import { DeleteAccount } from './account_deletion'
import type { LinkedProvider, ReAuthBody } from '../lib/types'
import { ManageAccounts, SettingsAccountPicker } from './account_switcher'
import { client } from '../lib/client/client'
import { useAccount } from '../lib/client/react'
import { canOpenLetters, openLetters } from '../lib/letters/navigation'

import { AnnouncementSetting } from './announcements'
import { ActionKeys, SystemShortcutSettings, VoiceInputSetting, useVoiceInput } from './voice_input'
import { CallSoundSettings } from './call_sounds'
import { APP_ACTION_INFO, APP_ACTIONS, type AppSection } from '../lib/keybinds'
import { actionsFor, type KeyAction, type VoiceInput } from '../lib/voice_input'
import { saveVoiceInput } from '../lib/voice_keys'
import {
  useContext,
  useEffect,
  useId,
  useRef,
  useState,
  useSyncExternalStore,
  type FormEvent,
} from 'react'
import { useShallow } from 'zustand/react/shallow'
import {
  Bell,
  Command,
  History,
  Globe,
  Info as InfoIcon,
  Mail,
  Network,
  Newspaper,
  Blocks,
  CodeXml,
  Pencil,
  RefreshCw,
  ShieldCheck,
  Monitor,
  MonitorCog,
  SlidersHorizontal,
  SquarePen,
  UserRound,
  type LucideIcon,
} from 'lucide-react'
import { useStore } from '../lib/store'
import { limitsOf } from '../lib/instance_limits'
import { webProxy } from '../lib/net/browser'
import { iceOffer } from '../lib/ice'
import { ownTurn } from '../lib/relays'
import { RelaySection } from './relay_settings'
import { P2pOffSection, P2pSection } from './p2p/p2p_settings'
import { RuleHideSwitch } from './p2p/rule_hide'

import {
  SECTION_GROUPS,
  SECTION_LABELS,
  sectionFor,
  settingsRows,
  settingsSections,
  type SettingsSection,
} from '../lib/settings_sections'
import { avatarColorFor, avatarDraft } from '../lib/identicon'
import { defaultBanner } from '../lib/profile'
import { passwordChangeError, secretOf, type PassKind } from '../lib/password'
import { capabilities, desktopInfo, inShell } from '../lib/platform'
import { filterSwitch } from '../lib/profanity'
import { BIO_MAX, bioAnnouncement, bioError, charCount, cleanBio, siteFilterOn } from '../lib/rules'
import { SHORTCUTS, shortcutLabel, type Shortcut } from '../lib/shortcuts'
import { shownParts } from '../lib/server_profile'
import type { AvatarKind, ServerSummary } from '../lib/types'
import { AvatarPicker } from './avatar_picker'
import { PictureField } from './avatar_upload'
import { ServerProfileList, ServerProfileRow } from './server_profile_list'
import { ServerStatusList, ServerStatusRow } from './server_status'
import { useHostedServer } from '../lib/place/react'
import { DisplayNameField } from './display_name'
import { canEditDisplayName } from '../lib/display_name'
import { ColorField } from './color_field'
import { InstanceDetails, useInstanceLabel } from './instance_badge'
import { UserAvatar } from './user_avatar'
import { OfflineStorage } from './offline_storage'
import { PeerStorage } from './storage/peer_storage'
import { VIEWED_HISTORY_ENABLED } from '../lib/offline/availability'
import { SnippetSettings } from './snippets'
import { SNIPPETS_ENABLED } from '../lib/personal/availability'
import { AnimationsSetting } from './animations_setting'
import { FxSettings } from './fx/fx_settings'
import { useFx } from './fx/fx_layer'
import { useFunCommands } from './fx/fx_shell'
import { StyleSettings } from './fx/style_settings'
import { Choice, SettingNotes, SettingSwitch } from './settings_fields'
import { Button, ButtonLink, LinkButton, CheckRow, ListRow, TextField } from './controls'
import Link from 'next/link'
import { Row, Stack, Surface, Grid, Lift } from './layout'
import { AVATAR_MODE_CHOICES, AVATAR_MODE_NOTES } from '../lib/avatar_setting'
import { ANIMATE_MODE_CHOICES, ANIMATE_MODE_NOTES, REDUCED_MOTION_NOTE } from '../lib/avatar_motion'
import { useMotionAllowed } from '../lib/motion/use_motion'
import { NotificationsSection } from './notify_settings'
import { ConfigSyncSection } from './config_sync'
import { DocsEntry } from './docs_entry'
import { NetworkSettings } from './network_settings'
import { DesktopSection } from './desktop_settings'
import { BlockedUsersSection } from './blocking'
import { PaletteSettingsSection } from './palette_settings'
import { DisplaySection } from './display_settings'
import { PrivacyChoices } from './friends'
import { ReplyPreferenceChoice } from './reply_preference'
import { keepsPhotoDetails, photoDetailsSetting } from '../lib/photo_details'
import { LinkSafetySection } from './link_safety_settings'
import { AccountWords, PassSwitch } from './word_grid'
import {
  PageHeading,
  PageRow,
  SettingsPage,
  useSettingsGuard,
  useSettingsLink,
  type PageSection,
} from './settings_page'
import { SettingsSectionVisible } from './settings_section_visible'
import { AccountTrustRow, DeviceCheckSettings } from './trust/trust_settings'
import { Dialog, FieldError, sectionCls } from './ui'
import { fieldEdge, fieldShapeLook } from '../lib/controls'
import { useDisplay } from '../lib/display_store'
import { TODAY_SEED } from '../lib/theme/scheme'
import { ThemeLibrary } from './theme_library'

export default function SettingsMenu() {
  const open = useStore(s => s.activeDialog?.kind === 'settings')
  return open ? <Menu /> : null
}

// `fallback` is the banner that shows while none is chosen here, when that is not the default of
// the avatar (a server profile falls back to the account's banner). `avatar` draws the preview's
// picture in place of the account avatar.
export function BannerPicker({
  username,
  displayName,
  kind,
  avatarColor,
  banner,
  onBanner,
  fallback = null,
  avatar,
  defaultNote = 'Default, follows your avatar',
  resetLabel = 'Use default',
}: {
  username: string
  displayName: string
  kind: AvatarKind
  avatarColor: string | null
  banner: string | null
  onBanner: (color: string | null) => void
  fallback?: string | null
  avatar?: React.ReactNode
  defaultNote?: string
  resetLabel?: string
}) {
  const shown =
    banner ?? fallback ?? defaultBanner({ username, avatar_kind: kind, avatar_color: avatarColor })
  return (
    <Stack gap="sm">
      <span className="text-sm text-on-surface-variant">Banner</span>
      <div className="overflow-hidden rounded-2xl bg-surface-container-high" aria-hidden>
        <ProfileBanner background={shown} size="md" />
        <Lift by="3xl">
          <Surface pad="md" tone="plain">
            <Row gap="md" align="end">
              <Surface as="span" pad="2xs" tone="high" radius="full" place="shrink-0">
                {avatar ?? (
                  <UserAvatar
                    person={pictured(username, { kind, color: avatarColor }, 'editor')}
                    size={56}
                  />
                )}
              </Surface>
              <Name
                of={personCalled(displayName, null, true)}
                look="truncate font-medium text-on-surface"
              />
            </Row>
          </Surface>
        </Lift>
      </div>
      <ColorField
        label="Banner color"
        value={banner}
        shown={shown}
        onChange={onBanner}
        defaultNote={defaultNote}
        resetLabel={resetLabel}
      />
    </Stack>
  )
}

function HostedProfileRow({ server }: { server: ServerSummary }) {
  const openDialog = useStore(s => s.openDialog)
  return (
    <ServerProfileRow
      name={serverName(server)}
      onEdit={() => openDialog({ kind: 'server_profile', server: server.name })}
    />
  )
}

// Your servers that show server profiles, each opening the profile you show only there.
function ServerProfiles() {
  const servers = useStore(
    useShallow(s => s.me?.servers.filter(x => shownParts(s, x.name).rest) ?? [])
  )
  const more = useStore(s => s.serversMore)
  const loadMore = useStore(s => s.loadMoreServers)
  const on = useStore(s => s.settings.server_profiles !== false)
  if (!on || (!servers.length && !more)) return null
  return (
    <ServerProfileList more={more ? () => void loadMore() : null}>
      {servers.map(s => (
        <HostedProfileRow key={s.name} server={s} />
      ))}
    </ServerProfileList>
  )
}

function AboutMe({ focus }: { focus: boolean }) {
  const { store } = useAccount()
  const saved = useStore(s => s.me?.bio ?? '')
  const setBio = useStore(s => s.setBio)
  const [text, setText] = useState(saved)
  const [seen, setSeen] = useState(saved)
  if (seen !== saved) {
    setSeen(saved)
    if (text === seen) setText(saved)
  }
  const [error, setError] = useState<string | null>(null)
  const [done, setDone] = useState(false)
  const [busy, setBusy] = useState(false)
  const ref = useRef<HTMLTextAreaElement>(null)
  const id = useId()

  useEffect(() => {
    const el = ref.current
    if (!focus || !el) return
    el.scrollIntoView({ block: 'center' })
    el.focus({ preventScroll: true })
    el.setSelectionRange(el.value.length, el.value.length)
  }, [focus])

  const count = charCount(cleanBio(text))
  const over = count > BIO_MAX
  const changed = cleanBio(text) !== saved

  const save = async () => {
    const invalid = bioError(text)
    if (invalid) {
      setError(invalid)
      return
    }
    setBusy(true)
    const err = await setBio(text)
    setBusy(false)
    setError(err)
    if (err) return
    setDone(true)
    setText(store.getState().me?.bio ?? '')
  }

  const cancel = () => {
    setText(saved)
    setError(null)
    setDone(false)
  }

  return (
    <Stack gap="sm">
      <label htmlFor={id} className="text-sm text-on-surface-variant">
        About me
      </label>
      <textarea
        id={id}
        ref={ref}
        rows={4}
        value={text}
        onChange={e => {
          setText(e.target.value)
          setError(null)
          setDone(false)
        }}
        placeholder="Tell people a little about yourself"
        aria-invalid={over || error !== null}
        aria-describedby={error ? `${id}-count ${id}-error` : `${id}-count`}
        className={`${fieldShapeLook} resize-none ${fieldEdge(over || error !== null)}`}
      />
      <Row gap="sm" align="start" wrap justify="end" place="relative">
        <div className="min-w-0 grow basis-40 wrap-anywhere empty:hidden">
          <FieldError id={`${id}-error`} message={error} />
          {done && !error && <p className="text-xs text-on-surface-variant">Saved</p>}
        </div>
        <span aria-live="polite" className="sr-only">
          {bioAnnouncement(count, done && !error)}
        </span>
        <span
          id={`${id}-count`}
          className={`shrink-0 text-xs tabular-nums ${over ? 'text-error' : 'text-on-surface-variant'}`}
        >
          {count}/{BIO_MAX}
        </span>
      </Row>
      <Row gap="sm" wrap justify="end">
        <Button type="button" onClick={cancel} disabled={text === saved}>
          Cancel
        </Button>
        <Button
          variant="filled"
          size="md"
          type="button"
          onClick={() => void save()}
          disabled={busy || over || !changed}
        >
          Save
        </Button>
      </Row>
    </Stack>
  )
}

// The top of Profile: who is signed in, and on which instance.
function AccountCard() {
  const me = useStore(s => s.me)
  const { label, host } = useInstanceLabel()
  return (
    <Surface data-account-card pad="md">
      <Grid cols="pair" align="center" gap="sm">
        <Row as="span" gap="none" place="justify-self-center">
          {me ? <UserAvatar person={asAccount(me, 'own')} size={48} /> : <GuestAvatar size={48} />}
        </Row>
        <div className="min-w-0 wrap-anywhere">
          <Name
            as="p"
            of={personCalled(me ? me.display_name : 'Guest', null, true)}
            look="font-medium text-on-surface"
          />
          {me ? (
            <Name
              as="p"
              of={handleName(me.username, true)}
              before="@"
              look="text-sm text-on-surface-variant"
            />
          ) : (
            <p className="text-sm text-on-surface-variant">Browsing without an account</p>
          )}
        </div>
        <div aria-hidden className="col-span-full border-t border-outline-variant" />
        <span className="flex size-8 items-center justify-center justify-self-center rounded-lg bg-primary-container text-on-primary-container">
          <Globe size={16} />
        </span>
        <div className="min-w-0 wrap-anywhere">
          <Name as="p" of={instanceName(label)} look="text-sm font-medium text-on-surface" />
          {host !== label && (
            <Name as="p" of={instanceAddress(host)} look="text-xs text-on-surface-variant" />
          )}
        </div>
      </Grid>
    </Surface>
  )
}

function GuestAvatar({ size }: { size: number }) {
  return (
    <span
      aria-hidden
      style={{ width: size, height: size }}
      className="flex shrink-0 items-center justify-center rounded-full bg-secondary-container text-on-secondary-container"
    >
      <UserRound size={size / 2} />
    </span>
  )
}

// The top of the nav: the account the settings belong to, and the other accounts to pick.
function NavAccount({ section }: { section: SettingsSection | null }) {
  const me = useStore(s => s.me)
  const { label, host } = useInstanceLabel()
  const fun = useFunCommands()
  const profile = useSettingsLink('profile', 'user_profile')
  const letters = useSettingsLink('profile', 'user_letters')
  const theme = useSettingsLink('general', 'user_theme')
  const shortcuts = useSettingsLink('general', 'user_shortcuts')
  return (
    <Stack data-nav-account gap="sm">
      <Row gap="sm">
        {me ? (
          <span data-own-avatar onClick={e => fun?.ownAvatarClick(e.currentTarget)}>
            <UserAvatar person={asAccount(me, 'own')} size={40} />
          </span>
        ) : (
          <GuestAvatar size={40} />
        )}
        <div className="min-w-0">
          <Name
            as="p"
            of={personCalled(me ? me.display_name : 'Guest', null, true)}
            look="truncate text-sm font-medium text-on-surface"
          />
          <Name as="p" of={instanceName(label)} look="truncate text-xs text-on-surface-variant" />
          {host !== label && (
            <Name
              as="p"
              of={instanceAddress(host)}
              look="truncate text-xs text-on-surface-variant"
            />
          )}
          {me && profile && (
            <LinkButton onClick={profile} size="sm">
              <Pencil size={12} />
              Edit your profile
            </LinkButton>
          )}
        </div>
      </Row>
      <SettingsAccountPicker section={section} />
      <Row gap="2xs" wrap role="group" aria-label="Quick settings">
        {letters && (
          <Button variant="tonal" icon={Mail} onClick={letters}>
            Letters
          </Button>
        )}
        {theme && (
          <Button variant="tonal" onClick={theme}>
            Theme
          </Button>
        )}
        {shortcuts && (
          <Button variant="tonal" onClick={shortcuts}>
            Shortcuts
          </Button>
        )}
      </Row>
    </Stack>
  )
}

function ProfileFields() {
  const focusBio = useStore(
    s => s.activeDialog?.kind === 'settings' && s.activeDialog.focus === 'bio'
  )
  const focusName = useStore(
    s => s.activeDialog?.kind === 'settings' && s.activeDialog.focus === 'display_name'
  )
  const editName = useStore(canEditDisplayName)
  const locked = useStore(profileEditBlock)
  const noName = useStore(s => policyOf(s)?.values.display_names === false)
  const me = useStore(s => s.me)
  const patchMe = useStore(s => s.patchMe)
  const [draft] = useState(() => avatarDraft(me))
  const [kind, setKind] = useState<AvatarKind>(draft.kind)
  const [color, setColor] = useState(draft.color)
  const [background, setBackground] = useState(draft.background)
  const [banner, setBanner] = useState<string | null>(me?.banner_color ?? null)
  const pictures = useStore(s => s.settings.profile_pictures)
  const maxBytes = useStore(s => limitsOf(s.instance).avatar_upload_bytes)
  const uploadAvatar = useStore(s => s.uploadAvatar)
  const removeAvatar = useStore(s => s.removeAvatar)
  if (!me) return null
  return (
    <PageRow id="user_profile">
      <PageHeading>Your profile</PageHeading>
      <SettingNotes gap="lg">
        {editName && <DisplayNameField focus={focusName} />}
        {noName && (
          <p className="text-sm text-on-surface-variant">Display names are off for your account.</p>
        )}
        {locked && (
          <p role="status" className="text-sm text-on-surface-variant">
            {locked}
          </p>
        )}
        <fieldset disabled={!!locked} className="min-w-0">
          <Stack gap="lg">
            <Stack gap="md">
              <PictureField
                avatar={<UserAvatar person={asAccount(me, 'own')} size={48} />}
                source={{
                  off: pictures ? null : 'Profile pictures are turned off on this site',
                  maxBytes,
                  has: !!me.avatar_image,
                  upload: (file, crop) => uploadAvatar(file, crop),
                  remove: removeAvatar,
                }}
              />
              <AvatarPicker
                username={me.username}
                kind={kind}
                color={color}
                onKind={setKind}
                onColor={setColor}
                background={background}
                onBackground={setBackground}
              />
              <BannerPicker
                username={me.username}
                displayName={me.display_name}
                kind={kind}
                avatarColor={kind === 'color' ? color : background}
                banner={banner}
                onBanner={setBanner}
              />
              <Button
                variant="filled"
                size="md"
                onClick={() => void patchMe(kind, avatarColorFor(kind, color, background), banner)}
                place="self-start"
              >
                Save profile
              </Button>
            </Stack>
            <AboutMe focus={focusBio && !locked} />
          </Stack>
        </fieldset>
        <ServerProfiles />
      </SettingNotes>
    </PageRow>
  )
}

const NO_LINKS: LinkedProvider[] = []

function SecretField({
  label,
  kind,
  onKind,
  username,
  selected,
  onSelected,
  children,
}: {
  label: string
  kind: PassKind
  onKind: (kind: PassKind) => void
  username: string
  selected: string[]
  onSelected: (selected: string[]) => void
  children: React.ReactNode
}) {
  return (
    <Stack gap="sm">
      <span className="text-sm text-on-surface-variant">{label}</span>
      <PassSwitch value={kind} onChange={onKind} label={`${label} type`} />
      {kind === 'text' ? (
        children
      ) : (
        <AccountWords username={username} selected={selected} onChange={onSelected} />
      )}
    </Stack>
  )
}

export function PasswordSection({ links }: { links: LinkedProvider[] }) {
  const currentDialog = useConfirmation()
  const account = useAccount()
  const first = useStore(s => s.me?.has_password === false)
  const disabled = useStore(s => policyOf(s)?.values.password_login === false)
  const allowed = useStore(
    s =>
      s.settings.password_login &&
      (s.instance?.auth?.password_login === true || policyOf(s)?.values.password_login === true)
  )
  const [confirming, setConfirming] = useState(false)
  const title = first ? 'Set a password' : 'Change password'
  const username = useStore(s => s.me?.username)
  const savedKind = useStore(s => s.me?.password_kind ?? 'text')
  const changePassword = useStore(s => s.changePassword)
  const needCode = useStore(s => hasAuthenticator(s.me))
  const [second, setSecond] = useState<ReAuthBody | null>(null)
  const [proofRound, setProofRound] = useState(0)
  const [byPhrase, setByPhrase] = useState(false)
  const [backup, setBackup] = useState<string[] | null>(null)
  const phraseStatus = useHasBackupPhrase(!first && needCode)
  const hasProof = byPhrase ? !!backup : !!second
  const refreshAccount = useStore(s => s.refreshAccount)
  const e2eeOn = useStore(s => s.settings.e2ee === true)
  const [removeE2ee, setRemoveE2ee] = useState(false)
  const [currentKind, setCurrentKind] = useState<PassKind>(savedKind)
  const [newKind, setNewKind] = useState<PassKind>(savedKind)
  const [seenKind, setSeenKind] = useState<PassKind>(savedKind)
  if (seenKind !== savedKind) {
    setSeenKind(savedKind)
    if (currentKind === seenKind) setCurrentKind(savedKind)
    if (newKind === seenKind) setNewKind(savedKind)
  }
  const [current, setCurrent] = useState('')
  const [next, setNext] = useState('')
  const [confirm, setConfirm] = useState('')
  const [currentWords, setCurrentWords] = useState<string[]>([])
  const [newWords, setNewWords] = useState<string[]>([])
  const [error, setError] = useState<string | null>(null)
  const [done, setDone] = useState(false)
  const [busy, setBusy] = useState(false)

  useEffect(() => {
    void refreshAccount()
  }, [refreshAccount])

  if (!username) return null
  if (disabled)
    return (
      <p className="text-sm text-on-surface-variant">Password sign-in is off for your account.</p>
    )
  if (first && !allowed) return null

  const edit =
    <T,>(fn: (v: T) => void) =>
    (v: T) => {
      fn(v)
      setError(null)
      setDone(false)
    }

  const submit = async (e: FormEvent) => {
    e.preventDefault()
    const invalid = passwordChangeError(
      {
        currentKind,
        current,
        currentWords,
        newKind,
        next,
        confirm,
        newWords,
      },
      first
    )
    if (invalid) {
      setError(invalid)
      return
    }
    if (first) {
      setConfirming(true)
      return
    }
    if (needCode && !hasProof) return
    if (needCode && byPhrase && backup) {
      setBusy(true)
      try {
        const phrase = await phraseProof(
          account,
          username,
          backup,
          'password_change',
          '',
          currentDialog
        )
        if (currentDialog()) await save({ phrase })
      } catch (error) {
        if (currentDialog()) setError(errorText(error))
      } finally {
        if (currentDialog()) setBusy(false)
      }
    } else await save(needCode ? (second ?? undefined) : undefined)
  }
  const save = async (reauth?: ReAuthBody) => {
    if (!currentDialog()) return
    setBusy(true)
    const err = await changePassword(
      first ? undefined : secretOf(currentKind, current, currentWords),
      secretOf(newKind, next, newWords),
      newKind,
      reauth,
      e2eeOn && removeE2ee
    )
    if (!currentDialog()) return
    setBusy(false)
    setConfirming(false)
    setError(err)
    if (err) return
    setDone(true)
    setSecond(null)
    setProofRound(n => n + 1)
    setBackup(null)
    setByPhrase(false)
    setCurrentKind(newKind)
    setCurrent('')
    setNext('')
    setConfirm('')
    setCurrentWords([])
    setNewWords([])
  }

  return (
    <Stack gap="sm" place="w-full">
      <p className="text-sm font-medium text-on-surface">{title}</p>
      <OwnLoadNotice
        what="account"
        lead="Could not check how you sign in. This shows what this device last knew."
        retry={() => void refreshAccount()}
      />
      <Stack as="form" onSubmit={submit} gap="md">
        <input
          type="text"
          value={username}
          readOnly
          hidden
          autoComplete="username"
          aria-hidden
          tabIndex={-1}
        />
        {!first && (
          <SecretField
            label="Current password"
            kind={currentKind}
            onKind={edit(setCurrentKind)}
            username={username}
            selected={currentWords}
            onSelected={edit(setCurrentWords)}
          >
            <TextField
              type="password"
              value={current}
              onChange={e => edit(setCurrent)(e.target.value)}
              autoComplete="current-password"
              placeholder="Current password"
              label="Current password"
              labelShown={false}
            />
          </SecretField>
        )}
        <SecretField
          label="New password"
          kind={newKind}
          onKind={edit(setNewKind)}
          username={username}
          selected={newWords}
          onSelected={edit(setNewWords)}
        >
          <TextField
            type="password"
            value={next}
            onChange={e => edit(setNext)(e.target.value)}
            autoComplete="new-password"
            placeholder="New password"
            label="New password"
            labelShown={false}
          />
          <TextField
            type="password"
            value={confirm}
            onChange={e => edit(setConfirm)(e.target.value)}
            autoComplete="new-password"
            placeholder="Confirm new password"
            label="Confirm new password"
            labelShown={false}
          />
        </SecretField>
        {!first && needCode && (
          <Stack gap="sm">
            {byPhrase ? (
              <PhraseInput label="Current backup phrase" onWords={setBackup} />
            ) : (
              <SecondProof key={proofRound} onChange={setSecond} />
            )}
            <Loaded load={phraseStatus} skeleton={null} what="whether a backup phrase is set">
              {hasPhrase =>
                hasPhrase && (
                  <Button
                    type="button"
                    place="self-start"
                    disabled={busy}
                    onClick={() => {
                      setBackup(null)
                      setSecond(null)
                      setByPhrase(!byPhrase)
                    }}
                  >
                    {byPhrase ? 'Use a code' : 'Use a backup phrase'}
                  </Button>
                )
              }
            </Loaded>
          </Stack>
        )}
        <Stack gap="md">
          <Stack gap="xs">
            <p className="text-xs text-on-surface-variant">
              Other devices and browsers are signed out when you change your password.
            </p>
            {e2eeOn && !first && (
              <CheckRow
                data-e2ee-remove
                checked={removeE2ee}
                onChange={setRemoveE2ee}
                label="Also remove other devices' encryption access"
              />
            )}
            <FieldError message={error} />
            {done && (
              <p role="status" className="text-xs text-primary">
                Password changed
              </p>
            )}
          </Stack>
          <Button
            type="submit"
            variant="filled"
            size="md"
            disabled={busy || (!first && needCode && !hasProof)}
            place="self-start"
          >
            {title}
          </Button>
        </Stack>
      </Stack>
      {confirming && first && (
        <Dialog
          title="Set a password"
          compact
          layer="confirm"
          onClose={() => {
            if (!busy) setConfirming(false)
          }}
        >
          <ReAuthPrompt
            purpose="set_password"
            links={links}
            ways={['idp', 'phrase']}
            onBody={save}
          />
        </Dialog>
      )}
    </Stack>
  )
}

function AccountMethods() {
  const tour = useStore(s => s.settings.onboarding)
  const showTour = useStore(s => s.showTour)
  return (
    <SignInLinks>
      {(links, list) => (
        <>
          {tour && <Button onClick={showTour}>Show the tour again</Button>}
          <PasswordSection links={links ?? NO_LINKS} />
          <SignInMethods links={links} list={list} />
          <DeleteAccount links={links ?? NO_LINKS} />
        </>
      )}
    </SignInLinks>
  )
}

function SignInSection() {
  const shownVersion = useSyncExternalStore(
    client.subscribe,
    client.shownVersion,
    client.shownVersion
  )
  const acct = useAccount()
  const dialog = useStore(s => s.activeDialog)
  const username = useStore(s => s.me?.username)
  const mark = acct.lifetime.sessionMark()
  const [seenMark, setSeenMark] = useState(mark)
  const [seen, setSeen] = useState(dialog)
  const [generation, setGeneration] = useState(0)
  if (seen !== dialog || seenMark !== mark) {
    setSeenMark(mark)
    setSeen(dialog)
    setGeneration(generation + 1)
  }
  const accountKey = JSON.stringify([acct.conn.origin, username, generation, shownVersion])
  const signedIn = useStore(s => s.me !== null && !s.guest)
  const logout = useStore(s => s.logout)
  const closeDialog = useStore(s => s.closeDialog)
  return (
    <section>
      <PageHeading>Sign-in</PageHeading>
      <SettingNotes>
        <Stack gap="lg" align="start">
          {signedIn && <AccountMethods key={accountKey} />}
          <ButtonLink
            as={Link}
            href="/login"
            replace
            variant="danger"
            data-settings-logout
            onClick={() => {
              closeDialog()
              logout()
            }}
          >
            {signedIn ? 'Log out' : 'Exit guest mode'}
          </ButtonLink>
        </Stack>
      </SettingNotes>
    </section>
  )
}

function HostedStatusRow({ server }: { server: ServerSummary }) {
  const place = useHostedServer(server.name)
  return place && <ServerStatusRow place={place} name={serverName(server)} />
}

// Your servers, each with how it shows you while you are connected.
function ServerStatuses() {
  const servers = useStore(useShallow(s => s.me?.servers ?? []))
  const more = useStore(s => s.serversMore)
  const loadMore = useStore(s => s.loadMoreServers)
  if (!servers.length && !more) return null
  return (
    <ServerStatusList more={more ? () => void loadMore() : null}>
      {servers.map(s => (
        <HostedStatusRow key={s.name} server={s} />
      ))}
    </ServerStatusList>
  )
}

function StatusSection() {
  const appearOffline = useStore(s => s.me?.appear_offline)
  const setAppearOffline = useStore(s => s.setAppearOffline)
  if (appearOffline === undefined) return null
  return (
    <section>
      <PageHeading>Status</PageHeading>
      <PageRow id="user_status">
        <SettingSwitch
          label="Appear offline"
          hint="Others see you offline. You can still chat normally."
          value={appearOffline}
          onChange={v => void setAppearOffline(v)}
        />
        <SettingNotes>
          <ServerStatuses />
        </SettingNotes>
      </PageRow>
    </section>
  )
}

// Settings > Privacy: whether the photos this account sends keep what a camera, a phone or an
// editor wrote beside the picture.
function PhotoDetailsChoice() {
  const { conn } = useAccount()
  const username = useStore(s => s.me?.username)
  const [kept, setKept] = useState(() => keepsPhotoDetails(conn, username))
  if (username === undefined) return null
  const keep = (on: boolean) => {
    if (photoDetailsSetting.write(conn, on, username)) setKept(on)
  }
  return (
    <PageRow id="user_photo_details">
      <SettingSwitch
        label="Keep photo details (location, camera)"
        value={kept}
        onChange={keep}
        hint={
          kept
            ? 'Photos are sent as they are, with their location, camera and other details.'
            : 'The location, camera and other details are removed from photos before they are sent. The picture stays the same.'
        }
      />
    </PageRow>
  )
}

// How this account asks to be answered, told to everyone who may answer it.
function RepliesChoice() {
  const asked = useStore(s => (s.me ? (s.me.reply_preference ?? null) : undefined))
  const setAsked = useStore(s => s.setReplyPreference)
  if (asked === undefined) return null
  return (
    <PageRow id="user_replies">
      <ReplyPreferenceChoice value={asked} onChange={v => void setAsked(v)} />
    </PageRow>
  )
}

function ChatSection() {
  const p2pOn = useP2p(s => s.account !== null)
  const on = useStore(s => s.typingOn)
  const setOn = useStore(s => s.setTypingOn)
  const signedIn = useStore(s => s.me !== null && !s.guest)
  const shown = useStore(s => s.me !== null || s.guest)
  if (!shown) return null
  return (
    <section>
      <PageHeading>Chat</PageHeading>
      <Stack gap="2xs">
        <PageRow id="user_typing">
          <SettingSwitch
            label="Typing indicators"
            value={on}
            onChange={setOn}
            hint="Show when others are typing and let them see when you type. Off hides both."
          />
        </PageRow>
        <PageRow id="user_profanity">
          <ProfanitySwitch />
        </PageRow>
        {p2pOn && (
          <PageRow id="user_rule_hide">
            <RuleHideSwitch />
          </PageRow>
        )}
        <PageRow id="user_spoilers">
          <SpoilersChoice />
        </PageRow>
        <RepliesChoice />
        {signedIn && VIEWED_HISTORY_ENABLED && (
          <PageRow id="user_offline">
            <OfflineStorage />
          </PageRow>
        )}
        {p2pOn && (
          <PageRow id="user_p2p_storage">
            <PeerStorage />
          </PageRow>
        )}
        {signedIn && SNIPPETS_ENABLED && (
          <PageRow id="user_snippets">
            <SnippetSettings />
          </PageRow>
        )}
      </Stack>
    </section>
  )
}

// What this device draws for people, for every account and P2P identity on it.
function AvatarModeSetting() {
  const mode = useStore(s => s.avatarMode)
  const setMode = useStore(s => s.setAvatarMode)
  return (
    <PageRow id="user_avatars">
      <Choice
        label="Profile pictures"
        value={mode}
        options={AVATAR_MODE_CHOICES}
        onChange={setMode}
        note={AVATAR_MODE_NOTES[mode]}
      />
    </PageRow>
  )
}

// When animated pictures play on this device, for people and servers.
function AnimateModeSetting() {
  const mode = useStore(s => s.animateMode)
  const setMode = useStore(s => s.setAnimateMode)
  const moves = useMotionAllowed() === 'full'
  return (
    <PageRow id="user_avatar_motion">
      <Choice
        label="Animate pictures"
        value={mode}
        options={ANIMATE_MODE_CHOICES}
        onChange={setMode}
        note={moves ? ANIMATE_MODE_NOTES[mode] : REDUCED_MOTION_NOTE}
      />
    </PageRow>
  )
}

const SPOILER_CHOICES = [
  { value: 'click', label: 'On click' },
  { value: 'always', label: 'Always' },
] as const

function SpoilersChoice() {
  const show = useStore(s => s.showSpoilers)
  const setShow = useStore(s => s.setShowSpoilers)
  return (
    <Choice
      label="Show spoilers"
      value={show}
      options={SPOILER_CHOICES}
      onChange={setShow}
      note="Always shows spoiler text and attachments without a click, except in streamer mode. Previews and notifications keep them hidden."
    />
  )
}

export function ProfanitySwitch() {
  const on = useStore(s => s.profanityOn)
  const setOn = useStore(s => s.setProfanityOn)
  const failed = useStore(s => s.profanityFailed)
  const site = useStore(s => siteFilterOn(s.settings))
  const { label } = useInstanceLabel()
  const shown = filterSwitch(capabilities().wasm, on, failed)
  return (
    <div>
      <SettingSwitch
        label="Filter profanity"
        value={shown.on}
        onChange={setOn}
        disabled={!shown.usable}
      />
      <SettingNotes>
        {shown.note && (
          <p role="status" className="text-xs text-on-surface">
            {shown.note}
          </p>
        )}
        <Stack gap="2xs">
          <p className="text-xs text-on-surface-variant">
            Masks profanity in messages and names you see, including P2P chats. Click or tap a
            masked word to show it. Your own messages, names and servers are never masked for you.
            P2P content is never filtered by the instance.
          </p>
          {site && (
            <p className="text-xs text-on-surface-variant">
              <Name of={instanceName(label)} /> also blocks profanity in server content before it is
              posted.
            </p>
          )}
        </Stack>
      </SettingNotes>
    </div>
  )
}

function ConnectionSection() {
  const on = useStore(s => s.iceHelpers)
  const setOn = useStore(s => s.setIceHelpers)
  const relay = useStore(s => s.iceRelay)
  const setRelay = useStore(s => s.setIceRelay)
  const signedIn = useStore(s => s.me !== null)
  const info = useStore(s => s.instance?.ice)
  const own = useStore(s => ownTurn(s.relayPrefs))
  const { label } = useInstanceLabel()
  const named = <Name of={instanceName(label)} />
  const offer = iceOffer(info)
  const proxied = webProxy.read()
  const relayUsable = (info?.turn === true || own) && on && signedIn
  return (
    <PageRow id="user_connection">
      <PageHeading>Voice and P2P</PageHeading>
      <SettingNotes>
        <p className="text-xs text-on-surface-variant">
          {proxied
            ? 'The browser proxy setting in Network requires a TCP or TLS relay for calls and P2P links.'
            : 'Direct calls and P2P transfers show your IP address to the other person. Relay only sends traffic through a relay instead.'}
        </p>
      </SettingNotes>
      <SettingSwitch label="Use connection helpers" value={on} onChange={setOn} />
      <SettingNotes gap="2xs">
        <p className="text-xs text-on-surface-variant">
          {offer.length
            ? `Offered here: ${offer.join(', ')}.`
            : proxied
              ? 'No relay is available here.'
              : 'None: direct connections only, same network.'}
        </p>
        {offer.length > 0 && (
          <p className="text-xs text-on-surface-variant">
            Helpers let calls and P2P files connect across networks. They see your IP address, not
            what you send.
          </p>
        )}
      </SettingNotes>
      <SettingSwitch
        label="Use relay only for P2P (hides your IP)"
        value={proxied || (relay && relayUsable)}
        onChange={setRelay}
        disabled={proxied || !relayUsable}
      />
      <SettingNotes>
        <p className="text-xs text-on-surface-variant">
          {proxied ? (
            !on ? (
              'Enable connection helpers to use automatic relays.'
            ) : !signedIn ? (
              'Sign in to use an instance relay.'
            ) : (
              'Direct connections are off for every account in this browser.'
            )
          ) : relayUsable ? (
            info?.turn === true ? (
              'Others see the relay, not you. Calls may have more delay.'
            ) : (
              <>
                Others see your relay, not you. Voice channels and calls through the server need a
                relay from {named}, so they will not connect.
              </>
            )
          ) : info?.turn !== true && !own ? (
            <>Not available: {named} has no relay. You can add your own TURN relay below.</>
          ) : !signedIn ? (
            'Sign in to use the relay.'
          ) : (
            'Turn on connection helpers to use the relay.'
          )}
        </p>
      </SettingNotes>
    </PageRow>
  )
}

function LettersRow() {
  const account = useAccount()
  const allowed = useStore(canOpenLetters)
  const guard = useSettingsGuard()
  if (!allowed) return null
  const open = (compose: boolean) =>
    guard(() => {
      const state = account.store.getState()
      if (
        state.activeDialog?.kind !== 'settings' ||
        !client.canWritePage(account) ||
        !canOpenLetters(state)
      )
        return
      state.closeDialog()
      openLetters(account, compose)
    })
  return (
    <PageRow id="user_letters">
      <section>
        <PageHeading>Letters</PageHeading>
        <SettingNotes gap="md">
          <p className="text-sm text-on-surface-variant">
            Read your inbox, search conversations or finish a draft for this account.
          </p>
          <Row gap="sm" wrap>
            <Button size="md" variant="tonal" icon={Mail} onClick={() => open(false)}>
              Open Letters
            </Button>
            <Button size="md" icon={SquarePen} onClick={() => open(true)}>
              New letter
            </Button>
          </Row>
        </SettingNotes>
      </section>
    </PageRow>
  )
}

function ProfileSection() {
  const account = useAccount()
  const { label } = useInstanceLabel()
  const sessions = useSettingsLink('security', 'user_sessions')
  const privacy = useSettingsLink('privacy', 'user_privacy')
  const guard = useSettingsGuard()
  return (
    <Stack gap="lg">
      <PageRow id="user_account">
        <Stack gap="md">
          <AccountCard />
          <Row gap="sm" wrap role="group" aria-label="Account options">
            <Button
              variant="tonal"
              onClick={() =>
                guard(() => account.store.getState().openDialog({ kind: 'account_switcher' }))
              }
            >
              Switch account
            </Button>
            {sessions && <Button onClick={sessions}>Sessions</Button>}
            {privacy && <Button onClick={privacy}>Privacy</Button>}
          </Row>
          <ManageAccounts />
        </Stack>
      </PageRow>
      <LettersRow />
      <AccountLimits />
      <ProfileFields />
      <PageRow id="user_sign_in">
        <SignInSection />
      </PageRow>
      <AccountTrustRow />
      <PageRow id="user_instance">
        <PageHeading>
          About <Name of={instanceName(label)} />
        </PageHeading>
        <InstanceDetails />
      </PageRow>
    </Stack>
  )
}

function GeneralSection({ funEffects }: { funEffects: boolean }) {
  const visible = useContext(SettingsSectionVisible)
  const [recording, setRecording] = useState<KeyAction | null>(null)
  // Visited settings stay mounted. A hidden recorder must never capture a key.
  useEffect(() => {
    if (!visible) setRecording(null)
  }, [visible])
  const relays = useStore(s => s.me !== null)
  const theme = useStore(s => s.theme)
  const setTheme = useStore(s => s.setTheme)
  const streamer = useStore(s => s.streamer)
  const setStreamer = useStore(s => s.setStreamer)
  return (
    <Stack gap="lg">
      <StatusSection />
      <ChatSection />
      <section>
        <PageHeading>Voice and video</PageHeading>
        <PageRow id="user_voice_input">
          <VoiceInputSetting recordingTalk={recording === 'talk'} onRecord={setRecording} />
          <CallSoundSettings />
        </PageRow>
      </section>
      <KeyboardShortcutsSection recording={recording} onRecord={setRecording} />
      <ConnectionSection />
      <DeviceCheckSettings />
      {relays && (
        <PageRow id="user_relays">
          <RelaySection />
        </PageRow>
      )}
      <section>
        <PageHeading>Appearance</PageHeading>
        <PageRow id="user_announcements">
          <AnnouncementSetting />
        </PageRow>
        <PageRow id="user_theme">
          <Choice
            label="Theme"
            value={theme}
            options={[
              { value: 'light', label: 'Light' },
              { value: 'dark', label: 'Dark' },
              { value: 'black', label: 'Black' },
            ]}
            onChange={setTheme}
          />
        </PageRow>
        <PageRow id="user_theme_library">
          <ThemeLibrary mode={theme} onModeChange={setTheme} />
        </PageRow>
        <PageRow id="user_theme_colors">
          <ThemeColorSettings />
        </PageRow>
        {funEffects && (
          <PageRow id="user_style">
            <StyleSettings />
          </PageRow>
        )}
        <AnimationsSetting />
        <AvatarModeSetting />
        <AnimateModeSetting />
      </section>
      {funEffects && (
        <section>
          <PageHeading>Fun effects</PageHeading>
          <PageRow id="user_fun">
            <FxSettings />
          </PageRow>
        </section>
      )}
      <PageRow id="user_streamer">
        <SettingSwitch
          label="Streamer mode"
          value={streamer}
          onChange={setStreamer}
          hint="Blurs server names, usernames, and DM names until hovered."
        />
      </PageRow>
    </Stack>
  )
}

function ThemeColorSettings() {
  const accent = useDisplay(s => s.display.accent)
  const outline = useDisplay(s => s.display.outline)
  const change = useDisplay(s => s.change)
  return (
    <SettingNotes gap="lg">
      <ColorField
        label="Accent color"
        value={accent === TODAY_SEED ? null : accent}
        shown={accent}
        onChange={color => change({ accent: color ?? TODAY_SEED })}
        defaultNote="Using the built-in purple accent"
        resetLabel="Use purple"
      />
      <ColorField
        label="Black theme outline"
        value={outline.kind === 'custom' ? outline.color : null}
        shown={outline.kind === 'custom' ? outline.color : '#ffffff'}
        onChange={color =>
          change({ outline: color ? { kind: 'custom', color } : { kind: 'preset', id: 'neutral' } })
        }
        defaultNote="Using the accessible neutral outline"
        resetLabel="Use neutral"
      />
      <p className="text-xs text-on-surface-variant">
        Accent colors derive the app palette. The outline color applies in Black mode and is
        adjusted when needed to preserve contrast.
      </p>
    </SettingNotes>
  )
}

function P2pPage() {
  const p2pOn = useP2p(s => s.account !== null)
  return p2pOn ? <P2pSection /> : <P2pOffSection />
}

function Info({ id, title, children }: { id: string; title: string; children: React.ReactNode }) {
  return (
    <PageRow id={id}>
      <section>
        <p className={sectionCls}>{title}</p>
        <div className="text-sm text-on-surface-variant">
          <Stack gap="sm">{children}</Stack>
        </div>
      </section>
    </PageRow>
  )
}

function ModerationText() {
  const site = useStore(s => siteFilterOn(s.settings))
  const { label } = useInstanceLabel()
  return (
    <>
      <p>
        {site ? (
          <>
            <Name of={instanceName(label)} /> blocks profanity in server content before it is
            posted: names, channel topics, profile descriptions, file names and channel messages, as
            the admin set it up.
          </>
        ) : (
          <>
            <Name of={instanceName(label)} /> does not filter profanity in server content.
          </>
        )}{' '}
        DMs, passwords and P2P content are never filtered by the instance.
      </p>
      <p>
        Filter profanity in the Chat settings masks profanity in messages and names you see,
        including P2P chats. It only changes what you see, never what is stored or sent.
      </p>
      <p>Rate limits apply per IP across the API.</p>
    </>
  )
}

const WHERE: Record<Shortcut['where'], string> = {
  anywhere: '',
  composer: 'In the message box',
  messages: 'On a message',
  focused: 'On a message with the keyboard focus',
  selection: 'While selecting',
  mailbox: 'In Inbox and Letters lists',
}

const KEY_SECTIONS: { section: AppSection; title: string }[] = [
  { section: 'navigation', title: 'Navigation' },
  { section: 'accounts', title: 'Accounts' },
  { section: 'app', title: 'App' },
]

interface KeyRecording {
  recording: KeyAction | null
  onRecord: (action: KeyAction | null) => void
}

// Voice goes first so its keys stay near the input mode setting.
function KeyActionList({ recording, onRecord }: KeyRecording) {
  const input = useVoiceInput()
  const save = (next: VoiceInput) => saveVoiceInput(next)
  const group = (title: string, actions: readonly KeyAction[], note?: React.ReactNode) => (
    <Stack key={title} gap="sm">
      <h3 className="text-sm font-medium text-on-surface">{title}</h3>
      {actions.map(action => (
        <ActionKeys
          key={action}
          action={action}
          input={input}
          recording={recording === action}
          onRecord={onRecord}
          save={save}
        />
      ))}
      {note}
    </Stack>
  )
  return (
    <Stack gap="lg">
      {group('Voice', actionsFor(input.mode), <SystemShortcutSettings input={input} save={save} />)}
      {KEY_SECTIONS.map(({ section, title }) =>
        group(
          title,
          APP_ACTIONS.filter(a => APP_ACTION_INFO[a].section === section)
        )
      )}
    </Stack>
  )
}

function ShortcutList() {
  return (
    <Grid as="dl" cols="pair" gap="lg" lineGap="xs" look="@max-sm:grid-cols-1 wrap-anywhere">
      {SHORTCUTS.map(sc => (
        <div key={`${sc.keys} ${sc.where}`} className="contents">
          <dt>
            <Surface
              as="kbd"
              fit
              pad="xs"
              inset="chip"
              tone="base"
              radius="none"
              text="xs"
              look="rounded-md edge-outline-variant font-mono"
            >
              {shortcutLabel(sc.keys)}
            </Surface>
          </dt>
          <dd>
            {sc.action}
            {WHERE[sc.where] && (
              <span className="text-on-surface-variant/70"> · {WHERE[sc.where]}</span>
            )}
          </dd>
        </div>
      ))}
    </Grid>
  )
}

function KeyboardShortcutsSection(recorder: KeyRecording) {
  return (
    <PageRow id="user_shortcuts">
      <section>
        <PageHeading>Keyboard shortcuts</PageHeading>
        <SettingNotes gap="md">
          <div className="text-sm text-on-surface-variant">
            <Stack gap="lg">
              <p>
                Select text in the message box or the edit box for the formatting toolbar, or use
                the keys below. Spoilers are written as ||text|| and stay hidden until clicked,
                unless Show spoilers is set to Always.
              </p>
              <KeyActionList {...recorder} />
              <Stack gap="sm" look="@container">
                <h3 className="text-sm font-medium text-on-surface">Other keys</h3>
                <ShortcutList />
              </Stack>
            </Stack>
          </div>
        </SettingNotes>
      </section>
    </PageRow>
  )
}

function InformationSection() {
  const plugins = useStore(s => s.instance?.plugins)
  const uploadMib = useStore(s => Math.round(limitsOf(s.instance).upload_bytes / 1048576))
  return (
    <Stack gap="lg">
      <Info id="user_info_about" title="About RChat">
        <p>
          RChat brings conversations, Letters and posts together. Your instance and account
          determine which features you can use.
        </p>
        <p>
          Call sounds use marimba and vibraphone recordings from the Versilian Community Sample
          Library by Versilian Studios (CC0 1.0), arranged for RChat.
        </p>
      </Info>
      <Info id="user_info_docs" title="Docs">
        <DocsEntry />
        {!!plugins?.length && (
          <Stack gap="sm">
            <h3 className="font-medium">Server plugins</h3>
            <p>
              The server operator built these plugins into this site. They can change how the server
              handles messages.
            </p>
            {plugins.map(plugin => (
              <details key={plugin.id}>
                <summary>
                  {plugin.name} · {plugin.version}
                </summary>
                <p className="break-words text-sm">
                  {plugin.id} · {plugin.tier} · {plugin.kind}
                </p>
                <code className="break-all text-xs">{plugin.hash}</code>
              </details>
            ))}
          </Stack>
        )}
      </Info>
      <Info id="user_info_accounts" title="Accounts and passwords">
        <p>
          You can create an account without an email address or phone number. If your site allows
          backup phrases, save one in Settings → Security before you lose your password. If you use
          an authenticator app, save your recovery codes too.
        </p>
        <p>
          A word password is an ordered selection of 7 words from a set of 20. Anyone can see the
          set for your username. Keep your selection and its order private.
        </p>
        <p>
          Changing your password signs out your other sessions. You can review and end sessions in
          Settings → Security.
        </p>
      </Info>
      <Info id="user_info_files" title="Files and attachments">
        <p>
          Server uploads are capped at {uploadMib}MB and deleted exactly one day after posting; the
          message stays and shows a removal notice. Uploaded blobs live in the server database.
        </p>
        <p>
          P2P attachments transfer directly from the sender’s device. They’re available while the
          sender is online and keeps the file. The sender can set an expiry when sending.
        </p>
      </Info>
      <Info id="user_info_voice" title="Voice and video">
        <p>
          Voice channels and calls use WebRTC to connect devices directly. By default there is no
          relay and no external service, so media never passes through the server. If the instance
          offers connection helpers (public STUN servers or its own relay), they help peers on
          different networks find each other, and a relay may forward the encrypted media. Turn them
          off under Voice and P2P to connect only directly.
        </p>
        <p>
          A direct connection shows your IP address to the other person. With relay only on, they
          see the relay instead. Images sent over P2P load when you click them, unless relay only is
          on.
        </p>
        <p>
          You can add your own relays for P2P files and P2P calls. Each side uses its own relays, so
          people with different relays still connect, relay to relay. Before you connect through
          someone else&apos;s relay that you don&apos;t know, you are asked first. Relay only is the
          only real protection, since a peer can always skip relays.
        </p>
      </Info>
      <Info id="user_info_servers" title="Servers and identity">
        <p>
          Lowercased usernames are user IDs, and lowercased server names are server IDs and also the
          invite codes; knowing a server&apos;s name is enough to join or view it. Password
          protected servers require the password first.
        </p>
        <p>
          Guests can open servers by name and receive live updates. Guest chat and guest voice each
          need to be enabled by the site and the server. Guests stay out of the online member list.
          Their server list is saved in their browser.
        </p>
      </Info>
      <Info id="user_info_moderation" title="Moderation">
        <ModerationText />
      </Info>
    </Stack>
  )
}

const SECTION_ICONS: Record<SettingsSection, LucideIcon> = {
  profile: UserRound,
  security: ShieldCheck,
  applications: Blocks,
  developer: CodeXml,
  privacy: ShieldCheck,
  social: Newspaper,
  general: SlidersHorizontal,
  display: Monitor,
  notifications: Bell,
  desktop: MonitorCog,
  network: Globe,
  palette: Command,
  command_log: History,
  sync: RefreshCw,
  p2p: Network,
  information: InfoIcon,
}

function useSecurityRows() {
  const phrase = useStore(
    s => s.settings.backup_phrase && s.me?.password_temporary?.change !== 'required'
  )
  const on = useStore(s => hasAuthenticator(s.me))
  const enrol = useStore(s => s.settings.two_factor === true)
  const tokens = useStore(s => s.settings.personal_tokens !== undefined)
  return { phrase, on, enrol, tokens }
}
function SecuritySection() {
  const { phrase, on, enrol, tokens } = useSecurityRows()
  const noPhrase = useStore(s => policyOf(s)?.values.backup_phrase === false)
  const username = useStore(s => s.me?.username)
  return (
    <Stack as="section" gap="lg" key={username}>
      <ProtectionBanner settings />
      <ModeratorReminders />
      <SignInLinks>
        {(links, list) => (
          <>
            {list.notice}
            {(on || enrol) && (
              <PageRow id="user_two_factor">
                <FactorSettings links={links ?? NO_LINKS} />
              </PageRow>
            )}
            {on && (
              <PageRow id="user_devices">
                <RememberedDevices />
              </PageRow>
            )}
            {noPhrase && (
              <PageRow id="user_phrase">
                <p className="text-sm text-on-surface-variant">
                  Backup phrases are off for your account.
                </p>
              </PageRow>
            )}
            {phrase && !noPhrase && (
              <PageRow id="user_phrase">
                <BackupPhrase links={links ?? NO_LINKS} />
              </PageRow>
            )}
            {tokens && (
              <PageRow id="user_tokens">
                <PersonalTokens links={links ?? NO_LINKS} />
              </PageRow>
            )}
          </>
        )}
      </SignInLinks>
      <PageRow id="user_sessions">
        <SessionsSection />
      </PageRow>
    </Stack>
  )
}

function SectionBody({ section, funEffects }: { section: SettingsSection; funEffects: boolean }) {
  const audience = useSettingsLink('social', 'user_social_audience')
  switch (section) {
    case 'profile':
      return <ProfileSection />
    case 'social':
      return <SocialSettings />
    case 'general':
      return <GeneralSection funEffects={funEffects} />
    case 'display':
      return <DisplaySection />
    case 'notifications':
      return (
        <PageRow id="user_notifications">
          <NotificationsSection />
        </PageRow>
      )
    case 'network':
      return <NetworkSettings />
    case 'desktop':
      return <DesktopSection />
    case 'security':
      return <SecuritySection />
    case 'developer':
      return (
        <Stack as="section" gap="lg">
          <PageRow id="user_developer">
            <DeveloperApps />
          </PageRow>
          <PluginManagerSection />
        </Stack>
      )
    case 'applications':
      return (
        <PageRow id="user_applications">
          <ConnectedApps />
        </PageRow>
      )
    case 'privacy':
      return (
        <Stack as="section" gap="lg">
          <PageRow id="user_privacy">
            <PrivacyChoices />
            {audience && (
              <ListRow
                icon={Newspaper}
                label="Post audience and discovery"
                description="Review guest viewing and recommendations in Posts and feeds."
                onClick={audience}
                chevron
                wrap
              />
            )}
          </PageRow>
          <PageRow id="user_links">
            <LinkSafetySection />
          </PageRow>
          <PhotoDetailsChoice />
          <PageRow id="user_blocked">
            <PageHeading>Blocked users</PageHeading>
            <SettingNotes>
              <BlockedUsersSection />
            </SettingNotes>
          </PageRow>
          <DeviceKeySection />
        </Stack>
      )
    case 'p2p':
      return (
        <PageRow id="user_p2p">
          <P2pPage />
        </PageRow>
      )
    case 'sync':
      return (
        <>
          <PageRow id="user_move">
            <MoveSection />
          </PageRow>
          <PageRow id="user_sync">
            <ConfigSyncSection />
          </PageRow>
        </>
      )
    case 'command_log':
      return (
        <PageRow id="user_command_log">
          <CommandLogSettings />
        </PageRow>
      )
    case 'palette':
      return <PaletteSettingsSection />
    case 'information':
      return <InformationSection />
  }
}

function Menu() {
  const account = useAccount()
  const funEffects = useFx() !== null

  const closeDialog = useStore(s => s.closeDialog)
  const signedIn = useStore(s => s.me !== null && !s.guest)
  const p2pOn = useP2p(s => s.account !== null)
  const kept = useStore(
    s =>
      !s.settings.p2p &&
      (policyOf(s)?.values.p2p === false || account.identities.offlineData().length > 0)
  )
  const desktop = desktopInfo() !== null && inShell()
  const applications = useStore(s => s.settings.oauth_provider !== undefined)
  const developer = useStore(s => s.settings.oauth_provider === true)
  const social = useStore(socialAccount)
  const letters = useStore(canOpenLetters)
  const profileVisibility = useStore(s => !!s.settings.profile_visibility)
  const remoteProfiles = useStore(s => !!s.settings.fed && !!s.settings.fed_profiles)
  const webPush = useStore(s => signedIn && !!s.instance?.features?.web_push)
  const shown = settingsSections({
    signedIn,
    social,
    p2p: p2pOn || kept,
    desktop,
    applications,
    developer,
  })
  const asked = useStore(s =>
    s.activeDialog?.kind === 'settings' ? (s.activeDialog.section ?? null) : null
  )
  const focus = useStore(s =>
    s.activeDialog?.kind === 'settings' ? (s.activeDialog.focus ?? null) : null
  )
  const pickFor = () => (asked || focus ? sectionFor(asked, focus, shown) : null)
  const [picked, setPicked] = useState<SettingsSection | null>(pickFor)
  // Shortcut links open the General section directly at the row that contains their controls.
  // Other focus targets own their scrolling inside the section that renders them.
  const focusRow =
    focus === 'account_limits'
      ? 'user_limits'
      : focus === 'network_check'
        ? 'user_network_check'
        : focus === 'proxy_exception'
          ? 'user_proxy_rules'
          : focus === 'shortcuts'
            ? 'user_shortcuts'
            : focus === 'backup_phrase'
              ? 'user_phrase'
              : focus === 'forget_devices'
                ? 'user_devices'
                : focus === 'create_token'
                  ? 'user_tokens'
                  : focus === 'activitypub'
                    ? 'user_social_activitypub'
                    : focus === 'approve_device_sign_in' || asked === 'sessions'
                      ? 'user_sessions'
                      : null
  const [row, setRow] = useState<string | null>(focusRow)
  const sso = useStore(s => s.activeDialog?.kind === 'settings' && s.activeDialog.sso)
  const askKey = sso || `${asked}|${focus}`
  const [seenAsk, setSeenAsk] = useState(askKey)
  if (seenAsk !== askKey) {
    setSeenAsk(askKey)
    if (asked || focus) {
      setPicked(pickFor())
      setRow(focusRow)
    }
  }
  const section = picked !== null && shown.includes(picked) ? picked : shown[0]
  const security = useSecurityRows()
  const sections: PageSection[] = shown.map(id => ({
    id,
    label: SECTION_LABELS[id],
    icon: SECTION_ICONS[id],
    group: SECTION_GROUPS[id],
    rows: settingsRows(id, {
      signedIn,
      letters,
      profileVisibility,
      remoteProfiles,
      webPush,
      desktop,
      shell: inShell(),
      security,
      funEffects,
      p2p: p2pOn || kept,
    }),
    outline: true,
    render: () => <SectionBody section={id} funEffects={funEffects} />,
  }))
  const open = (id: string | null, at?: string) => {
    setPicked(id === null ? null : (shown.find(s => s === id) ?? shown[0]))
    setRow(at ?? null)
  }

  return (
    <SettingsPage
      title="Settings"
      closeTitle={unnamed('Close settings')}
      layer="dialog"
      top
      sections={sections}
      active={picked === null ? null : section}
      row={row}
      header={<NavAccount section={picked === null ? null : section} />}
      onSection={open}
      onClose={closeDialog}
    />
  )
}
