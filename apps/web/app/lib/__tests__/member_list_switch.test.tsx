import { afterEach, expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { AllowMemberList } from '../../components/member_list_switch'
import { HIDE_MEMBERS_LABEL, SITE_OFF_LINE, hideMembersLine } from '../member_list'
import { useStore } from '../store'

const initial = useStore.getInitialState()
const saved = { ...initial }
afterEach(() => void Object.assign(initial, saved))

const draw = (hide: boolean) =>
  renderToStaticMarkup(<AllowMemberList hide={hide} disabled={false} onChange={() => {}} />)

test('the switch says who sees the list, and shows off while the site has lists off', () => {
  Object.assign(initial, { settings: { ...initial.settings, member_lists: true } })
  expect(draw(false)).toContain(HIDE_MEMBERS_LABEL)
  expect(draw(false)).toContain(hideMembersLine(false))
  expect(draw(true)).toContain(hideMembersLine(true))
  Object.assign(initial, { settings: { ...initial.settings, member_lists: false } })
  const off = draw(false)
  expect(off).toContain(SITE_OFF_LINE)
  expect(off).toContain('disabled')
})
