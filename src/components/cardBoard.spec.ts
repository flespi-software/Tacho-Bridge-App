import { describe, it, expect } from 'vitest'
import {
  buildGroups,
  readerModelName,
  readerGroupId,
  needsAttention,
  mismatchedNumber,
  matchesSearch,
  matchesStatus,
  authLine,
  expiryLine,
  formatAgo,
  summarize,
  linkableCards,
  newCardNumberError,
  newCardNumberHint,
  tileLine,
  viewSlot,
  nextViewSlot,
  VIEW_SWITCH_BAND,
  parseViewPrefs,
  parseOpenGroups,
  isGroupOpen,
  WIDE_WINDOW_AT,
  SORTERS,
  slotMapCells,
  slotsLine,
  faultDetail,
  unservedShort,
  unservedDetail,
  daysToExpiry,
  type CardEntry,
} from './cardBoard'
import type { RackState, Reader, SmartCard } from './models'

const NOW = Date.UTC(2026, 9, 28, 12, 0, 0)
const DAY_S = 86_400
const nowS = NOW / 1000

function reader(over: Partial<Reader> = {}): Reader {
  return { name: 'ACS ACR39U', status: 'PRESENT', iccid: '', card_number: '', ...over }
}

function rack(over: Partial<RackState> = {}): RackState {
  return {
    id: 'r1',
    connected: true,
    name: 'Rack',
    serial: 'LSL-1',
    cards: [],
    scan_complete: false,
    ...over,
  }
}

