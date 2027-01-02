'use client'

import { Name, NameSelect, useNameLabel, useNameLabels } from './name'
import {
  accountLabel,
  handleName,
  instanceAddress,
  instanceName,
  labelWith,
  type NameValue,
} from '../lib/names'
import { useEffect, useRef, useState, useSyncExternalStore, type KeyboardEvent } from 'react'
import { useRouter } from 'next/navigation'
import {
  ArrowDown,
  ArrowUp,
  Check,
  ChevronLeft,
  GripVertical,
  Fingerprint,
  LogOut,
  MoreHorizontal,
  Plus,
  Settings,
  Shield,
  UsersRound,
  X,
} from 'lucide-react'
import { logoutForLogin } from '../login/account_login'
import { client } from '../lib/client/client'
import { accountStorage } from '../lib/client/keys'
import { railBlocks } from '../lib/client/rail_blocks'
import { savedConnection } from '../lib/client/saved_session'
import { ownInstance, readLocal } from '../lib/instances'
import { useAccount, useStore } from '../lib/client/react'
import {
  createSwitcherSource,
  moveSwitcherRow,
  type OrderTarget,
  signOutSwitcherAccount,
  type SwitcherRow,
} from '../lib/client/switcher_rows'
import { switchActor, switcherSession } from '../lib/client/switch_actor'
import { setConnected, setIdentityBackground } from '../lib/client/book'
import { IdentityEnrollment } from './p2p/identity_enrollment'
import { confirmIdentityRemoval } from '../lib/client/identity_enrollment'
import type { SettingsSection } from '../lib/settings_sections'
import { AccountTag, ActorAvatar, InstanceTag } from './account_tag'
import { hostedLockMessage } from '../lib/client/hosted_policy'
import { useAddingAllowed } from './add_instance'
import { longPress, useMedia } from './context_menu'
import { RailInstance } from './instance_badge'
import { PingBadge } from './ping_badge'
import { InstallButton } from './pwa_register'
import { Button, IconButton, ListRow, CardButton } from './controls'
import { Row, Stack, Surface, Inset } from './layout'
import { Sheet, smallFieldCls } from './ui'
import { obj, opt, parseJson, str, type Schema } from '../lib/schema'

function useRows() {
  const [source] = useState(createSwitcherSource)
  return useSyncExternalStore(source.subscribe, source.getSnapshot, source.getSnapshot)
}
const NARROW = '(max-width: 767px)'
const keyOf = (row: SwitcherRow) => JSON.stringify([row.origin, row.username, row.local])

export function useActiveSwitcherRow() {
  const model = useRows()
  const group = model.groups.find(g => g.rows.some(r => r.active))
  return { group, row: group?.rows.find(r => r.active), otherBadge: model.otherBadge }
}

export function AccountSwitcherTile() {
  const account = useAccount()
  const { group, row, otherBadge } = useActiveSwitcherRow()
  const label = useNameLabels()
  const open = useStore(s => s.activeDialog?.kind === 'account_switcher')
  const show = () => account.store.getState().openDialog({ kind: 'account_switcher' })
  if (!row || !group) return <RailInstance open={open} onClick={show} />
  const acting = label.line(
    'Account menu and settings',
    () =>
      labelWith`Acting as ${label(accountLabel(row.display))} on ${label(instanceName(group.name))} (${label(instanceAddress(group.host))}). Account menu and settings`
  )
  const title = otherBadge ? labelWith`${acting}. ${otherBadge} mentions on other accounts` : acting
  return (
    <div className="flex w-16 justify-center">
      <CardButton
        aria-haspopup="dialog"
        data-switcher-tile
        open={open}
        onClick={show}
        column
        pad="sm"
        title={title}
        label={title}
        place="w-full"
      >
        <span className="relative flex min-h-8 items-center">
          <ActorAvatar row={row} size={36} />
          <span className="absolute -right-2 -bottom-1 flex">
            <InstanceTag origin={group.origin} name={group.name} />
          </span>
          <PingBadge count={otherBadge} className="absolute -top-1 -left-2" />
        </span>
        <Stack as="span" gap="none" place="w-full">
          <Name of={accountLabel(row.display)} look="truncate text-xs font-semibold" />
          <Name of={instanceName(group.name)} look="truncate text-3xs text-on-surface-variant" />
        </Stack>
      </CardButton>
    </div>
  )
}

