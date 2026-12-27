import { describe, expect, it } from 'vitest'
import { looksNew, setupComplete, setupProgress, setupSteps, type SetupFacts } from './setupSteps'

const fresh: SetupFacts = {
  hostSet: false,
  ident: 'TBA0000000000001',
  connected: false,
  refused: false,
  hardware: 0,
  cardsConfigured: 0,
  cardsInserted: 0,
  cardsUnknown: 0,
  cardsOnline: 0,
}

const working: SetupFacts = {
  hostSet: true,
  ident: 'TBA0000000000001',
  connected: true,
  refused: false,
  hardware: 1,
  cardsConfigured: 1,
  cardsInserted: 1,
  cardsUnknown: 0,
  cardsOnline: 1,
}

const states = (facts: SetupFacts) =>
  Object.fromEntries(setupSteps(facts).map((step) => [step.id, step.state]))
const hint = (facts: SetupFacts, id: string) =>
  setupSteps(facts).find((step) => step.id === id)?.hint ?? ''

describe('setupSteps', () => {
  it('starts a new station at the server address', () => {
    expect(states(fresh)).toEqual({
      server: 'current',
      link: 'todo',
      registered: 'todo',
      hardware: 'todo',
      card: 'todo',
      online: 'todo',
    })
    expect(setupProgress(setupSteps(fresh))).toBe('0 of 6 done')
    expect(setupComplete(setupSteps(fresh))).toBe(false)
  })

  it('is complete once a card is online', () => {
    expect(setupComplete(setupSteps(working))).toBe(true)
    expect(setupProgress(setupSteps(working))).toBe('6 of 6 done')
  })

  it('marks steps done in any order and points at the first one left', () => {
    // a reader is plugged in before the server is set
    expect(states({ ...fresh, hardware: 1 })).toMatchObject({
      server: 'current',
      link: 'todo',
      hardware: 'done',
    })
    expect(states({ ...fresh, hostSet: true, hardware: 1 })).toMatchObject({
      server: 'done',
      link: 'current',
      registered: 'todo',
      hardware: 'done',
      card: 'todo',
    })
  })

  it('tells a reached server that refuses from one that knows the application', () => {
    const refused = { ...fresh, hostSet: true, refused: true }
    expect(states(refused)).toMatchObject({ link: 'done', registered: 'current' })
    expect(hint(refused, 'registered')).toContain(
      "Create a 'Tacho Bridge App' device with the ident TBA0000000000001",
    )
    expect(states({ ...fresh, hostSet: true, connected: true })).toMatchObject({
      link: 'done',
      registered: 'done',
      hardware: 'current',
    })
  })

  it('never counts a connection of a station without an address', () => {
    // the status of the previous address may still be on display
    expect(states({ ...fresh, connected: true })).toMatchObject({
      server: 'current',
      link: 'todo',
      registered: 'todo',
    })
  })

  it('points at an inserted unknown card', () => {
    const base = { ...working, cardsInserted: 0, cardsOnline: 0 }
    expect(hint({ ...base, cardsUnknown: 1 }, 'card')).toContain('not in the configuration yet')
    expect(hint(base, 'card')).toContain('Insert a company card')
    expect(states({ ...working, cardsOnline: 0 })).toMatchObject({
      card: 'done',
      online: 'current',
    })
  })
})

describe('looksNew', () => {
  it('is a station without an address or without cards', () => {
    expect(looksNew(fresh)).toBe(true)
    expect(looksNew({ ...working, cardsConfigured: 0 })).toBe(true)
    expect(looksNew({ ...working, hostSet: false })).toBe(true)
  })

  it('is not a station set up before, even while it is offline', () => {
    expect(looksNew({ ...working, connected: false, cardsOnline: 0, hardware: 0 })).toBe(false)
  })
})
