import { describe, expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { TicketControls } from '../../components/tickets/bar'
import { personCalled } from '../names'
import { constant } from '../place/live'
import { ticketNumber, type TicketHere, type TicketsAt } from '../place/tickets'

const never = (): Promise<never> => new Promise(() => {})

const at = (claims: boolean): TicketsAt => ({
  side: claims ? 'hosted' : 'p2p',
  list: never,
  here: never,
  claim: claims ? never : null,
  close: never,
  reopen: never,
  add: never,
  remove: never,
  open: () => {},
  changed: constant(0),
})

const here = (o: Partial<TicketHere> & { status?: 'open' | 'closed' } = {}): TicketHere => ({
  ticket: {
    channel: '9',
    number: 42,
    opener: personCalled('carol', 'carol'),
    status: o.status ?? 'open',
    claimedBy: null,
    openedAt: 0,
    closeReason: null,
  },
  close: o.close ?? false,
  staff: o.staff ?? false,
})

const draw = (a: TicketsAt, h: TicketHere) =>
  renderToStaticMarkup(<TicketControls at={a} here={h} refresh={() => {}} />)

const buttons = (html: string) =>
  [...html.matchAll(/<button[^>]*>([^<]+)<\/button>/g)].map(m => m[1])

describe('ticket controls', () => {
  test('the number reads as the channel names it', () => {
    expect(ticketNumber(42)).toBe('0042')
    expect(ticketNumber(12345)).toBe('12345')
  })

  test('staff claim, add, remove and close an open ticket; the opener only closes', () => {
    const staff = draw(at(true), here({ staff: true, close: true }))
    expect(staff).toContain('Ticket 0042')
    expect(staff).toContain('streamer')
    expect(buttons(staff)).toEqual(['Claim', 'Add someone', 'Remove someone', 'Close'])
    expect(staff).toContain('aria-label="Ticket actions"')
    expect(buttons(draw(at(true), here({ close: true })))).toEqual(['Close'])
    expect(draw(at(true), here())).not.toContain('Ticket actions')
  })

  test('nobody claims where the place has no claims, and staff reopen a closed one', () => {
    expect(buttons(draw(at(false), here({ staff: true, close: true })))).toEqual([
      'Add someone',
      'Remove someone',
      'Close',
    ])
    const closed = draw(at(true), here({ staff: true, close: true, status: 'closed' }))
    expect(closed).toContain('Closed ticket 0042')
    expect(buttons(closed)).toEqual(['Reopen'])
  })
})
