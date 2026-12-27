import { describe, it, expect } from 'vitest'
import { buildGroups, summarize, type CardEntry, type CardGroup, type SlotCell } from './cardBoard'
import {
  canBlinkEntry,
  canBlinkSlot,
  groupCountLine,
  groupEmptyText,
  groupIcon,
  groupIconClass,
  isAllGood,
  isScanning,
  noServerReason,
  rowsToShow,
  statusSegments,
  type LinkState,
} from './cardGroup'
import type { RackCard, RackState, Reader, SmartCard } from './models'

const NOW = Date.UTC(2026, 9, 28, 12, 0, 0)
const CARDS: Record<string, SmartCard> = {
  AAAA000000000001: { name: 'A', iccid: '01' },
  AAAA000000000002: { name: 'B', iccid: '02' },
  SPARE00000000001: { name: 'Spare' },
}

function rack(over: Partial<RackState> = {}): RackState {
  return { id: 'r1', connected: true, name: 'Rack', cards: [], scan_complete: true, ...over }
}

function rackGroup(over: Partial<RackState> = {}): CardGroup {
  return buildGroups([], [rack(over)], CARDS).find((g) => g.kind === 'rack')!
}

function readerGroup(readers: Reader[]): CardGroup {
  return buildGroups(readers, [], CARDS).find((g) => g.kind === 'reader')!
}

function noneGroup(): CardGroup {
  return buildGroups([], [], CARDS).find((g) => g.kind === 'none')!
}

const online = (slot: number, n: 1 | 2, more: Partial<RackCard> = {}): RackCard => ({
  slot,
  iccid: `0${n}`,
  card_number: `AAAA00000000000${n}`,
  online: true,
  ...more,
})

const LINK_UP: LinkState = { connected: true, refused: false, ident: 'TBA0000000000001' }
const LINK_DOWN: LinkState = { ...LINK_UP, connected: false }
const LINK_REFUSED: LinkState = { ...LINK_DOWN, refused: true }

describe('rowsToShow', () => {
  const rows = [1, 2, 3, 4, 5].map((slot) => ({ key: `k${slot}`, slot }) as CardEntry)
  const keys = (limit: number, openRow: string | null) =>
    rowsToShow(rows, limit, openRow).map((e) => e.key)

  it('cuts the rows at the limit', () => {
    expect(keys(2, null)).toEqual(['k1', 'k2'])
    expect(keys(10, null)).toEqual(['k1', 'k2', 'k3', 'k4', 'k5'])
    expect(keys(0, null)).toEqual([])
  })

  it('stretches to the opened row when it lies past the limit', () => {
    expect(keys(2, 'k4')).toEqual(['k1', 'k2', 'k3', 'k4'])
    expect(keys(2, 'k1')).toEqual(['k1', 'k2'])
  })

  it('ignores an opened row that is not among the rows', () => {
    expect(keys(2, 'other')).toEqual(['k1', 'k2'])
  })
})

describe('canBlinkSlot', () => {
  const cell = (over: Partial<SlotCell> = {}): SlotCell => ({
    slot: 1,
    cls: 'free',
    title: '',
    ...over,
  })

  it('offers every working reader of a connected rack', () => {
    const group = rackGroup()
    for (const cls of ['free', 'card', 'discovered', 'error'] as const) {
      expect(canBlinkSlot(group, cell({ cls }))).toBe(true)
    }
    expect(canBlinkSlot(group, cell({ cls: 'discovered', status: 'online' }))).toBe(true)
  })

  it('refuses a reader that does not answer and a card that is authenticating', () => {
    const group = rackGroup()
    expect(canBlinkSlot(group, cell({ cls: 'faulty' }))).toBe(false)
    expect(canBlinkSlot(group, cell({ cls: 'discovered', status: 'active' }))).toBe(false)
  })

  it('refuses every slot of a disconnected rack', () => {
    expect(canBlinkSlot(rackGroup({ connected: false }), cell())).toBe(false)
  })
})