describe('buildGroups', () => {
  it('always lists the readers group, then racks, then not-inserted cards', () => {
    const cards: Record<string, SmartCard> = { AAAA000000000001: { name: 'Spare', iccid: '' } }
    const groups = buildGroups([], [rack()], cards)
    expect(groups.map((g) => g.id)).toEqual(['readers', 'rack:r1', 'none'])
    expect(groups[0]?.subtitle).toBe('no readers connected')
  })

  it('omits the not-inserted group when every configured card is inserted', () => {
    const cards: Record<string, SmartCard> = { AAAA000000000001: { name: 'A', iccid: '01' } }
    const groups = buildGroups(
      [reader({ iccid: '01', card_number: 'AAAA000000000001' })],
      [],
      cards,
    )
    expect(groups.map((g) => g.id)).toEqual([readerGroupId('ACS ACR39U')])
  })

  it('maps reader states to row statuses', () => {
    const cards: Record<string, SmartCard> = { AAAA000000000001: { name: 'A', iccid: '01' } }
    const rows = buildGroups(
      [
        reader({ name: 'empty', status: 'EMPTY' }),
        reader({ name: 'unknown', iccid: 'FF' }),
        reader({ name: 'unreadable' }),
        reader({ name: 'offline', iccid: '01', card_number: 'AAAA000000000001' }),
        reader({ name: 'online', iccid: '01', card_number: 'AAAA000000000001', online: true }),
        reader({
          name: 'active',
          iccid: '01',
          card_number: 'AAAA000000000001',
          online: true,
          authentication: true,
        }),
      ],
      [],
      cards,
    )
      .filter((g) => g.kind === 'reader')
      .flatMap((g) => g.entries)
      .sort((a, b) => a.slot - b.slot)
    expect(rows.map((e) => e.status)).toEqual([
      'empty',
      'unlinked',
      'unlinked',
      'offline',
      'online',
      'active',
    ])
    expect(rows[3]?.name).toBe('A')
    expect(rows[1]?.iccid).toBe('FF')
  })

  it('treats a stale authentication flag without a session as offline', () => {
    const rows = buildGroups(
      [reader({ iccid: '01', card_number: 'N', online: false, authentication: true })],
      [],
      {},
    )[0]!.entries
    expect(rows[0]?.status).toBe('offline')
  })

  it('groups matching reader models while retaining physical reader identities and statuses', () => {
    const inputs = [
      reader({ name: 'ACS ACR39U ICC Reader 00 00', iccid: '01', card_number: 'A', online: true }),
      reader({ name: 'Alcor Micro AU9540 00 00', iccid: '02' }),
      reader({ name: 'ACS ACR39U ICC Reader 01 00', status: 'EMPTY' }),
    ]
    const groups = buildGroups(inputs, [], { A: { name: 'Card A', iccid: '01' } })
    const acs = groups.find((g) => g.id === readerGroupId('ACS ACR39U ICC Reader'))!
    expect(acs.entries.map((e) => e.slotLabel)).toEqual(['R1', 'R3'])
    expect(acs.title).toBe('USB Readers')
    expect(acs.subtitle).toBe('2 readers · 1 with a card')
    expect(acs.entries[0]?.readerModel).toBe('ACS ACR39U ICC Reader')
    expect(acs.entries[0]?.readerName).toBe(inputs[0]!.name)
    expect(acs.entries[0]?.status).toBe('online')
    expect(acs.entries[1]?.status).toBe('empty')
    const alcor = groups.find((g) => g.id === readerGroupId('Alcor Micro AU9540'))!
    expect(alcor.title).toBe('USB Readers')
    expect(alcor.entries[0]?.status).toBe('unlinked')
    expect(matchesSearch(acs.entries[0]!, 'acr39u')).toBe(true)
    expect(matchesSearch(acs.entries[0]!, '00 00')).toBe(true)
    const afterRemoval = buildGroups(inputs.slice(0, 2), [], { A: { iccid: '01' } })
    expect(afterRemoval.find((g) => g.id === acs.id)?.entries[0]?.key).toBe(acs.entries[0]?.key)
  })

  it('sorts rack slots and marks the cards of a disconnected rack offline', () => {
    const cards: Record<string, SmartCard> = { N1: { name: 'Config name', iccid: '01' } }
    const g = buildGroups(
      [],
      [
        rack({
          connected: false,
          cards: [
            { slot: 7, iccid: 'FF', card_number: null },
            { slot: 2, iccid: '01', card_number: 'N1', name: 'Rack name', online: true },
          ],
        }),
      ],
      cards,
    )[1]!
    expect(g.down).toBe(true)
    expect(g.subtitle).toBe('SN LSL-1 · disconnected')
    expect(g.entries.map((e) => [e.slotLabel, e.status, e.rackDown])).toEqual([
      ['002', 'offline', true],
      ['007', 'unlinked', true],
    ])
    // The live config name wins over the rack snapshot.
    expect(g.entries[0]?.name).toBe('Config name')
    expect(g.entries[0]?.place).toBe('Rack, slot 002')
  })

  it('makes duplicate rack names distinguishable in the location label', () => {
    const groups = buildGroups(
      [],
      [
        rack({ id: 'a', serial: 'S1' }),
        rack({ id: 'b', serial: 'S2' }),
        rack({ id: 'c', name: 'Other' }),
      ],
      {},
    )
    expect(groups.slice(1).map((g) => g.label)).toEqual(['Rack · S1', 'Rack · S2', 'Other'])
  })

  it('lists a configured card as not inserted unless a reader or rack holds it', () => {
    const cards: Record<string, SmartCard> = {
      INREADER00000001: { name: 'r' },
      INRACK0000000001: { name: 'k' },
      ZZZ0000000000001: { name: 'b' },
      YYY0000000000001: { name: 'a' },
    }
    const groups = buildGroups(
      [reader({ iccid: '01', card_number: 'INREADER00000001' })],
      [rack({ cards: [{ slot: 1, iccid: '02', card_number: 'INRACK0000000001' }] })],
      cards,
    )
    const none = groups.find((g) => g.id === 'none')!
    // Sorted by name for the default (slot) order.
    expect(none.entries.map((e) => e.number)).toEqual(['YYY0000000000001', 'ZZZ0000000000001'])
    expect(none.entries.every((e) => e.status === 'absent')).toBe(true)
  })

  it('keeps an inserted card whose number the configuration does not hold', () => {
    const groups = buildGroups(
      [reader({ iccid: '01', card_number: 'GONE000000000001', online: true })],
      [],
      {},
    )
    expect(groups.map((g) => g.kind)).toEqual(['reader'])
    const row = groups[0]!.entries[0]!
    expect(row.status).toBe('online')
    expect(row.number).toBe('GONE000000000001')
    expect(row.name).toBe('')
    expect(row.card).toBeUndefined()
  })

  it('shows a number held by a reader and a rack in both places, never as not inserted', () => {
    const cards: Record<string, SmartCard> = { AAAA000000000001: { name: 'A', iccid: '01' } }
    const groups = buildGroups(
      [reader({ iccid: '01', card_number: 'AAAA000000000001' })],
      [rack({ cards: [{ slot: 3, iccid: '01', card_number: 'AAAA000000000001' }] })],
      cards,
    )
    expect(groups.map((g) => g.kind)).toEqual(['reader', 'rack'])
    expect(groups.flatMap((g) => g.entries).map((e) => e.number)).toEqual([
      'AAAA000000000001',
      'AAAA000000000001',
    ])
    expect(new Set(groups.flatMap((g) => g.entries).map((e) => e.key)).size).toBe(2)
  })

  it('labels duplicate rack names without a serial by the rack id', () => {
    const groups = buildGroups(
      [],
      [rack({ id: 'a', serial: null }), rack({ id: 'b', serial: '' })],
      {},
    )
    expect(groups.slice(1).map((g) => g.label)).toEqual(['Rack · a', 'Rack · b'])
    expect(groups.slice(1).map((g) => g.subtitle)).toEqual(['connected', 'connected'])
  })

  it('leaves the server problem of a card unexplained while its rack is disconnected', () => {
    const row = buildGroups(
      [],
      [
        rack({
          connected: false,
          cards: [
            {
              slot: 1,
              iccid: '01',
              card_number: 'AAAA000000000001',
              online: true,
              problem: 'not_registered',
            },
          ],
        }),
      ],
      { AAAA000000000001: { name: 'A', iccid: '01' } },
    )[1]!.entries[0]!
    expect(row.status).toBe('offline')
    expect(row.unserved).toBeUndefined()
    expect(authLine(row, NOW)).toEqual({ text: 'rack disconnected', tone: 'danger' })
    expect(needsAttention(row, NOW)).toBe(false)
  })

  it('ignores the server problem of a reader card without a session', () => {
    const row = buildGroups(
      [
        reader({
          iccid: '01',
          card_number: 'AAAA000000000001',
          online: false,
          problem: 'not_registered',
        }),
      ],
      [],
      { AAAA000000000001: { name: 'A', iccid: '01' } },
    )[0]!.entries[0]!
    expect(row.status).toBe('offline')
    expect(row.unserved).toBeUndefined()
    expect(authLine(row, NOW).text).toBe('no auth yet')
  })
})

describe('readerModelName', () => {
  it('removes common instance suffixes without removing numeric model versions', () => {
    expect(readerModelName('Alcor Micro AU9540 01 00')).toBe('Alcor Micro AU9540')
    expect(readerModelName('ACS ACR39U ICC Reader 2')).toBe('ACS ACR39U ICC Reader')
    expect(readerModelName('OMNIKEY CardMan 3121')).toBe('OMNIKEY CardMan 3121')
    expect(readerModelName('Identiv SCR3310 v2.0')).toBe('Identiv SCR3310 v2.0')
    expect(readerModelName('Generic USB2.0-CRW')).toBe('Generic USB2.0-CRW')
    expect(readerModelName('')).toBe('Unknown reader')
  })
})

function entry(over: Partial<CardEntry> = {}): CardEntry {
  return {
    key: 'k',
    groupId: 'readers',
    slot: 1,
    slotLabel: 'R1',
    place: 'X reader',
    status: 'online',
    iccid: 'AB12',
    number: 'LV10000000000001',
    name: 'Baltic #1',
    card: { name: 'Baltic #1', iccid: 'AB12', company_name: 'Baltic Freight SIA' },
    rackDown: false,
    ...over,
  }
}