// These act on the account that opened the switcher, even when a P2P identity is in view.
function ProfileActions({ multiple }: { multiple: boolean }) {
  const account = useAccount()
  const me = useStore(s => s.me)
  const guest = useStore(s => s.guest)
  const peer = useStore(s => s.settings.p2p)
  const router = useRouter()
  const say = useNameLabels()
  const exit = guest
    ? 'Exit guest mode'
    : me && multiple
      ? say.line(
          'Log out',
          () =>
            labelWith`Log out of ${say(accountLabel(me.username))} on ${say(instanceName(account.conn.name))}`
        )
      : 'Log out'
  const logOut = () => {
    account.store.getState().closeDialog()
    if (multiple) {
      signOutSwitcherAccount(account.conn.origin, me?.username ?? null)
      return
    }
    logoutForLogin(account)
    router.replace('/login')
  }
  return (
    <Inset
      data-profile-actions
      role="group"
      aria-label="Current account"
      border="top"
      pad="2xs"
      place="shrink-0"
    >
      <ListRow
        icon={Settings}
        variant="menu"
        label="Settings"
        name="Settings"
        aria-haspopup="dialog"
        wrap
        onClick={() => account.store.getState().openDialog({ kind: 'settings' })}
      />
      {me && !guest && peer && (
        <ListRow
          icon={Fingerprint}
          variant="menu"
          label="P2P identities"
          name="P2P identities"
          aria-haspopup="dialog"
          wrap
          onClick={() => account.store.getState().openDialog({ kind: 'settings', section: 'p2p' })}
        />
      )}
      {me?.is_site_admin && !guest && (
        <ListRow
          icon={Shield}
          variant="menu"
          label="Site administration"
          name="Site administration"
          wrap
          onClick={() => {
            const state = account.store.getState()
            state.closeDialog()
            state.openAdmin()
          }}
        />
      )}
      <InstallButton menu />
      {(me || guest) && (
        <ListRow
          icon={LogOut}
          variant="menu"
          tone="danger"
          label={exit}
          name={exit}
          wrap
          onClick={logOut}
        />
      )}
    </Inset>
  )
}

// `section` is the open section; null opens the other account's settings on the list of sections.
export function SettingsAccountPicker({ section }: { section: SettingsSection | null }) {
  const owner = useAccount()
  const model = useRows()
  const label = useNameLabels()
  const rows = model.groups.flatMap(g =>
    g.rows
      .filter(r => r.local === null && r.status !== 'Signed out')
      .map(r => ({ row: r, name: g.name }))
  )
  if (rows.length < 2) return null
  const current = rows.find(({ row }) => switcherSession(row) === owner)
  return (
    <Stack as="label" gap="2xs">
      <span className="text-xs text-on-surface-variant">Settings for</span>
      <NameSelect
        value={current ? keyOf(current.row) : ''}
        className={`max-w-full min-w-28 ${smallFieldCls} text-on-surface`}
        onChange={e => {
          const next = rows.find(({ row }) => keyOf(row) === e.target.value)?.row
          if (!next) return
          void switchActor(next, owner, target => {
            target.store
              .getState()
              .openDialog(section === null ? { kind: 'settings' } : { kind: 'settings', section })
          }).catch(e => owner.store.getState().setError(String(e)))
        }}
      >
        {rows.map(({ row, name }, i) => (
          <option key={keyOf(row)} value={keyOf(row)}>
            {label.line(
              labelWith`Account ${i + 1}`,
              () => labelWith`${label(accountLabel(row.display))} · ${label(instanceName(name))}`
            )}
          </option>
        ))}
      </NameSelect>
    </Stack>
  )
}

