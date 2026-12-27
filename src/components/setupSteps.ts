// The first-run checklist over the card board: what a new station needs
// before a card is online, each step read off the live state. Pure
// functions, so the rules are unit tested without mounting the board.

/** What the checklist is built from. */
export interface SetupFacts {
  /** A server address is set. */
  hostSet: boolean
  /** The application ident, for the registration hint. */
  ident: string
  /** The application is connected to the server. */
  connected: boolean
  /** The server was reached but refuses the application. */
  refused: boolean
  /** Readers plugged in, plus racks that are connected. */
  hardware: number
  /** Cards in the configuration. */
  cardsConfigured: number
  /** Configured cards that sit in a reader or a rack. */
  cardsInserted: number
  /** Inserted cards the configuration does not know. */
  cardsUnknown: number
  /** Cards with a session the server serves. */
  cardsOnline: number
}

export type SetupState = 'done' | 'current' | 'todo'

export interface SetupStep {
  id: 'server' | 'link' | 'registered' | 'hardware' | 'card' | 'online'
  title: string
  state: SetupState
  /** What to do, shown under the step that is next. */
  hint: string
  /** The step is settled in Settings. */
  settings?: boolean
}

/** The steps in order; the first one not done is the current one. */
export function setupSteps(facts: SetupFacts): SetupStep[] {
  const reached = facts.connected || facts.refused
  const raw: (Omit<SetupStep, 'state'> & { done: boolean })[] = [
    {
      id: 'server',
      title: 'Enter the server address',
      done: facts.hostSet,
      hint: 'Open Settings and enter the address of the server this application connects to, as host:port.',
      settings: true,
    },
    {
      id: 'link',
      title: 'Reach the server',
      done: facts.hostSet && reached,
      hint: 'The server does not answer yet. Point at “Disconnected” in the header for the reason, or run “Test connection” in Settings.',
      settings: true,
    },
    {
      id: 'registered',
      title: 'Register this application on the server',
      done: facts.hostSet && facts.connected,
      hint: facts.refused
        ? `The server has no device for this application. Create a 'Tacho Bridge App' device with the ident ${facts.ident} on the server, or enter the ident of an existing device in Settings.`
        : `The server needs a 'Tacho Bridge App' device with the ident ${facts.ident}.`,
      settings: true,
    },
    {
      id: 'hardware',
      title: 'Connect a card reader or a card rack',
      done: facts.hardware > 0,
      hint: 'Plug in a USB smart card reader or the card rack. It shows up in the list below by itself.',
    },
    {
      id: 'card',
      title: 'Insert a card and enter its number',
      done: facts.cardsInserted > 0,
      hint:
        facts.cardsUnknown > 0
          ? 'A card is inserted, but it is not in the configuration yet. Open it in the list below and enter the number printed on the card.'
          : 'Insert a company card. It shows up in the list below as an unknown card to enter the number for.',
    },
    {
      id: 'online',
      title: 'Bring the card online',
      done: facts.cardsOnline > 0,
      hint: "A card connects under its own number. The server needs a 'Tacho Bridge Card' device with the card number as its ident. Open the card in the list for what the server says.",
    },
  ]
  let currentTaken = false
  return raw.map(({ done, ...step }) => {
    if (done) return { ...step, state: 'done' as const }
    if (currentTaken) return { ...step, state: 'todo' as const }
    currentTaken = true
    return { ...step, state: 'current' as const }
  })
}

export function setupComplete(steps: SetupStep[]): boolean {
  return steps.every((step) => step.state === 'done')
}

/** "2 of 6 done". */
export function setupProgress(steps: SetupStep[]): string {
  return `${steps.filter((step) => step.state === 'done').length} of ${steps.length} done`
}

/**
 * A station that looks new: no server address, or no card in the
 * configuration. Only such a station is offered the checklist; one that was
 * set up before this version never sees it.
 */
export function looksNew(facts: SetupFacts): boolean {
  return !facts.hostSet || facts.cardsConfigured === 0
}