describe('mismatchedNumber', () => {
  const withNumber = (number_on_card: string | null) =>
    entry({ card: { name: 'Baltic #1', iccid: 'AB12', number_on_card } })

  it('is the number the card reports when it differs from the configured one', () => {
    expect(mismatchedNumber(withNumber('LV10000000000002'))).toBe('LV10000000000002')
  })

  it('is nothing while the numbers agree or the card was never read', () => {
    expect(mismatchedNumber(withNumber('LV10000000000001'))).toBeUndefined()
    expect(mismatchedNumber(withNumber('lv10000000000001'))).toBeUndefined()
    expect(mismatchedNumber(withNumber(null))).toBeUndefined()
    expect(mismatchedNumber(entry())).toBeUndefined()
    expect(
      mismatchedNumber(entry({ status: 'unlinked', number: '', card: undefined })),
    ).toBeUndefined()
  })

  it('puts the card among those needing attention and names the problem in its row', () => {
    const wrong = withNumber('LV10000000000002')
    expect(needsAttention(wrong, NOW)).toBe(true)
    expect(authLine(wrong, NOW)).toEqual({ text: 'wrong card number', tone: 'danger' })
    // also for a card that is not inserted: the entry is wrong either way
    expect(needsAttention({ ...wrong, status: 'absent' }, NOW)).toBe(true)
    expect(needsAttention(withNumber('LV10000000000001'), NOW)).toBe(false)
  })
})

describe('needsAttention', () => {
  it('flags expired, soon-expiring and failed-auth cards', () => {
    expect(needsAttention(entry({ card: { expire: nowS - DAY_S } }), NOW)).toBe(true)
    expect(needsAttention(entry({ card: { expire: nowS + 10 * DAY_S } }), NOW)).toBe(true)
    expect(needsAttention(entry({ card: { last_auth: [nowS, false] } }), NOW)).toBe(true)
    expect(
      needsAttention(entry({ card: { expire: nowS + 90 * DAY_S, last_auth: [nowS, true] } }), NOW),
    ).toBe(false)
  })

  it('never flags unknown cards or empty readers', () => {
    expect(needsAttention(entry({ status: 'unlinked', card: { expire: 1 } }), NOW)).toBe(false)
    expect(needsAttention(entry({ status: 'empty', card: { expire: 1 } }), NOW)).toBe(false)
  })

  it('flags an expiry up to 30 whole days ahead, not 31', () => {
    const at = (days: number, extraS = 0) =>
      needsAttention(entry({ card: { expire: nowS + days * DAY_S + extraS } }), NOW)
    expect(at(30)).toBe(true)
    expect(at(30, DAY_S - 1)).toBe(true)
    expect(at(31)).toBe(false)
  })

  it('flags a slot fault even on an unknown card', () => {
    expect(needsAttention(entry({ status: 'unlinked', card: undefined, fault: '' }), NOW)).toBe(
      true,
    )
    expect(
      needsAttention(entry({ status: 'error', card: undefined, fault: 'no_reply' }), NOW),
    ).toBe(true)
  })

  it('flags a reader card the server refuses, not one it has yet to confirm', () => {
    const row = (problem: string) =>
      buildGroups(
        [reader({ iccid: '01', card_number: 'AAAA000000000001', online: true, problem })],
        [],
        { AAAA000000000001: { name: 'A', iccid: '01' } },
      )[0]!.entries[0]!
    expect(needsAttention(row('wrong_device_type'), NOW)).toBe(true)
    expect(needsAttention(row('unconfirmed'), NOW)).toBe(false)
  })
})

describe('daysToExpiry', () => {
  it('counts whole days, negative once expired', () => {
    const days = (expire: number) => daysToExpiry(entry({ card: { expire } }), NOW)
    expect(days(nowS)).toBe(0)
    expect(days(nowS + DAY_S - 1)).toBe(0)
    expect(days(nowS + DAY_S)).toBe(1)
    expect(days(nowS - 1)).toBe(-1)
    expect(days(nowS - DAY_S - 1)).toBe(-2)
  })

  it('is null without an expiry date', () => {
    expect(daysToExpiry(entry({ card: { expire: 0 } }), NOW)).toBeNull()
    expect(daysToExpiry(entry({ card: { expire: null } }), NOW)).toBeNull()
    expect(daysToExpiry(entry({ card: {} }), NOW)).toBeNull()
    expect(daysToExpiry(entry({ card: undefined }), NOW)).toBeNull()
  })
})

describe('fault and server problem texts', () => {
  it('explains every slot fault reason, and an unknown one in general terms', () => {
    expect(faultDetail('rack_error')).toBe('the rack reports the card in this slot in error')
    expect(faultDetail('unexpected_reply')).toBe(
      'the reader of the slot answered with an unexpected reply',
    )
    expect(faultDetail('no_reply')).toBe('the reader of the slot did not answer')
    expect(faultDetail('serial_queue_timeout')).toBe(faultDetail('no_reply'))
    expect(faultDetail('truncated')).toBe('the reply of the reader was cut off')
    expect(faultDetail('')).toBe('the card in this slot could not be read')
    expect(faultDetail('something_new')).toBe(faultDetail(''))
  })

  it('names the server problem shortly, and an unknown one in general terms', () => {
    expect(unservedShort('unconfirmed')).toBe('waiting for the server')
    expect(unservedShort('not_registered')).toBe('not created on the server')
    expect(unservedShort('wrong_device_type')).toBe('wrong device type on the server')
    expect(unservedShort('something_new')).toBe('not served by the server')
  })

  it('tells what to do about each server problem', () => {
    expect(unservedDetail('unconfirmed')).toBe('The server has not confirmed this card yet.')
    expect(unservedDetail('not_registered')).toContain('Create a device')
    expect(unservedDetail('wrong_device_type')).toContain('another device type')
    for (const reason of ['not_registered', 'wrong_device_type']) {
      expect(unservedDetail(reason)).toContain("'Tacho Bridge Card'")
      expect(unservedDetail(reason)).toContain('asks the server again')
    }
    expect(unservedDetail('something_new')).toBe(
      'The server does not serve this card. Check its device on the server.',
    )
  })
})

