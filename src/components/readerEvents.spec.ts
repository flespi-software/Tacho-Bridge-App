import { describe, it, expect } from 'vitest'
import type { Reader } from './models'
import { applyReaderEvent, isCardsSyncPayload, readerStatus, unlinkCard } from './readerEvents'
import type { CardsSyncPayload } from './readerEvents'

function event(over: Partial<CardsSyncPayload> = {}): CardsSyncPayload {
  return {
    iccid: '0011223344556677',
    reader_name: 'ACS ACR39U 00',
    card_state: 'State(CHANGED | PRESENT)',
    card_number: 'AAAA000000000001',
    ...over,
  }
}

describe('readerStatus', () => {
  it('takes the first meaningful flag of either form', () => {
    expect(readerStatus('State(CHANGED | PRESENT | INUSE)')).toBe('PRESENT')
    expect(readerStatus('State(EMPTY)')).toBe('EMPTY')
    expect(readerStatus('PRESENT')).toBe('PRESENT')
    expect(readerStatus('State(CHANGED)')).toBe('CHANGED')
    expect(readerStatus('')).toBe('')
  })
})

describe('isCardsSyncPayload', () => {
  it('requires the four string fields', () => {
    expect(isCardsSyncPayload(event())).toBe(true)
    expect(isCardsSyncPayload({ ...event(), iccid: null })).toBe(false)
    expect(isCardsSyncPayload(null)).toBe(false)
    for (const field of ['iccid', 'reader_name', 'card_state', 'card_number']) {
      expect(isCardsSyncPayload({ ...event(), [field]: undefined })).toBe(false)
      expect(isCardsSyncPayload({ ...event(), [field]: 1 })).toBe(false)
    }
    expect(isCardsSyncPayload('PRESENT')).toBe(false)
  })

  it('does not check the optional session fields', () => {
    expect(isCardsSyncPayload({ ...event(), online: null, problem: null })).toBe(true)
    expect(isCardsSyncPayload({ ...event(), iccid: '', card_number: '' })).toBe(true)
  })
})