const ORDER_TARGET: Schema<OrderTarget> = obj({
  origin: str(),
  username: opt(str()),
  local: opt(str()),
})

const sameLevel = (a: OrderTarget, b: OrderTarget) =>
  a.username === undefined
    ? b.username === undefined
    : b.username !== undefined &&
      a.origin === b.origin &&
      (a.local === undefined
        ? b.local === undefined
        : b.local !== undefined && a.username === b.username)

function OrderHandle({
  of,
  target,
  index,
  order,
  reorder,
}: {
  of: NameValue
  target: OrderTarget
  index: number
  order: OrderTarget[]
  reorder: (t: OrderTarget, to: OrderTarget) => void
}) {
  const label = useNameLabel(
    of,
    target.local ? 'identity' : target.username ? 'account' : 'instance'
  )
  return (
    <span className="inline-flex max-w-full shrink-0 flex-wrap items-center">
      <IconButton
        draggable
        data-order-target={JSON.stringify(target)}
        data-order-index={index}
        onDragStart={e => {
          e.dataTransfer.setData('application/x-rchat-order', JSON.stringify(target))
          e.dataTransfer.effectAllowed = 'move'
        }}
        onPointerDown={e => {
          if (e.pointerType === 'touch') e.currentTarget.setPointerCapture(e.pointerId)
        }}
        onPointerUp={e => {
          if (e.pointerType !== 'touch') return
          const el = document
            .elementFromPoint(e.clientX, e.clientY)
            ?.closest<HTMLElement>('[data-order-target]')
          if (!el) return
          const other = parseJson(el.dataset.orderTarget ?? '', ORDER_TARGET)
          if (other.ok && sameLevel(target, other.value)) reorder(target, other.value)
        }}
        icon={GripVertical}
        label={labelWith`Drag ${label}`}
        size="lg"
        shape="square"
        grip
      ></IconButton>
      <IconButton
        icon={ArrowUp}
        label={labelWith`Move ${label} up`}
        tooltip="Move up"
        size="lg"
        shape="square"
        disabled={index === 0}
        onClick={() => reorder(target, order[index - 1])}
      />
      <IconButton
        icon={ArrowDown}
        label={labelWith`Move ${label} down`}
        tooltip="Move down"
        size="lg"
        shape="square"
        disabled={index === order.length - 1}
        onClick={() => reorder(target, order[index + 1])}
      />
    </span>
  )
}