describe('filters', () => {
  it('matches search over name, number, ICCID, company and place', () => {
    const e = entry()
    for (const q of ['baltic #1', 'lv1000', 'ab12', 'freight sia', 'x reader']) {
      expect(matchesSearch(e, q)).toBe(true)
    }
    expect(matchesSearch(e, 'nord')).toBe(false)
    expect(matchesSearch(entry({ status: 'empty' }), 'x')).toBe(false)
    expect(matchesSearch(entry({ status: 'empty' }), '')).toBe(true)
  })

  it('keeps empty readers only in the unfiltered view', () => {
    expect(matchesStatus(entry({ status: 'empty' }), 'all', NOW)).toBe(true)
    expect(matchesStatus(entry({ status: 'empty' }), 'offline', NOW)).toBe(false)
    expect(matchesStatus(entry({ status: 'absent' }), 'offline', NOW)).toBe(false)
    expect(matchesStatus(entry({ status: 'unlinked' }), 'unlinked', NOW)).toBe(true)
  })

  it('counts an authenticating card as online', () => {
    expect(matchesStatus(entry({ status: 'active' }), 'online', NOW)).toBe(true)
    expect(matchesStatus(entry({ status: 'active' }), 'active', NOW)).toBe(true)
    expect(matchesStatus(entry({ status: 'online' }), 'active', NOW)).toBe(false)
    expect(matchesStatus(entry({ status: 'offline' }), 'online', NOW)).toBe(false)
  })

  it('keeps only the cards that need attention in the attention view', () => {
    expect(matchesStatus(entry(), 'attention', NOW)).toBe(false)
    expect(matchesStatus(entry({ card: { expire: nowS + DAY_S } }), 'attention', NOW)).toBe(true)
    expect(matchesStatus(entry({ card: { last_auth: [nowS, false] } }), 'attention', NOW)).toBe(
      true,
    )
    // An empty reader is in no filtered view, whatever its stale fields say.
    expect(
      matchesStatus(entry({ status: 'empty', card: { expire: 1 }, fault: '' }), 'attention', NOW),
    ).toBe(false)
  })
})

describe('SORTERS', () => {
  it('puts rows without the sort value last, in slot order', () => {
    const a = entry({ slot: 1, card: { expire: null } })
    const b = entry({ slot: 2, card: { expire: nowS } })
    const c = entry({ slot: 3, card: { expire: null } })
    expect([c, a, b].sort(SORTERS.exp).map((e) => e.slot)).toEqual([2, 1, 3])
  })

  it('sorts the most recent authentication first', () => {
    const a = entry({ slot: 1, card: { last_auth: [100, true] } })
    const b = entry({ slot: 2, card: { last_auth: [200, true] } })
    const c = entry({ slot: 3, card: {} })
    expect([a, c, b].sort(SORTERS.auth).map((e) => e.slot)).toEqual([2, 1, 3])
  })

  it('sorts unknown cards after named ones', () => {
    const a = entry({ slot: 1, name: '', number: '' })
    const b = entry({ slot: 2, name: 'b' })
    const c = entry({ slot: 3, name: '', number: 'A000000000000001' })
    expect([a, b, c].sort(SORTERS.name).map((e) => e.slot)).toEqual([3, 2, 1])
  })

  it('sorts by slot number, not by slot label', () => {
    const rows = [entry({ slot: 10 }), entry({ slot: 2 }), entry({ slot: 1 })]
    expect(rows.sort(SORTERS.slot).map((e) => e.slot)).toEqual([1, 2, 10])
  })

  it('sorts by name, falling back to the number of an unnamed card', () => {
    const a = entry({ slot: 1, name: 'Zeta' })
    const b = entry({ slot: 2, name: '', number: 'M000000000000001' })
    const c = entry({ slot: 3, name: 'Alpha' })
    expect([a, b, c].sort(SORTERS.name).map((e) => e.slot)).toEqual([3, 2, 1])
  })

  it('leaves equal names in the order they came in', () => {
    const a = entry({ slot: 5, name: 'Same' })
    const b = entry({ slot: 2, name: 'Same' })
    expect(SORTERS.name(a, b)).toBe(0)
    expect([a, b].sort(SORTERS.name).map((e) => e.slot)).toEqual([5, 2])
  })

  it('orders rows without any title by slot', () => {
    const a = entry({ slot: 4, name: '', number: '' })
    const b = entry({ slot: 2, name: '', number: '' })
    expect([a, b].sort(SORTERS.name).map((e) => e.slot)).toEqual([2, 4])
  })

  it('breaks expiry and authentication ties by slot', () => {
    const a = entry({ slot: 3, card: { expire: nowS, last_auth: [100, true] } })
    const b = entry({ slot: 1, card: { expire: nowS, last_auth: [100, false] } })
    expect([a, b].sort(SORTERS.exp).map((e) => e.slot)).toEqual([1, 3])
    expect([a, b].sort(SORTERS.auth).map((e) => e.slot)).toEqual([1, 3])
  })
})