describe('applyReaderEvent', () => {
  it('adds a reader, then replaces it only when something changed', () => {
    const readers: Reader[] = []
    expect(applyReaderEvent(readers, event())).toBe(true)
    expect(readers).toHaveLength(1)
    expect(readers[0]?.status).toBe('PRESENT')
    const first = readers[0]
    // a keep-alive repeating the same state leaves the row object alone
    expect(applyReaderEvent(readers, event())).toBe(false)
    expect(readers[0]).toBe(first)
    expect(applyReaderEvent(readers, event({ online: true }))).toBe(true)
    expect(readers[0]?.online).toBe(true)
  })

  it('takes the session flags of every state as they are', () => {
    // The backend merges the flags: a state without them means none.
    const readers: Reader[] = []
    applyReaderEvent(readers, event({ online: true, authentication: true }))
    applyReaderEvent(readers, event({ online: null, authentication: null }))
    expect(readers[0]?.online).toBeUndefined()
    expect(readers[0]?.authentication).toBeUndefined()
    applyReaderEvent(readers, event({ online: false, authentication: false }))
    expect(readers[0]?.online).toBe(false)
    expect(readers[0]?.authentication).toBe(false)
  })

  it('removes a reader the system no longer knows', () => {
    const readers: Reader[] = []
    applyReaderEvent(readers, event())
    expect(applyReaderEvent(readers, event({ card_state: 'State(CHANGED | UNKNOWN)' }))).toBe(true)
    expect(readers).toHaveLength(0)
    expect(applyReaderEvent(readers, event({ card_state: 'State(IGNORE)' }))).toBe(false)
  })

  it('removes only the reader that is gone, keeping the others and their order', () => {
    const readers: Reader[] = []
    for (const reader_name of ['first', 'second', 'third']) {
      applyReaderEvent(readers, event({ reader_name }))
    }
    const [first, , third] = readers
    expect(
      applyReaderEvent(readers, event({ reader_name: 'second', card_state: 'State(IGNORE)' })),
    ).toBe(true)
    expect(readers).toHaveLength(2)
    expect(readers[0]).toBe(first)
    expect(readers[1]).toBe(third)
  })

  it('removes a reader on a bare UNKNOWN state, without the parentheses', () => {
    const readers: Reader[] = []
    applyReaderEvent(readers, event())
    expect(applyReaderEvent(readers, event({ card_state: 'UNKNOWN' }))).toBe(true)
    expect(readers).toHaveLength(0)
    // Never adds a reader that is already gone.
    expect(applyReaderEvent(readers, event({ card_state: 'UNKNOWN' }))).toBe(false)
    expect(readers).toHaveLength(0)
  })

  it('replaces a reader whose card changed, in its place', () => {
    const readers: Reader[] = []
    applyReaderEvent(readers, event({ reader_name: 'first' }))
    applyReaderEvent(readers, event({ reader_name: 'second', online: true }))
    expect(
      applyReaderEvent(
        readers,
        event({ reader_name: 'first', iccid: 'FFEEDDCCBBAA9988', card_number: '' }),
      ),
    ).toBe(true)
    expect(readers.map((r) => r.name)).toEqual(['first', 'second'])
    expect(readers[0]).toMatchObject({ iccid: 'FFEEDDCCBBAA9988', card_number: '' })
    expect(readers[1]?.online).toBe(true)
  })

  it('follows a card pulled out and put back', () => {
    const readers: Reader[] = []
    applyReaderEvent(readers, event())
    expect(
      applyReaderEvent(
        readers,
        event({ card_state: 'State(CHANGED | EMPTY)', iccid: '', card_number: '' }),
      ),
    ).toBe(true)
    expect(readers[0]).toMatchObject({ status: 'EMPTY', iccid: '', card_number: '' })
    expect(applyReaderEvent(readers, event())).toBe(true)
    expect(readers[0]).toMatchObject({ status: 'PRESENT', card_number: 'AAAA000000000001' })
  })

  it('takes the problem of every event as is', () => {
    const readers: Reader[] = []
    applyReaderEvent(readers, event({ online: true, problem: 'not_registered' }))
    expect(readers[0]?.problem).toBe('not_registered')
    applyReaderEvent(readers, event({ problem: null }))
    expect(readers[0]?.problem).toBeUndefined()
  })
})

describe('unlinkCard', () => {
  it('drops the number and session of the removed card only', () => {
    const readers: Reader[] = []
    applyReaderEvent(readers, event({ online: true, authentication: false }))
    applyReaderEvent(
      readers,
      event({ reader_name: 'other', card_number: 'BBBB000000000002', online: true }),
    )
    unlinkCard(readers, 'AAAA000000000001')
    expect(readers[0]).toMatchObject({ card_number: '', iccid: '0011223344556677' })
    expect(readers[0]?.online).toBeUndefined()
    expect(readers[1]?.card_number).toBe('BBBB000000000002')
    expect(readers[1]?.online).toBe(true)
  })

  it('unlinks every reader that holds the number', () => {
    const readers: Reader[] = []
    for (const reader_name of ['first', 'second']) {
      applyReaderEvent(
        readers,
        event({ reader_name, online: true, authentication: true, problem: 'not_registered' }),
      )
    }
    unlinkCard(readers, 'AAAA000000000001')
    for (const reader of readers) {
      expect(reader.card_number).toBe('')
      expect(reader.status).toBe('PRESENT')
      expect(reader.iccid).toBe('0011223344556677')
      expect(reader.online).toBeUndefined()
      expect(reader.authentication).toBeUndefined()
      expect(reader.problem).toBeUndefined()
    }
    expect(readers.map((r) => r.name)).toEqual(['first', 'second'])
  })

  it('leaves the list untouched when no reader holds the number', () => {
    const readers: Reader[] = []
    applyReaderEvent(readers, event({ online: true }))
    const before = readers[0]
    unlinkCard(readers, 'CCCC000000000003')
    expect(readers).toHaveLength(1)
    expect(readers[0]).toBe(before)
  })
})
