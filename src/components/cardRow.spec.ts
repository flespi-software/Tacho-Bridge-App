import { describe, it, expect } from 'vitest'
import { formatAuthDate } from './cardFormatters'
import type { CardEntry } from './cardBoard'
import {
  cardFacts,
  cardIdentity,
  expirySuffix,
  filterLinkable,
  mismatchText,
  removeText,
  rowSub,
  rowTitle,
  statusLabel,
  tileTip,
  unlinkText,
} from './cardRow'

const NOW = Date.UTC(2026, 9, 28, 12, 0, 0)
const DAY_S = 86_400
const nowS = NOW / 1000

function entry(over: Partial<CardEntry> = {}): CardEntry {
  return {
    key: 'k',
    groupId: 'rack:r1',
    slot: 5,
    slotLabel: '005',
    place: 'Rack, slot 005',
    status: 'online',
    iccid: 'AB12',
    number: 'LV10000000000001',
    name: 'Baltic #1',
    card: { name: 'Baltic #1', iccid: 'AB12' },
    rackDown: false,
    ...over,
  }
}

const fact = (e: CardEntry, k: string) => cardFacts(e, NOW).find((f) => f.k === k)

describe('row title and subtitle', () => {
  it('titles a configured card by its trimmed name, or says it has none', () => {
    expect(rowTitle(entry({ name: '  Baltic #1 ' }))).toBe('Baltic #1')
    expect(rowTitle(entry({ name: '' }))).toBe('No name')
    expect(rowTitle(entry({ name: '   ' }))).toBe('No name')
    expect(rowTitle(entry({ status: 'absent', name: '' }))).toBe('No name')
  })

  it('titles an unknown and an unreadable card by what they are, whatever name is set', () => {
    expect(rowTitle(entry({ status: 'unlinked', name: 'stale' }))).toBe('Unknown card')
    expect(rowTitle(entry({ status: 'error', name: 'stale' }))).toBe('Unreadable card')
  })

  it('identifies the card by its number, else by its ICCID', () => {
    expect(rowSub(entry())).toBe('SN: LV10000000000001')
    expect(rowSub(entry({ status: 'unlinked', number: '' }))).toBe('ICCID: AB12')
    expect(rowSub(entry({ status: 'unlinked', number: '', iccid: '' }))).toBe('ICCID: not read')
    expect(rowSub(entry({ status: 'error', number: '', iccid: '' }))).toBe('ICCID: not read')
  })

  it('says an empty reader holds no card, whatever its fields say', () => {
    expect(rowSub(entry({ status: 'empty' }))).toBe('no card inserted')
  })

  it('labels the session states only', () => {
    expect(statusLabel('active')).toBe('Authenticating')
    expect(statusLabel('online')).toBe('Online')
    expect(statusLabel('offline')).toBe('Offline')
    expect(statusLabel('absent')).toBe('Not inserted')
    for (const status of ['unlinked', 'empty', 'error'] as const) {
      expect(statusLabel(status)).toBe('')
    }
  })
})

describe('tileTip', () => {
  it('joins the title, the identity, the place and both status lines', () => {
    const e = entry({ card: { expire: nowS + 5 * DAY_S, last_auth: [nowS - 300, true] } })
    expect(tileTip(e, NOW)).toBe(
      'Baltic #1 · SN: LV10000000000001 · Rack, slot 005 · auth 5 min ago · expires in 5 d',
    )
  })

  it('leaves out the lines that are empty', () => {
    expect(tileTip(entry({ status: 'unlinked', number: '', card: undefined }), NOW)).toBe(
      'Unknown card · ICCID: AB12 · Rack, slot 005 · not in configuration',
    )
    expect(tileTip(entry({ status: 'empty', name: 'ACS', place: 'ACS reader' }), NOW)).toBe(
      'ACS · no card inserted · ACS reader',
    )
  })
})

describe('expirySuffix', () => {
  it('adds nothing without a date or far from it', () => {
    expect(expirySuffix(null)).toBe('')
    expect(expirySuffix(31)).toBe('')
  })

  it('counts the days of the warning window and marks an expired card', () => {
    expect(expirySuffix(30)).toBe(' · in 30 d')
    expect(expirySuffix(0)).toBe(' · in 0 d')
    expect(expirySuffix(-1)).toBe(' · expired')
  })
})