describe('row lines', () => {
  it('formats relative time', () => {
    expect(formatAgo(nowS - 10, NOW)).toBe('just now')
    expect(formatAgo(nowS - 5 * 60, NOW)).toBe('5 min ago')
    expect(formatAgo(nowS - 3 * 3600, NOW)).toBe('3 h ago')
    expect(formatAgo(nowS - 2 * DAY_S, NOW)).toBe('2 d ago')
  })

  it('switches the unit of relative time at whole minutes, hours and days', () => {
    const ago = (minutes: number, extraS = 0) => formatAgo(nowS - minutes * 60 - extraS, NOW)
    expect(ago(0, 59)).toBe('just now')
    expect(ago(1)).toBe('1 min ago')
    expect(ago(59, 59)).toBe('59 min ago')
    expect(ago(60)).toBe('1 h ago')
    expect(ago(1439, 59)).toBe('23 h ago')
    expect(ago(1440)).toBe('1 d ago')
  })

  it('shows a timestamp from the future as just now', () => {
    expect(formatAgo(nowS + 3600, NOW)).toBe('just now')
  })

  it('describes the session and the last authentication', () => {
    const ok: [number, boolean] = [nowS - 300, true]
    const bad: [number, boolean] = [nowS - 300, false]
    expect(authLine(entry({ status: 'active' }), NOW)).toEqual({
      text: 'authenticating…',
      tone: 'active',
    })
    expect(authLine(entry({ rackDown: true, status: 'offline' }), NOW).text).toBe(
      'rack disconnected',
    )
    expect(authLine(entry({ status: 'unlinked' }), NOW).text).toBe('not in configuration')
    expect(authLine(entry({ card: {} }), NOW).text).toBe('no auth yet')
    expect(authLine(entry({ status: 'offline', card: { last_auth: ok } }), NOW).text).toBe(
      'no session',
    )
    expect(authLine(entry({ card: { last_auth: ok } }), NOW)).toEqual({
      text: 'auth 5 min ago',
      tone: 'muted',
    })
    expect(authLine(entry({ card: { last_auth: bad } }), NOW)).toEqual({
      text: 'auth failed · 5 min ago',
      tone: 'danger',
    })
    expect(authLine(entry({ status: 'absent', card: { last_auth: ok } }), NOW).text).toBe(
      'last auth 5 min ago',
    )
  })

  it('keeps the failed last authentication of a card that is not inserted', () => {
    const bad: [number, boolean] = [nowS - 300, false]
    expect(authLine(entry({ status: 'absent', card: { last_auth: bad } }), NOW)).toEqual({
      text: 'last auth 5 min ago',
      tone: 'danger',
    })
  })

  it('reports a card that never authenticated before its missing session', () => {
    expect(authLine(entry({ status: 'offline', card: {} }), NOW)).toEqual({
      text: 'no auth yet',
      tone: 'muted',
    })
    expect(authLine(entry({ status: 'offline', card: undefined }), NOW).text).toBe('no auth yet')
  })

  it('puts a disconnected rack above everything but an empty reader', () => {
    const down = { text: 'rack disconnected', tone: 'danger' }
    expect(authLine(entry({ rackDown: true, status: 'active' }), NOW)).toEqual(down)
    expect(authLine(entry({ rackDown: true, fault: 'rack_error' }), NOW)).toEqual(down)
    expect(authLine(entry({ rackDown: true, status: 'unlinked' }), NOW)).toEqual(down)
    expect(authLine(entry({ rackDown: true, status: 'empty' }), NOW)).toEqual({
      text: '',
      tone: 'muted',
    })
  })

  it('shows a running authentication above a slot fault', () => {
    expect(authLine(entry({ status: 'active', fault: 'rack_error' }), NOW).text).toBe(
      'authenticating…',
    )
  })

  it('describes the expiry', () => {
    expect(expiryLine(entry({ card: { expire: nowS - DAY_S } }), NOW)).toEqual({
      text: 'expired 2026-10-27',
      tone: 'danger',
    })
    expect(expiryLine(entry({ card: { expire: nowS + 10 * DAY_S } }), NOW)).toEqual({
      text: 'expires in 10 d',
      tone: 'warn',
    })
    expect(expiryLine(entry({ card: { expire: nowS + 100 * DAY_S } }), NOW).tone).toBe('muted')
    expect(expiryLine(entry({ card: {} }), NOW).text).toBe('')
  })

  it('hides the expiry of an unknown card and of a slot in error', () => {
    const card = { expire: nowS - DAY_S }
    expect(expiryLine(entry({ status: 'unlinked', card }), NOW)).toEqual({
      text: '',
      tone: 'muted',
    })
    expect(expiryLine(entry({ status: 'error', card }), NOW)).toEqual({ text: '', tone: 'muted' })
  })

  it('warns on the last day and through the thirtieth, then shows the date', () => {
    expect(expiryLine(entry({ card: { expire: nowS + 3600 } }), NOW)).toEqual({
      text: 'expires in 0 d',
      tone: 'warn',
    })
    expect(expiryLine(entry({ card: { expire: nowS + 30 * DAY_S } }), NOW)).toEqual({
      text: 'expires in 30 d',
      tone: 'warn',
    })
    expect(expiryLine(entry({ card: { expire: nowS + 31 * DAY_S } }), NOW)).toEqual({
      text: 'exp 2026-11-28',
      tone: 'muted',
    })
    expect(expiryLine(entry({ card: { expire: nowS - 1 } }), NOW)).toEqual({
      text: 'expired 2026-10-28',
      tone: 'danger',
    })
  })
})

describe('summarize', () => {
  it('counts statuses and attention, skipping empty readers', () => {
    const s = summarize(
      {
        id: 'readers',
        kind: 'reader',
        title: '',
        label: '',
        subtitle: '',
        down: false,
        entries: [
          entry({ status: 'online' }),
          entry({ status: 'unlinked' }),
          entry({ status: 'empty' }),
          entry({ status: 'offline', card: { last_auth: [nowS, false] } }),
        ],
      },
      NOW,
    )
    expect(s.total).toBe(3)
    expect(s.counts).toEqual({ active: 0, online: 1, offline: 1, unlinked: 1, absent: 0, error: 0 })
    expect(s.attention).toBe(1)
  })
})

describe('card config helpers', () => {
  it('offers only cards without an ICCID for linking', () => {
    const list = linkableCards({
      B000000000000001: { name: 'b', iccid: '' },
      A000000000000001: { name: 'a' },
      C000000000000001: { name: 'c', iccid: '01' },
    })
    expect(list.map((x) => x.number)).toEqual(['A000000000000001', 'B000000000000001'])
  })

  it('validates a new card number', () => {
    const cards = { A000000000000001: {} }
    expect(newCardNumberError('A000000000000002', cards)).toBe('')
    expect(newCardNumberError('A000000000000001', cards)).toBe('Card number already exists')
    expect(newCardNumberError('a000000000000002', cards)).not.toBe('')
    expect(newCardNumberError('A00000000000000', cards)).not.toBe('')
    expect(newCardNumberError('CONSTRUCTOR00000', cards)).toBe('')
  })

  it('hints at a new card number until it is typed, then confirms a valid one', () => {
    expect(newCardNumberHint('', 'Card number must be 16 characters', 'Printed on the card')).toBe(
      'Printed on the card',
    )
    expect(newCardNumberHint('A00', 'Card number must be 16 characters', 'Printed')).toBe('')
    expect(newCardNumberHint('A000000000000002', '', 'Printed')).toBe('Looks good')
  })
})

