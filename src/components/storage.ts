// View preferences of this machine, kept by the webview. The storage may be
// unavailable (private mode, blocked site data): every access is guarded, and
// the callers fall back to their defaults.

/** The stored value; null when there is none or the storage cannot be read. */
export function readStored(key: string): string | null {
  try {
    return localStorage.getItem(key)
  } catch {
    return null
  }
}

/** Stores the value; false when it could not be stored. */
export function writeStored(key: string, value: string): boolean {
  try {
    localStorage.setItem(key, value)
    return true
  } catch {
    return false
  }
}