function AccountList({
  manage,
  modeChange,
}: {
  manage: boolean
  modeChange?: (manage: boolean) => void
}) {
  const owner = useAccount()
  const model = useRows()
  const canAdd = useAddingAllowed()
  const flat = model.groups.flatMap(g => g.rows)
  const list = useRef<HTMLDivElement>(null)
  const [actions, setActions] = useState<string | null>(null)
  const [adding, setAdding] = useState<SwitcherRow | null>(null)
  const reorder = (from: OrderTarget, to: OrderTarget) =>
    void client.updateBook(book => moveSwitcherRow(book, from, to))
  const drag = (target: OrderTarget, index: number) => ({
    'data-order-target': JSON.stringify(target),
    'data-drop-index': index,
    onDragOver: (e: React.DragEvent) => {
      if (e.dataTransfer.types.includes('application/x-rchat-order')) e.preventDefault()
    },
    onDrop: (e: React.DragEvent) => {
      const raw = e.dataTransfer.getData('application/x-rchat-order')
      if (!raw) return
      e.preventDefault()
      e.stopPropagation()
      const from = parseJson(raw, ORDER_TARGET)
      if (from.ok && sameLevel(from.value, target)) reorder(from.value, target)
    },
  })
  const select = (r: SwitcherRow) =>
    void switchActor(r, owner).catch(e => owner.store.getState().setError(String(e)))
  const keys = (e: KeyboardEvent) => {
    if (manage || adding || e.altKey || e.ctrlKey || e.metaKey) return
    const rows = Array.from(
      list.current?.querySelectorAll<HTMLButtonElement>('button[data-account-row]') ?? []
    )
    const i = rows.indexOf(document.activeElement as HTMLButtonElement)
    if (/^[1-9]$/.test(e.key)) {
      const row = flat[Number(e.key) - 1]
      if (row) {
        e.preventDefault()
        select(row)
      }
      return
    }
    if (i >= 0 && (e.key === 'ArrowDown' || e.key === 'ArrowUp')) {
      e.preventDefault()
      rows[(i + (e.key === 'ArrowDown' ? 1 : -1) + rows.length) % rows.length]?.focus()
    }
  }
  useEffect(() => {
    if (modeChange && !manage && !adding) {
      const chosen = list.current?.querySelector<HTMLButtonElement>('button[aria-current="true"]')
      const first = list.current?.querySelector<HTMLButtonElement>('button[data-account-row]')
      const fallback = list.current?.querySelector<HTMLButtonElement>(
        '[data-profile-actions] button'
      )
      ;(chosen ?? first ?? fallback)?.focus()
    }
  }, [modeChange, manage, adding])
  const signOut = (r: SwitcherRow) => {
    const target = switcherSession(r)
    const mark = target?.lifetime.sessionMark()
    const storage = accountStorage(target?.conn ?? savedConnection(r.origin))
    const key = r.username === null ? storage.key('rchat_guest') : storage.token(r.username)
    const credential = readLocal(key)
    owner.store.getState().askConfirm({
      title: 'Sign out of this account?',
      body: 'Other accounts on this device stay signed in.',
      confirm: 'Sign out',
      action: async () => {
        if (
          readLocal(key) !== credential ||
          switcherSession(r) !== target ||
          target?.lifetime.sessionMark() !== mark
        )
          return
        await signOutSwitcherAccount(r.origin, r.username)
        setActions(null)
      },
    })
  }
  const removePeer = (r: SwitcherRow) => {
    const account = switcherSession(r)
    if (account && r.local) confirmIdentityRemoval(owner, account, r.local)
  }
  if (adding) {
    const target = switcherSession(adding)
    if (target) return <IdentityEnrollment account={target} cancel={() => setAdding(null)} />
  }
  return (
    <Stack gap="none" ref={list} onKeyDown={keys} place="shrink-0">
      {/* Let the sheet scroll as a whole on short phones. Limit a long desktop list so
          the actions below it stay in reach, without shrinking the list to zero. */}
      <div
        className={modeChange ? 'md:max-h-dvh-50 md:overflow-y-auto md:scroll-pt-16' : undefined}
      >
        {model.groups.map((g, gi) => {
          const accounts = g.rows.filter(r => r.local === null && r.username !== null)
          return (
            <section key={g.origin} aria-label={g.name}>
              {(model.groups.length > 1 || manage) && (
                <Surface
                  tone="base"
                  radius="lg"
                  pad="md"
                  inset="bar"
                  place="md:sticky md:top-0 md:z-raised"
                  {...drag({ origin: g.origin }, gi)}
                >
                  <Row gap="sm" wrap>
                    <InstanceTag origin={g.origin} name={g.name} />
                    <span className="min-w-0 grow basis-24 truncate text-sm font-semibold">
                      <Name of={instanceName(g.name)} />{' '}
                      <Name
                        as="small"
                        of={instanceAddress(g.host)}
                        look="font-normal text-on-surface-variant"
                      />
                    </span>
                    {manage && model.groups.length > 1 && (
                      <OrderHandle
                        of={instanceName(g.name)}
                        target={{ origin: g.origin }}
                        index={gi}
                        order={model.groups}
                        reorder={reorder}
                      />
                    )}
                  </Row>
                </Surface>
              )}
              {g.rows.map(r => {
                const key = keyOf(r),
                  own = !!r.username
                const peers = g.rows.filter(
                  x => x.username === r.username && x.local !== null && x.saved
                )
                const ordered = r.local ? peers : accounts
                const index = ordered.indexOf(r)
                const target = {
                  origin: r.origin,
                  username: r.username ?? undefined,
                  local: r.local ?? undefined,
                }
                const opened = actions === key
                return (
                  <Inset
                    key={key}
                    {...(manage && own && r.saved ? drag(target, index) : {})}
                    pad={r.local ? 'lg' : 'none'}
                    inset="sides"
                  >
                    <Surface tone="plain" radius="none" pad="2xs" inset="bar">
                      <Row gap="2xs" wrap justify="end">
                        <CardButton
                          data-account-row={key}
                          {...longPress(() => setActions(key))}
                          onClick={() => select(r)}
                          place="min-w-0 max-w-full grow"
                          pad="sm"
                          current={r.active}
                        >
                          <ActorAvatar row={r} size={r.local ? 24 : 32} />
                          <span className="min-w-0 flex-1 wrap-anywhere">
                            <span className="block truncate text-sm font-medium">
                              <Name of={accountLabel(r.display)} />{' '}
                              {!r.local && r.username && (
                                <Name
                                  as="small"
                                  of={handleName(r.username, true)}
                                  before="@"
                                  look="font-normal text-on-surface-variant"
                                />
                              )}
                            </span>
                            <span className="block text-xs text-on-surface-variant">
                              {r.local ? 'P2P · ' : ''}
                              {r.status}
                            </span>
                            {r.stale && (
                              <span
                                role="status"
                                title="Could not check this account for new activity. Switch to it to try again."
                                className="block text-xs text-error"
                              >
                                Could not check for new activity
                              </span>
                            )}
                          </span>
                          {r.status === 'Signed out' && (
                            <span className="text-xs text-primary">Sign in</span>
                          )}
                          <PingBadge count={r.badge} />
                          {r.unread && (
                            <span aria-label="Unread" className="size-2 rounded-full bg-primary" />
                          )}
                          {r.active && <Check size={16} aria-label="Acting as" />}
                        </CardButton>
                        {(manage || opened) && (
                          <Row gap="2xs" wrap justify="end" place="max-w-full">
                            {manage && own && r.saved && ordered.length > 1 && (
                              <OrderHandle
                                of={accountLabel(r.display)}
                                target={target}
                                index={index}
                                order={ordered.map(row => ({
                                  origin: row.origin,
                                  username: row.username!,
                                  local: row.local ?? undefined,
                                }))}
                                reorder={reorder}
                              />
                            )}
                            <IconButton
                              icon={MoreHorizontal}
                              label="Account actions"
                              size="lg"
                              shape="square"
                              aria-expanded={opened}
                              onClick={() => setActions(opened ? null : key)}
                            />
                          </Row>
                        )}
                      </Row>
                    </Surface>
                    {opened && (
                      <Surface tone="plain" radius="none" pad="sm">
                        <Surface tone="high" radius="lg" pad="2xs" gap="2xs">
                          {own && (
                            <ListRow
                              tone="primary"
                              role="switch"
                              aria-checked={r.background}
                              label={r.local ? 'Run in the background' : 'Keep connected'}
                              wrap
                              onClick={() =>
                                void client.updateBook(b =>
                                  r.local
                                    ? setIdentityBackground(
                                        b,
                                        r.origin,
                                        r.username!,
                                        r.local,
                                        !r.background
                                      )
                                    : setConnected(b, r.origin, r.username!, !r.background)
                                )
                              }
                            />
                          )}
                          {r.local ? (
                            <ListRow
                              tone="primary"
                              label="Remove identity"
                              wrap
                              onClick={() => removePeer(r)}
                            />
                          ) : (
                            <>
                              {own &&
                                switcherSession(r)?.store.getState().settings.p2p &&
                                r.status !== 'Signed out' && (
                                  <ListRow
                                    tone="primary"
                                    label="Add a P2P identity"
                                    wrap
                                    onClick={() => {
                                      setAdding(r)
                                    }}
                                  />
                                )}
                              {r.status !== 'Signed out' && (
                                <ListRow
                                  tone="primary"
                                  label="Sign out"
                                  wrap
                                  onClick={() => signOut(r)}
                                />
                              )}
                            </>
                          )}
                        </Surface>
                      </Surface>
                    )}
                  </Inset>
                )
              })}
              <Surface tone="plain" radius="none" pad="2xs">
                <ListRow
                  tone="primary"
                  icon={Plus}
                  wrap
                  onClick={() =>
                    owner.store.getState().openDialog({ kind: 'add_instance', origin: g.origin })
                  }
                  label={
                    <>
                      Add an account on <Name of={instanceName(g.name)} />
                    </>
                  }
                />
              </Surface>
            </section>
          )
        })}
      </div>
      {manage && !canAdd && (
        <Surface tone="plain" radius="none" pad="md" inset="bar">
          <p className="text-sm">{hostedLockMessage()}</p>
        </Surface>
      )}
      <Surface as="footer" tone="plain" radius="none" border="top" pad="sm" place="shrink-0">
        <Row gap="2xs" align="stretch" justify="between" wrap>
          {canAdd && (
            <Button
              icon={Plus}
              onClick={() => owner.store.getState().openDialog({ kind: 'add_instance' })}
            >
              Add an instance
            </Button>
          )}
          {modeChange && (
            <Button
              icon={manage ? ChevronLeft : UsersRound}
              onClick={() => {
                modeChange(!manage)
                setActions(null)
              }}
            >
              {manage ? 'Back to accounts' : 'Manage accounts'}
            </Button>
          )}
        </Row>
      </Surface>
      {modeChange && !manage && (
        <ProfileActions
          multiple={
            railBlocks(model.groups, canAdd ? undefined : ownInstance()?.origin).accountCount > 1
          }
        />
      )}
    </Stack>
  )
}