describe('tileLine', () => {
  it('shows an urgent expiry instead of the session line', () => {
    const e = entry({ card: { expire: nowS + 5 * DAY_S, last_auth: [nowS - 300, true] } })
    expect(tileLine(e, NOW)).toEqual({ text: 'expires in 5 d', tone: 'warn' })
  })

  it('does not hide a failed auth or a disconnected rack behind an upcoming expiry', () => {
    const soon = nowS + 5 * DAY_S
    expect(
      tileLine(entry({ card: { expire: soon, last_auth: [nowS - 300, false] } }), NOW),
    ).toEqual({ text: 'auth failed · 5 min ago', tone: 'danger' })
    expect(
      tileLine(entry({ status: 'offline', rackDown: true, card: { expire: soon } }), NOW).text,
    ).toBe('rack disconnected')
    // An expired card explains the failed auth, so the expiry is shown.
    expect(
      tileLine(entry({ card: { expire: nowS - DAY_S, last_auth: [nowS - 300, false] } }), NOW).tone,
    ).toBe('danger')
    expect(
      tileLine(entry({ card: { expire: nowS - DAY_S, last_auth: [nowS - 300, false] } }), NOW).text,
    ).toMatch(/^expired /)
  })

  it('falls back to the session line', () => {
    expect(tileLine(entry({ card: { last_auth: [nowS - 300, true] } }), NOW).text).toBe(
      'auth 5 min ago',
    )
    expect(tileLine(entry({ status: 'active' }), NOW).text).toBe('authenticating…')
  })

  it('invites linking an unknown card', () => {
    expect(tileLine(entry({ status: 'unlinked' }), NOW)).toEqual({
      text: 'not configured · click to link',
      tone: 'warn',
    })
    expect(tileLine(entry({ status: 'unlinked', iccid: '' }), NOW).text).toBe('ICCID not read')
    expect(tileLine(entry({ status: 'empty' }), NOW).text).toBe('empty reader')
  })

  it('reports the slot fault of an unknown card instead of the invitation to link it', () => {
    expect(
      tileLine(entry({ status: 'unlinked', card: undefined, fault: 'rack_error' }), NOW),
    ).toEqual({ text: 'card error', tone: 'danger' })
    expect(tileLine(entry({ status: 'unlinked', card: undefined, fault: '' }), NOW)).toEqual({
      text: 'identification failed',
      tone: 'danger',
    })
  })

  it('shows an upcoming expiry over a muted server wait, not over a refusal', () => {
    const card = { expire: nowS + 5 * DAY_S }
    expect(tileLine(entry({ status: 'offline', unserved: 'unconfirmed', card }), NOW).text).toBe(
      'expires in 5 d',
    )
    expect(tileLine(entry({ status: 'offline', unserved: 'not_registered', card }), NOW).text).toBe(
      'not created on the server',
    )
  })
})

describe('view prefs', () => {
  it('switches to the stretched-window slot above 15% over the default width', () => {
    expect(WIDE_WINDOW_AT).toBe(713)
    expect(viewSlot(620)).toBe('narrow')
    expect(viewSlot(713)).toBe('narrow')
    expect(viewSlot(714)).toBe('wide')
  })

  it('defaults to the list normally and medium tiles when stretched', () => {
    expect(parseViewPrefs(null)).toEqual({ narrow: 'list', wide: 'tiles' })
  })

  it('keeps stored choices and repairs broken ones field by field', () => {
    expect(parseViewPrefs('{"narrow":"mini","wide":"list"}')).toEqual({
      narrow: 'mini',
      wide: 'list',
    })
    expect(parseViewPrefs('{"narrow":"grid","wide":"mini"}')).toEqual({
      narrow: 'list',
      wide: 'mini',
    })
    expect(parseViewPrefs('not json')).toEqual({ narrow: 'list', wide: 'tiles' })
    expect(parseViewPrefs('[1]')).toEqual({ narrow: 'list', wide: 'tiles' })
  })

  it('keeps the stretched view until the window is clearly narrower again', () => {
    // Up: switches once above the threshold.
    expect(nextViewSlot('narrow', 713)).toBe('narrow')
    expect(nextViewSlot('narrow', 714)).toBe('wide')
    // Down: a window resting on the threshold does not flip back...
    expect(nextViewSlot('wide', 713)).toBe('wide')
    expect(nextViewSlot('wide', 713 - VIEW_SWITCH_BAND)).toBe('wide')
    // ...only one clearly below it does.
    expect(nextViewSlot('wide', 713 - VIEW_SWITCH_BAND - 1)).toBe('narrow')
  })

  it('does not flap when the width jitters around the threshold', () => {
    let slot: 'narrow' | 'wide' = 'narrow'
    const seen: string[] = []
    for (const w of [700, 714, 712, 715, 711, 713, 710, 716]) {
      slot = nextViewSlot(slot, w)
      seen.push(slot)
    }
    expect(seen).toEqual(['narrow', 'wide', 'wide', 'wide', 'wide', 'wide', 'wide', 'wide'])
  })
})

