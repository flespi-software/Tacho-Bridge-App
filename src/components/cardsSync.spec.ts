import { describe, it, expect } from 'vitest'
import { changesSummary, isSyncBusy, syncView } from './cardsSync'
import type { CardsSyncChange } from './models'

const change = (kind: CardsSyncChange['change'], n: number): CardsSyncChange => ({
  number: `A00000000000000${n}`,
  name: null,
  change: kind,
})

describe('changesSummary', () => {
  it('counts the changes by kind, in a fixed order, leaving out the kinds without any', () => {
    expect(changesSummary([])).toBe('')
    expect(changesSummary([change('removed', 1)])).toBe('1 removed')
    expect(
      changesSummary([
        change('removed', 1),
        change('added', 2),
        change('updated', 3),
        change('added', 4),
      ]),
    ).toBe('2 added, 1 updated, 1 removed')
  })
})

describe('isSyncBusy', () => {
  it('holds while the server is awaited', () => {
    expect(isSyncBusy({ state: 'checking' }, false)).toBe(true)
    expect(isSyncBusy({ state: 'switching' }, false)).toBe(true)
  })

  it('ends when the wait is given up, and for every other state', () => {
    expect(isSyncBusy({ state: 'checking' }, true)).toBe(false)
    expect(isSyncBusy({ state: 'switching' }, true)).toBe(false)
    expect(isSyncBusy({ state: 'idle' }, false)).toBe(false)
    expect(isSyncBusy({ state: 'in_sync', cards: 1 }, false)).toBe(false)
    expect(isSyncBusy(null, false)).toBe(false)
  })
})

describe('syncView', () => {
  const HOST = 'mqtt.flespi.io:8883'

  it('hides the indicator without a status and while idle', () => {
    expect(syncView(null, HOST, false)).toBeNull()
    expect(syncView({ state: 'idle' }, HOST, false)).toBeNull()
  })

  it('shows the wait for the server until it is given up', () => {
    for (const state of ['checking', 'switching'] as const) {
      expect(syncView({ state }, HOST, false)).toEqual({
        icon: 'mdi-sync',
        tone: 'busy',
        title: 'Synchronizing the card list with the server…',
        detail: '',
      })
      expect(syncView({ state }, HOST, true)).toBeNull()
    }
  })

  it('counts the cards of a list that is the same on both sides', () => {
    expect(syncView({ state: 'in_sync', cards: 1 }, HOST, false)).toMatchObject({
      tone: 'ok',
      detail: 'The server keeps the same list: 1 card.',
    })
    expect(syncView({ state: 'in_sync', cards: 0 }, HOST, false)?.detail).toBe(
      'The server keeps the same list: 0 cards.',
    )
  })

  it('sums up what a taken list changed', () => {
    const taken = syncView(
      { state: 'taken', cards: 3, changes: [change('added', 1), change('removed', 2)] },
      HOST,
      false,
    )
    expect(taken).toMatchObject({
      tone: 'ok',
      title: 'Card list received from the server',
      detail: '3 cards: 1 added, 1 removed.',
    })
    expect(syncView({ state: 'taken', cards: 1, changes: [] }, HOST, false)?.detail).toBe(
      '1 card, nothing changed.',
    )
  })

  it('names the server a list was sent to', () => {
    expect(syncView({ state: 'sent', cards: 2 }, HOST, false)).toMatchObject({
      tone: 'ok',
      detail: 'From this application to the server mqtt.flespi.io:8883: 2 cards.',
    })
  })

  it('warns about a conflict and shows the message of a failure', () => {
    expect(syncView({ state: 'conflict' }, HOST, false)).toMatchObject({
      tone: 'warn',
      title: 'Card list differs from the server',
    })
    expect(syncView({ state: 'failed', message: 'timeout' }, HOST, false)).toMatchObject({
      tone: 'warn',
      title: 'Card list is not synchronized',
      detail: 'timeout',
    })
  })

  it('keeps a result on screen whatever the given-up flag says', () => {
    expect(syncView({ state: 'in_sync', cards: 1 }, HOST, true)).not.toBeNull()
    expect(syncView({ state: 'failed', message: 'timeout' }, HOST, true)).not.toBeNull()
  })
})
