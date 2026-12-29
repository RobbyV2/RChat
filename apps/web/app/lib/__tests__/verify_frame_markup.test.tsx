import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { VerifyAlert, VerifyFrame, VerifyPanels } from '../../components/verify_dialog'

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

test('narrow verification panels reflow the safety number without splitting or reordering the groups', () => {
  const groups = Array.from({ length: 12 }, (_, i) => String(i).padStart(5, '0'))
  const drawNumber = (hidden: boolean) =>
    renderToStaticMarkup(
      <VerifyPanels
        modes={['number']}
        mode="number"
        onMode={() => {}}
        groups={groups}
        numberNote="Compare in person."
        showNote=""
        code={null}
        pastePlaceholder=""
        onScan={() => {}}
        hidden={hidden}
        result={null}
      />
    )
  const html = drawNumber(false)
  expect(html).toMatch(/data-safety-number[^]*?@container[^]*?grid-cols-2[^>]*@3xs:grid-cols-4/)
  expect([...html.matchAll(/<span>(\d{5})<\/span>/g)].map(m => m[1])).toEqual(groups)
  expect(drawNumber(true)).not.toContain('data-safety-number')
})