describe('group fold state', () => {
  it('keeps the stored booleans and drops everything else', () => {
    expect(parseOpenGroups('{"rack:r1":false,"none":true}')).toEqual({
      'rack:r1': false,
      none: true,
    })
    expect(parseOpenGroups('{"rack:r1":false,"readers":"yes","none":1,"x":null}')).toEqual({
      'rack:r1': false,
    })
  })

  it('starts from the defaults on a missing or broken value', () => {
    expect(parseOpenGroups(null)).toEqual({})
    expect(parseOpenGroups('')).toEqual({})
    expect(parseOpenGroups('not json')).toEqual({})
    expect(parseOpenGroups('[true]')).toEqual({})
    expect(parseOpenGroups('true')).toEqual({})
    expect(parseOpenGroups('null')).toEqual({})
  })

  it('expands readers and racks and folds the not-inserted list by default', () => {
    expect(isGroupOpen({}, 'readers')).toBe(true)
    expect(isGroupOpen({}, readerGroupId('ACS ACR39U'))).toBe(true)
    expect(isGroupOpen({}, 'rack:r1')).toBe(true)
    expect(isGroupOpen({}, 'none')).toBe(false)
  })

  it('follows the saved choice of a group', () => {
    expect(isGroupOpen({ 'rack:r1': false }, 'rack:r1')).toBe(false)
    expect(isGroupOpen({ 'rack:r1': false }, 'rack:r2')).toBe(true)
    expect(isGroupOpen({ none: true }, 'none')).toBe(true)
  })

  it('applies the choice saved for the readers group to a reader model without its own', () => {
    const model = readerGroupId('ACS ACR39U')
    expect(isGroupOpen({ readers: false }, model)).toBe(false)
    expect(isGroupOpen({ readers: false, [model]: true }, model)).toBe(true)
    expect(isGroupOpen({ readers: true, [model]: false }, model)).toBe(false)
    // Only reader groups: a rack does not follow it.
    expect(isGroupOpen({ readers: false }, 'rack:r1')).toBe(true)
  })
})

describe('slotMapCells', () => {
  const table = {
    hi: 36,
    total: 26,
    occupied: 3,
    free: 23,
    states: {
      free: [1, 2, 4, 5, 6, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 34, 36],
      faulty: [3, 7, 35],
      card: [31, 33],
      discovered: [],
      error: [32],
      absent: [21, 22, 23, 24, 25, 26, 27, 28, 29, 30],
    },
    errors: [],
  }

  it('is empty without a table', () => {
    expect(slotMapCells(rack(), [])).toEqual([])
    expect(slotsLine(rack())).toBe('')
  })

  it('lists the slots in address order, skipping the addressing gaps', () => {
    const cells = slotMapCells(rack({ slots: table }), [])
    expect(cells.map((c) => c.slot)).toEqual([
      1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 31, 32, 33, 34, 35, 36,
    ])
    expect(cells.slice(-6).map((c) => c.cls)).toEqual([
      'card',
      'error',
      'card',
      'free',
      'faulty',
      'free',
    ])
    expect(cells[2]!.title).toBe('Slot 3 · empty reader, not answering')
    expect(slotsLine(rack({ slots: table }))).toBe(
      '26 slots · 3 used · 20 free · 3 faulty · 1 error',
    )
  })

  it('carries the session state of a discovered card from its row', () => {
    const r = rack({
      cards: [{ slot: 5, iccid: 'I5', card_number: 'AAAA000000000005', online: true }],
      slots: {
        hi: 5,
        total: 5,
        occupied: 1,
        free: 4,
        states: {
          free: [1, 2, 3, 4],
          faulty: [],
          card: [],
          discovered: [5],
          error: [],
          absent: [],
        },
        errors: [],
      },
    })
    const cards: Record<string, SmartCard> = { AAAA000000000005: { name: 'Fleet 5', iccid: 'I5' } }
    const entries = buildGroups([], [r], cards).find((g) => g.id === 'rack:r1')!.entries
    const cell = slotMapCells(r, entries)[4]!
    expect(cell.cls).toBe('discovered')
    expect(cell.status).toBe('online')
    expect(cell.title).toBe('Slot 5 · card · AAAA000000000005 (Fleet 5) · online')
    expect(slotsLine(r)).toBe('5 slots · 1 used · 4 free')
  })

  it('treats an address of an unknown class as a gap, not a shifted cell', () => {
    const r = rack({
      slots: {
        hi: 3,
        total: 3,
        occupied: 0,
        free: 3,
        states: { free: [1, 3], faulty: [], card: [], discovered: [], error: [], absent: [] },
        errors: [],
      },
    })
    expect(slotMapCells(r, []).map((c) => c.slot)).toEqual([1, 3])
  })

  it('names the identified card of a cell in error, without a session state', () => {
    const r = rack({
      cards: [{ slot: 2, iccid: 'I2', card_number: 'AAAA000000000002', online: true }],
      slots: {
        hi: 2,
        total: 2,
        occupied: 1,
        free: 1,
        states: { free: [1], faulty: [], card: [], discovered: [], error: [2], absent: [] },
        errors: [{ slot: 2, reason: 'rack_error' }],
      },
    })
    const cards: Record<string, SmartCard> = { AAAA000000000002: { name: 'Fleet 2', iccid: 'I2' } }
    const entries = buildGroups([], [r], cards).find((g) => g.id === 'rack:r1')!.entries
    expect(entries.map((e) => [e.slot, e.status, e.fault])).toEqual([[2, 'online', 'rack_error']])
    const cell = slotMapCells(r, entries)[1]!
    expect(cell.cls).toBe('error')
    expect(cell.status).toBeUndefined()
    expect(cell.title).toBe(
      'Slot 2 · card in error · the rack reports the card in this slot in error · AAAA000000000002 (Fleet 2)',
    )
  })

  it('marks a discovered card that is not in the configuration as unknown', () => {
    const r = rack({
      cards: [
        { slot: 1, iccid: 'I1', card_number: null },
        { slot: 2, iccid: 'I2', card_number: 'AAAA000000000002' },
      ],
      slots: {
        hi: 3,
        total: 3,
        occupied: 3,
        free: 0,
        states: { free: [], faulty: [], card: [], discovered: [1, 2, 3], error: [], absent: [] },
        errors: [],
      },
    })
    const entries = buildGroups([], [r], {}).find((g) => g.id === 'rack:r1')!.entries
    const cells = slotMapCells(r, entries)
    expect(cells.map((c) => c.status)).toEqual(['unlinked', 'offline', undefined])
    expect(cells.map((c) => c.title)).toEqual([
      'Slot 1 · card · unknown / not identified',
      // A number without a name, and no session.
      'Slot 2 · card · AAAA000000000002 · offline',
      // A discovered slot without a card row has nothing to add.
      'Slot 3 · card',
    ])
  })
})