describe('cardFacts', () => {
  it('lists the facts of a card in a fixed order', () => {
    expect(cardFacts(entry(), NOW).map((f) => f.k)).toEqual([
      'Card number',
      'ICCID',
      'Company',
      'Address',
      'Card',
      'Expires',
      'Last auth',
      'Location',
    ])
  })

  it('fills in placeholders for what was never read', () => {
    const facts = Object.fromEntries(cardFacts(entry({ card: {} }), NOW).map((f) => [f.k, f.v]))
    expect(facts).toEqual({
      'Card number': 'LV10000000000001',
      ICCID: 'AB12',
      Company: '— (read on first auth)',
      Address: '—',
      Card: '—',
      Expires: '—',
      'Last auth': 'never',
      Location: 'Rack, slot 005',
    })
    expect(cardFacts(entry({ card: {} }), NOW).every((f) => f.tone === undefined)).toBe(true)
  })

  it('works for a number the configuration does not hold', () => {
    const facts = cardFacts(entry({ card: undefined }), NOW)
    expect(facts.find((f) => f.k === 'Card')?.v).toBe('—')
    expect(facts.find((f) => f.k === 'Last auth')?.v).toBe('never')
  })

  it('shows what the card carries', () => {
    const e = entry({
      card: {
        company_name: 'Baltic Freight SIA',
        company_address: 'Riga',
        card_type: 4,
        structure_version: [0, 0],
      },
    })
    expect(fact(e, 'Company')?.v).toBe('Baltic Freight SIA')
    expect(fact(e, 'Address')?.v).toBe('Riga')
    expect(fact(e, 'Card')?.v).toBe('Gen1 | Company Card')
  })

  it('warns that a card without an ICCID is not linked yet', () => {
    expect(fact(entry({ status: 'absent', iccid: '' }), 'ICCID')).toEqual({
      k: 'ICCID',
      v: 'not linked yet',
      tone: 'warn',
    })
  })

  it('shows a distant expiry as a plain date', () => {
    expect(fact(entry({ card: { expire: nowS + 100 * DAY_S } }), 'Expires')).toEqual({
      k: 'Expires',
      v: '2027-02-05',
    })
  })

  it('marks an expiry inside the warning window and a past one in red', () => {
    expect(fact(entry({ card: { expire: nowS + 10 * DAY_S } }), 'Expires')).toEqual({
      k: 'Expires',
      v: '2026-11-07 · in 10 d',
      tone: 'danger',
    })
    expect(fact(entry({ card: { expire: nowS - DAY_S } }), 'Expires')).toEqual({
      k: 'Expires',
      v: '2026-10-27 · expired',
      tone: 'danger',
    })
  })

  it('reports the last authentication and marks a failed one', () => {
    const at = nowS - 300
    expect(fact(entry({ card: { last_auth: [at, true] } }), 'Last auth')).toEqual({
      k: 'Last auth',
      v: `${formatAuthDate(at)} · success`,
    })
    expect(fact(entry({ card: { last_auth: [at, false] } }), 'Last auth')).toEqual({
      k: 'Last auth',
      v: `${formatAuthDate(at)} · fail`,
      tone: 'danger',
    })
  })

  it('adds the reader of a USB card, falling back to the model for the device', () => {
    const e = entry({ readerModel: 'ACS ACR39U', readerName: 'ACS ACR39U 00 00' })
    expect(fact(e, 'Reader model')?.v).toBe('ACS ACR39U')
    expect(fact(e, 'Reader device')?.v).toBe('ACS ACR39U 00 00')
    expect(fact(entry({ readerModel: 'ACS ACR39U' }), 'Reader device')?.v).toBe('ACS ACR39U')
    expect(fact(entry(), 'Reader model')).toBeUndefined()
  })

  it('explains a slot fault, also one without a reason', () => {
    expect(fact(entry({ fault: 'rack_error' }), 'Problem')).toEqual({
      k: 'Problem',
      v: 'the rack reports the card in this slot in error',
      tone: 'danger',
    })
    expect(fact(entry({ fault: '' }), 'Problem')?.v).toBe('the card in this slot could not be read')
    expect(fact(entry(), 'Problem')).toBeUndefined()
  })

  it('explains a server refusal in red and the wait for the server without alarm', () => {
    const refused = fact(entry({ status: 'offline', unserved: 'not_registered' }), 'Server')
    expect(refused?.tone).toBe('danger')
    expect(refused?.v).toContain('Create a device')
    expect(fact(entry({ status: 'offline', unserved: 'unconfirmed' }), 'Server')).toEqual({
      k: 'Server',
      v: 'The server has not confirmed this card yet.',
    })
    expect(fact(entry(), 'Server')).toBeUndefined()
  })
})