describe('canBlinkEntry', () => {
  const row = (over: Partial<CardEntry> = {}): CardEntry => ({
    key: 'k',
    groupId: 'rack:r1',
    slot: 5,
    slotLabel: '005',
    place: 'Rack, slot 005',
    status: 'online',
    iccid: '01',
    number: 'AAAA000000000001',
    name: 'A',
    rackDown: false,
    ...over,
  })

  it('offers the slot of any card of a connected rack that is not authenticating', () => {
    const group = rackGroup()
    for (const status of ['online', 'offline', 'unlinked', 'error'] as const) {
      expect(canBlinkEntry(group, row({ status }))).toBe(true)
    }
    expect(canBlinkEntry(group, row({ status: 'active' }))).toBe(false)
  })

  it('offers nothing in a disconnected rack or outside a rack', () => {
    expect(canBlinkEntry(rackGroup({ connected: false }), row())).toBe(false)
    const readers = buildGroups(
      [{ name: 'ACS ACR39U 00', status: 'PRESENT', iccid: '01', card_number: 'AAAA000000000001' }],
      [],
      CARDS,
    )[0]
    expect(readers).toBeDefined()
    if (readers) expect(canBlinkEntry(readers, row())).toBe(false)
  })
})

describe('group icon', () => {
  it('pictures the kind of the group', () => {
    expect(groupIcon('rack')).toBe('mdi-server-network')
    expect(groupIcon('reader')).toBe('mdi-usb-port')
    expect(groupIcon('none')).toBe('mdi-card-bulleted-off-outline')
  })

  it('colours a rack by its connection, readers green, the not-inserted list neutral', () => {
    expect(groupIconClass(rackGroup())).toBe('cb-tone--active')
    expect(groupIconClass(rackGroup({ connected: false }))).toBe('cb-tone--danger')
    expect(groupIconClass(readerGroup([]))).toBe('cb-tone--ok')
    expect(groupIconClass(noneGroup())).toBe('cb-tone--icon')
  })
})

describe('group header counts', () => {
  const mixed = () =>
    rackGroup({
      cards: [
        online(1, 1, { authentication: true }),
        online(2, 2),
        { slot: 3, iccid: 'FF' },
        { slot: 4, iccid: '01', card_number: 'AAAA000000000001', online: false },
      ],
    })

  it('lists the statuses present, in the order of the header bar', () => {
    expect(statusSegments(summarize(mixed(), NOW))).toEqual([
      { status: 'active', n: 1 },
      { status: 'online', n: 1 },
      { status: 'unlinked', n: 1 },
      { status: 'offline', n: 1 },
    ])
    expect(statusSegments(summarize(rackGroup(), NOW))).toEqual([])
  })

  it('counts an authenticating card as online, out of all the cards of a rack', () => {
    const group = mixed()
    expect(groupCountLine(group, summarize(group, NOW))).toBe('2 / 4 online')
  })

  it('counts the online cards of readers without a total', () => {
    const group = readerGroup([
      { name: 'r1', status: 'PRESENT', iccid: '01', card_number: 'AAAA000000000001', online: true },
      { name: 'r2', status: 'EMPTY', iccid: '', card_number: '' },
    ])
    expect(groupCountLine(group, summarize(group, NOW))).toBe('1 online')
  })

  it('counts the cards of the not-inserted list', () => {
    const group = noneGroup()
    expect(groupCountLine(group, summarize(group, NOW))).toBe('3 cards')
  })
})

describe('isAllGood', () => {
  const good = (group: CardGroup) => isAllGood(group, summarize(group, NOW))

  it('holds when every card of a connected rack is online', () => {
    expect(good(rackGroup({ cards: [online(1, 1), online(2, 2, { authentication: true })] }))).toBe(
      true,
    )
  })

  it('does not hold for a group without cards', () => {
    expect(good(rackGroup())).toBe(false)
    expect(good(readerGroup([]))).toBe(false)
  })

  it('does not hold with an offline, an unknown or an attention card', () => {
    expect(good(rackGroup({ cards: [online(1, 1), online(2, 2, { online: false })] }))).toBe(false)
    expect(good(rackGroup({ cards: [online(1, 1), { slot: 2, iccid: 'FF' }] }))).toBe(false)
    const expiring = buildGroups([], [rack({ cards: [online(1, 1)] })], {
      AAAA000000000001: { name: 'A', iccid: '01', expire: NOW / 1000 + 86_400 },
    })[1]!
    expect(good(expiring)).toBe(false)
  })

  it('never holds for a disconnected rack or the not-inserted list', () => {
    expect(good(rackGroup({ connected: false, cards: [online(1, 1)] }))).toBe(false)
    expect(good(noneGroup())).toBe(false)
  })
})