describe('slotsLine', () => {
  const line = (free: number, faulty: number[], error: number[]) =>
    slotsLine(
      rack({
        slots: {
          hi: 8,
          total: 8,
          occupied: 8 - free,
          free,
          states: { free: [], faulty, card: [], discovered: [], error, absent: [] },
          errors: [],
        },
      }),
    )

  it('takes the faulty readers out of the free count, never below zero', () => {
    expect(line(5, [1, 2], [])).toBe('8 slots · 3 used · 3 free · 2 faulty')
    expect(line(1, [1, 2], [])).toBe('8 slots · 7 used · 0 free · 2 faulty')
  })

  it('counts the cards in error, in the singular and the plural', () => {
    expect(line(4, [], [3])).toBe('8 slots · 4 used · 4 free · 1 error')
    expect(line(4, [], [3, 4])).toBe('8 slots · 4 used · 4 free · 2 errors')
  })

  it('says 1 slot for a chain of one reader', () => {
    const r = rack({
      slots: {
        hi: 1,
        total: 1,
        occupied: 0,
        free: 1,
        states: { free: [1], faulty: [], card: [], discovered: [], error: [], absent: [] },
        errors: [],
      },
    })
    expect(slotsLine(r)).toBe('1 slot · 0 used · 1 free')
  })
})

describe('slots in error', () => {
  const table = (error: number[], errors: { slot: number; reason: string }[] = []) => ({
    hi: 6,
    total: 6,
    occupied: 3,
    free: 3,
    states: { free: [1, 3, 5], faulty: [], card: [], discovered: [2, 6], error, absent: [] },
    errors,
  })
  const cards: Record<string, SmartCard> = { AAAA000000000006: { name: 'Fleet 6', iccid: 'I6' } }
  const entriesOf = (r: RackState) => buildGroups([], [r], cards).find((g) => g.id === 'rack:r1')!

  it('gives a slot in error without an identified card its own row', () => {
    const r = rack({
      cards: [
        { slot: 2, iccid: 'I2' },
        { slot: 6, iccid: 'I6', card_number: 'AAAA000000000006', online: true },
      ],
      slots: table([4], [{ slot: 4, reason: 'unexpected_reply' }]),
    })
    const group = entriesOf(r)
    expect(group.entries.map((e) => [e.slot, e.status])).toEqual([
      [2, 'unlinked'],
      [4, 'error'],
      [6, 'online'],
    ])
    const row = group.entries[1]!
    expect(row.slotLabel).toBe('004')
    expect(row.iccid).toBe('')
    expect(row.fault).toBe('unexpected_reply')
    expect(needsAttention(row, NOW)).toBe(true)
    expect(matchesStatus(row, 'attention', NOW)).toBe(true)
    expect(matchesStatus(row, 'unlinked', NOW)).toBe(false)
    expect(authLine(row, NOW)).toEqual({ text: 'identification failed', tone: 'danger' })
    expect(expiryLine(row, NOW).text).toBe('')
    expect(tileLine(row, NOW)).toEqual({ text: 'identification failed', tone: 'danger' })
    expect(summarize(group, NOW).counts.error).toBe(1)
    const cell = slotMapCells(r, group.entries).find((c) => c.slot === 4)!
    expect(cell.title).toBe(
      'Slot 4 · card in error · the reader of the slot answered with an unexpected reply',
    )
  })

  it('marks an identified card whose slot the rack reports in error', () => {
    const r = rack({
      cards: [{ slot: 6, iccid: 'I6', card_number: 'AAAA000000000006', online: true }],
      slots: table([6], [{ slot: 6, reason: 'rack_error' }]),
    })
    const [row] = entriesOf(r).entries
    expect(row!.status).toBe('online')
    expect(row!.fault).toBe('rack_error')
    expect(authLine(row!, NOW)).toEqual({ text: 'card error', tone: 'danger' })
  })

  it('works without a reason and ignores the table of a disconnected rack', () => {
    const noReasons = entriesOf(rack({ slots: table([4]) })).entries
    expect(noReasons.map((e) => [e.slot, e.status, e.fault])).toEqual([[4, 'error', '']])
    expect(entriesOf(rack({ connected: false, slots: table([4]) })).entries).toEqual([])
  })
})

describe('a rack card the server does not serve', () => {
  const cards: Record<string, SmartCard> = { AAAA000000000001: { name: 'A', iccid: '01' } }
  const row = (problem: string | null) =>
    buildGroups(
      [],
      [
        rack({
          cards: [{ slot: 1, iccid: '01', card_number: 'AAAA000000000001', online: true, problem }],
        }),
      ],
      cards,
    )
      .flatMap((g) => g.entries)
      .find((e) => e.slot === 1) as CardEntry

  it('is online once the server confirmed it', () => {
    const e = row(null)
    expect(e.status).toBe('online')
    expect(e.unserved).toBeUndefined()
  })

  it('is offline, explained and needs attention when the server has no device for it', () => {
    const e = row('not_registered')
    expect(e.status).toBe('offline')
    expect(authLine(e, NOW)).toEqual({ text: 'not created on the server', tone: 'danger' })
    expect(needsAttention(e, NOW)).toBe(true)
  })

  it('waits quietly for the confirmation', () => {
    const e = row('unconfirmed')
    expect(e.status).toBe('offline')
    expect(authLine(e, NOW)).toEqual({ text: 'waiting for the server', tone: 'muted' })
    expect(needsAttention(e, NOW)).toBe(false)
  })
})

describe('a reader card the server does not serve', () => {
  it('is offline and explained instead of online', () => {
    const e = buildGroups(
      [
        reader({
          iccid: '01',
          card_number: 'AAAA000000000001',
          online: true,
          problem: 'not_registered',
        }),
      ],
      [],
      { AAAA000000000001: { name: 'A', iccid: '01' } },
    ).flatMap((g) => g.entries)[0] as CardEntry
    expect(e.status).toBe('offline')
    expect(authLine(e, NOW)).toEqual({ text: 'not created on the server', tone: 'danger' })
  })
})