describe('a card reporting another number', () => {
  const wrong = entry({
    card: { name: 'Baltic #1', iccid: 'AB12', number_on_card: 'LV10000000000002' },
  })

  it('lists the number on the card right under the configured one', () => {
    expect(cardFacts(wrong, NOW).slice(0, 2)).toEqual([
      { k: 'Card number', v: 'LV10000000000001' },
      { k: 'Number on the card', v: 'LV10000000000002', tone: 'danger' },
    ])
    expect(fact(entry(), 'Number on the card')).toBeUndefined()
  })

  it('explains the mismatch and the way out', () => {
    expect(mismatchText(wrong)).toBe(
      'This card reports the number LV10000000000002, but it is configured as LV10000000000001, and the server takes it for LV10000000000001. Unlink it, then link it under LV10000000000002.',
    )
    expect(mismatchText(entry())).toBe('')
  })
})

describe('unlinkText', () => {
  it('tells what happens to the card, inserted or not', () => {
    expect(unlinkText(entry({ status: 'absent' }))).toBe(
      'Unlink the physical card from LV10000000000001? The entry keeps its name and can be linked to another card.',
    )
    expect(unlinkText(entry({ status: 'online' }))).toBe(
      'Unlink the physical card from LV10000000000001? Its session will be closed and the card will be listed as unknown.',
    )
  })
})

describe('removeText', () => {
  it('warns about the session only for a card that is inserted', () => {
    expect(removeText(entry({ status: 'absent' }))).toBe(
      'Remove LV10000000000001 from the configuration?',
    )
    for (const status of ['online', 'active', 'offline'] as const) {
      expect(removeText(entry({ status }))).toBe(
        'Remove LV10000000000001 from the configuration? Its session will be closed.',
      )
    }
  })
})

describe('filterLinkable', () => {
  const list = [
    { number: 'A000000000000001', card: { name: 'Alpha', company_name: 'Baltic Freight SIA' } },
    { number: 'B000000000000002', card: { name: 'Beta' } },
    { number: 'C000000000000003', card: {} },
  ]
  const numbers = (search: string | null) => filterLinkable(list, search).map((c) => c.number)

  it('keeps the whole list without a search text', () => {
    expect(filterLinkable(list, '')).toBe(list)
    expect(filterLinkable(list, null)).toBe(list)
    expect(filterLinkable(list, '   ')).toBe(list)
  })

  it('searches the name, the number and the company, in any case', () => {
    expect(numbers('alp')).toEqual(['A000000000000001'])
    expect(numbers(' BETA ')).toEqual(['B000000000000002'])
    expect(numbers('c0000')).toEqual(['C000000000000003'])
    expect(numbers('freight')).toEqual(['A000000000000001'])
    expect(numbers('00000')).toEqual(['A000000000000001', 'B000000000000002', 'C000000000000003'])
    expect(numbers('nord')).toEqual([])
  })
})

describe('cardIdentity', () => {
  it('knows a configured card by its number and an unknown one by its ICCID', () => {
    expect(cardIdentity(entry())).toBe('n:LV10000000000001')
    expect(cardIdentity(entry({ number: '', iccid: 'AB12' }))).toBe('i:AB12')
    expect(cardIdentity(entry({ number: '', iccid: '' }))).toBe('i:')
  })

  it('changes when another card takes the place of the row', () => {
    const before = cardIdentity(entry({ number: '', iccid: 'AB12' }))
    expect(cardIdentity(entry({ number: '', iccid: 'CD34' }))).not.toBe(before)
    expect(cardIdentity(entry({ number: 'LV10000000000001', iccid: 'AB12' }))).not.toBe(before)
  })
})
