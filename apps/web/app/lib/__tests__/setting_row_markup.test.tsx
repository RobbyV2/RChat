import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { SettingNotes, SettingRow } from '../../components/settings_fields'
import { RadioRow } from '../../components/controls'
import { FieldError } from '../../components/ui'

const insets = (html: string) => html.match(/px-\(--space-md\) py-\(--space-sm\)/g)?.length ?? 0

test('a setting row sets its title, control and notes in like a switch row, a step apart', () => {
  const html = renderToStaticMarkup(
    <SettingRow
      title="Temporary passwords"
      line="What people do after they sign in"
      control={<button type="button">Change required</button>}
      notes={<p>They choose their own password</p>}
    />
  )
  expect(insets(html)).toBe(1)
  expect(html).toContain('gap-(--space-sm)')
  const order = ['Temporary passwords', 'What people do', 'Change required', 'They choose']
  const at = order.map(t => html.indexOf(t))
  expect(at.every(i => i >= 0)).toBe(true)
  expect([...at].sort((a, b) => a - b)).toEqual(at)
})

test('radio rows sit at their own inset under the title, the notes after them', () => {
  const html = renderToStaticMarkup(
    <SettingRow
      title="Session addresses"
      rows={
        <>
          <RadioRow name="a" checked onChange={() => {}} label="Full address" />
          <RadioRow name="a" checked={false} onChange={() => {}} label="Off" />
        </>
      }
      notes={<p>Note</p>}
    />
  )
  expect(insets(html)).toBe(4)
  expect(html.indexOf('Off')).toBeLessThan(html.indexOf('Note'))
})

test('a setting in the notes of another adds no inset of its own', () => {
  const nested = renderToStaticMarkup(
    <SettingNotes>
      <SettingRow title="Input sensitivity" control={<span>chips</span>} />
    </SettingNotes>
  )
  expect(insets(nested)).toBe(1)
})

test('an empty error slot collapses on its own and inside a setting', () => {
  const slot = (
    <SettingNotes>
      <FieldError message={null} />
    </SettingNotes>
  )
  for (const content of [slot, <SettingRow key="style" title="Style" notes={slot} />]) {
    expect(renderToStaticMarkup(content)).toMatch(/<div class="[^"]*empty:hidden[^"]*"><\/div>/)
  }
})

test('the title is the wrapping label itself when an action sits beside a field', () => {
  const html = renderToStaticMarkup(
    <SettingRow
      title="Reminder time"
      line="In your time zone"
      end={<span>Reset</span>}
      htmlFor="reminder"
      control={<input id="reminder" />}
    />
  )
  const label = /<label [^>]*for="reminder"[^>]*>.*?<\/label>/.exec(html)?.[0] ?? ''
  expect(label).toContain('basis-40')
  expect(label).toContain('wrap-anywhere')
  expect(label).toContain('Reminder time')
  expect(label).toContain('In your time zone')
  expect(label).not.toContain('Reset')
})