export function ManageAccounts() {
  return (
    <Stack as="section" gap="sm" aria-label="Accounts on this device">
      <p role="heading" aria-level={3} className="text-sm font-semibold">
        Accounts on this device
      </p>
      <AccountList manage />
    </Stack>
  )
}

export function SwitcherDialog({ initialManage }: { initialManage: boolean }) {
  const owner = useAccount()
  const [manage, setManage] = useState(initialManage)
  const model = useRows()
  const group = model.groups.find(g => g.rows.some(r => r.active))
  const actor = group?.rows.find(r => r.active)
  const close = owner.store.getState().closeDialog
  const narrow = useMedia(NARROW)
  return (
    <Sheet
      sheet={narrow}
      float={{ place: 'rail-top', backdrop: 'clear' }}
      surface="base"
      onClose={close}
      aria-label={manage ? 'Manage accounts' : 'Switch account'}
    >
      <Inset as="header" pad="md" inset="bar" place="shrink-0">
        <Row gap="sm" justify="between">
          <h2 className="min-w-0 flex-1 font-semibold wrap-anywhere">
            {manage ? (
              'Manage accounts'
            ) : actor && group ? (
              <Row as="span" gap="2xs" wrap place="max-w-full inline-flex">
                Acting as <AccountTag row={actor} name={group.name} />
              </Row>
            ) : (
              'Switch account'
            )}
          </h2>
          <IconButton
            icon={X}
            label="Close account switcher"
            size="lg"
            shape="square"
            onClick={close}
          />
        </Row>
      </Inset>
      <AccountList manage={manage} modeChange={setManage} />
    </Sheet>
  )
}
