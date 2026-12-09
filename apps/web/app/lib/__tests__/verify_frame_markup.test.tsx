import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { VerifyAlert, VerifyFrame } from '../../components/verify_dialog'

const draw = (onVerify: (() => void) | null) =>
  renderToStaticMarkup(
    <VerifyFrame
      title="Verify contact"
      mark={<i data-mark="" />}
      name={<b>Ann</b>}
      standing="Not verified"
      onClose={() => {}}
      onVerify={onVerify}
    >
      <VerifyAlert>Compare the safety number.</VerifyAlert>
    </VerifyFrame>
  )

test('the frame names who is verified and offers Mark as verified only where it applies', () => {
  const html = draw(() => {})
  expect(html).toContain('Verify contact')
  expect(html).toContain('<b>Ann</b>')
  expect(html).toContain('Not verified')
  expect(html).toContain('role="alert"')
  expect(html).toContain('Mark as verified')
  const done = draw(null)
  expect(done).toContain('>Close<')
  expect(done.includes('Mark as verified')).toBe(false)
})