describe('noServerReason', () => {
  const unscanned = () => rackGroup({ scan_complete: false })

  it('says what a connected, unscanned rack is waiting for', () => {
    expect(noServerReason(unscanned(), LINK_DOWN)).toBe('waiting for the server connection')
    expect(noServerReason(unscanned(), LINK_REFUSED)).toBe(
      "no 'Tacho Bridge App' device with the ident TBA0000000000001 on the server",
    )
  })

  it('is empty while the server link is up, even a refused one', () => {
    expect(noServerReason(unscanned(), LINK_UP)).toBe('')
    expect(noServerReason(unscanned(), { ...LINK_UP, refused: true })).toBe('')
  })

  it('is empty once the rack was scanned, for a disconnected rack and for other groups', () => {
    expect(noServerReason(rackGroup(), LINK_DOWN)).toBe('')
    expect(noServerReason(rackGroup({ connected: false, scan_complete: false }), LINK_DOWN)).toBe(
      '',
    )
    expect(noServerReason(readerGroup([]), LINK_DOWN)).toBe('')
    expect(noServerReason(noneGroup(), LINK_REFUSED)).toBe('')
  })

  it('is empty without a link state', () => {
    expect(noServerReason(unscanned(), null)).toBe('')
  })
})

describe('isScanning', () => {
  it('holds for a connected rack until its scan is reported finished', () => {
    expect(isScanning(rackGroup({ scan_complete: false }), false, '')).toBe(true)
    expect(isScanning(rackGroup({ scan_complete: true }), false, '')).toBe(false)
  })

  it('ends on the silence fallback and without the server link', () => {
    const group = rackGroup({ scan_complete: false })
    expect(isScanning(group, true, '')).toBe(false)
    expect(isScanning(group, false, 'waiting for the server connection')).toBe(false)
  })

  it('never holds for a disconnected rack or a group that is not a rack', () => {
    expect(isScanning(rackGroup({ connected: false, scan_complete: false }), false, '')).toBe(false)
    expect(isScanning(readerGroup([]), false, '')).toBe(false)
  })
})

describe('groupEmptyText', () => {
  it('blames the filter when the group has rows of its own', () => {
    expect(groupEmptyText(rackGroup({ cards: [online(1, 1)] }), LINK_UP, false)).toBe(
      'No cards in this group match the filter',
    )
    expect(
      groupEmptyText(rackGroup({ connected: false, cards: [online(1, 1)] }), LINK_DOWN, false),
    ).toBe('No cards in this group match the filter')
  })

  it('names the missing readers and the empty not-inserted list', () => {
    expect(groupEmptyText(readerGroup([]), LINK_UP, false)).toBe('No connected smart card readers')
    const none: CardGroup = { ...noneGroup(), entries: [] }
    expect(groupEmptyText(none, LINK_UP, false)).toBe('No cards')
  })

  it('tells a disconnected rack before anything else', () => {
    expect(
      groupEmptyText(rackGroup({ connected: false, scan_complete: false }), LINK_REFUSED, true),
    ).toBe('Rack disconnected')
  })

  it('tells how to get an unscanned rack served when the server refuses the application', () => {
    expect(groupEmptyText(rackGroup({ scan_complete: false }), LINK_REFUSED, false)).toBe(
      "Create a device of the 'Tacho Bridge App' type with the ident TBA0000000000001 on the server: the rack is scanned and the cards are synchronized right after.",
    )
  })

  it('explains an unscanned rack that waits for the server connection', () => {
    expect(groupEmptyText(rackGroup({ scan_complete: false }), LINK_DOWN, false)).toBe(
      'Cards are not identified yet: waiting for the server connection',
    )
  })

  it('tells a scan in progress from a rack without cards', () => {
    expect(groupEmptyText(rackGroup({ scan_complete: false }), LINK_UP, true)).toBe(
      'Scanning rack slots…',
    )
    expect(groupEmptyText(rackGroup({ scan_complete: false }), LINK_UP, false)).toBe(
      'No cards in the rack',
    )
    expect(groupEmptyText(rackGroup(), LINK_DOWN, false)).toBe('No cards in the rack')
    expect(groupEmptyText(rackGroup(), null, false)).toBe('No cards in the rack')
  })
})
