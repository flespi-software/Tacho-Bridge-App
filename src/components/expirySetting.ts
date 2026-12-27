// How many days before its expiry a card starts to need attention: a setting
// (Settings, Cards), 30 days unless changed. Kept in a ref of its own, so the
// rules of the card board that read it follow a change at once.

import { ref } from 'vue'

export const EXPIRY_WARN_DAYS_DEFAULT = 30

const OFFERED_DAYS = [7, 14, 30, 60, 90]

export interface ExpiryWarnOption {
  value: number
  label: string
}

/**
 * The periods the settings dialog offers. A period set by hand in the config
 * file is listed too, so opening the dialog does not replace it.
 */
export function expiryWarnOptions(current: number): ExpiryWarnOption[] {
  const days = OFFERED_DAYS.includes(current) ? OFFERED_DAYS : [...OFFERED_DAYS, current]
  return [...days]
    .sort((a, b) => a - b)
    .map((value) => ({ value, label: value === 1 ? '1 day' : `${value} days` }))
}

/** The period in effect, in days. */
export const expiryWarnDays = ref(EXPIRY_WARN_DAYS_DEFAULT)

/** The period a backend value stands for; the default for anything unusable. */
export function parseExpiryWarnDays(raw: string | undefined): number {
  const days = Number(raw)
  return Number.isInteger(days) && days >= 1 && days <= 365 ? days : EXPIRY_WARN_DAYS_DEFAULT
}
