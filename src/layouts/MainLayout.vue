<template>
  <q-layout view="lHh Lpr lFf">
    <q-header class="app-header">
      <q-toolbar class="app-toolbar">
        <div class="app-brand">
          <q-icon name="mdi-steering" size="22px" class="app-brand__icon" />
          <span>Tacho Bridge</span>
          <span class="app-brand__version">v{{ appVersion }}</span>
        </div>
        <q-space />

        <q-btn
          v-if="!serverReached && serverConfigured"
          flat
          round
          icon="mdi-refresh"
          color="warning"
          size="sm"
          aria-label="Reconnect"
          @click="reconnect"
        >
          <q-tooltip>Reconnect</q-tooltip>
        </q-btn>
        <CardsSyncIndicator :status="cardsSyncStatus" :host="serverHost" />
        <span
          class="app-connection"
          :class="{ 'app-connection--offline': !serverReached }"
          role="status"
        >
          <q-icon
            :name="serverReached ? 'mdi-server-network' : 'mdi-server-network-off'"
            size="16px"
          />
          <span>{{ serverReached ? 'Connected' : 'Disconnected' }}</span>
          <q-tooltip v-if="appRefused">
            The server is reachable, but it has no device for this application yet
          </q-tooltip>
        </span>
        <q-btn
          flat
          no-caps
          dense
          icon="mdi-cog-outline"
          label="Settings"
          class="app-settings-button"
          @click="configOpen = true"
        />
        <ServerConfigDialog v-model="configOpen" :config="serverConfig" />
        <CredentialsPromptDialog v-model="credentialsPromptOpen" />
        <CardsSyncDialog :conflict="cardsSyncConflict" />
      </q-toolbar>
    </q-header>

    <q-page-container>
      <router-view />
    </q-page-container>
    <ShutdownDialog :state="shutdownState" />
  </q-layout>
</template>

<script setup lang="ts">
import { useQuasar, Notify, copyToClipboard } from 'quasar'
import { ref, shallowRef, computed, onMounted, provide } from 'vue'
import {
  useTauriListeners,
  APP_LINK,
  LAYOUT_LISTENERS_READY,
} from '@/composables/useTauriListeners'
import {
  TBA_IDENT_REGEXP,
  isCardsSyncConflict,
  isCardsSyncStatus,
  isGlobalConfigServerPayload,
  isInstallRefusal,
  parseThemeMode,
  type CardsSyncConflict,
  type CardsSyncStatus,
  type GlobalConfigServerPayload,
} from '@/components/models'
import { invoke } from '@tauri-apps/api/core'
import 'animate.css'
import { notifyError, notifyWarn, TOAST_LONG } from '@/composables/notify'
import ServerConfigDialog from '@/components/ServerConfigDialog.vue'
import CredentialsPromptDialog from '@/components/CredentialsPromptDialog.vue'
import CardsSyncDialog from '@/components/CardsSyncDialog.vue'
import CardsSyncIndicator from '@/components/CardsSyncIndicator.vue'
import ShutdownDialog from '@/components/ShutdownDialog.vue'
import { isShutdownState, type ShutdownState } from '@/components/shutdownProgress'
import { version as appVersion } from '../../package.json'

defineOptions({
  name: 'MainLayout',
})

const $q = useQuasar()
const configOpen = ref(false)
// The card list conflict the backend waits a choice for; null = none.
const cardsSyncConflict = shallowRef<CardsSyncConflict | null>(null)
const cardsSyncStatus = shallowRef<CardsSyncStatus | null>(null)
const shutdownState = shallowRef<ShutdownState | null>(null)
let shutdownEventSeen = false
function handleShutdown(raw: unknown): void {
  if (raw !== null && !isShutdownState(raw)) return
  shutdownState.value = raw
  if (raw) {
    configOpen.value = false
    credentialsPromptOpen.value = false
  }
}
// Startup sign-in: shown once per webview load when authentication is on but
// no credentials are in effect (they were entered for a previous run only).
const credentialsPromptOpen = ref(false)
let credentialsPromptShown = false
const appConnected = ref(false)
const serverHost = ref('')
const serverIdent = ref('')
// The last `global-config-server` payload, handed to the settings dialog. The
// dialog does not listen on its own: this listener is part of the ready
// promise below, so the payload replayed on `frontend-loaded` always lands.
const serverConfig = shallowRef<GlobalConfigServerPayload | null>(null)
const serverConfigured = computed(
  () => serverHost.value.length > 0 && TBA_IDENT_REGEXP.test(serverIdent.value),
)

async function reconnect() {
  try {
    await invoke('app_connection')
  } catch (error) {
    console.error('Reconnect failed:', error)
  }
}

const { on } = useTauriListeners()

// Shown when the backend sends no text of its own.
const ACCESS_NOTIFICATION_TEXT =
  'The application cannot read its configuration in ~/Documents/tba yet and keeps retrying. If this lasts, check the access rights of the folder, or rename it (for example to tba1) and restart the application.'

// The "another instance is running" dialog is up: it never closes.
let anotherInstanceShown = false

// The update toast, closed when the backend withdraws the update.
let dismissUpdate: (() => void) | null = null

/// The update toast. Clicking an action dismisses it, so an install that can
/// be retried brings it back: the backend announces a version only once.
function showUpdateNotification(message: string): void {
  dismissUpdate = Notify.create({
    message: message || 'Application update is available.',
    color: 'primary',
    position: 'bottom',
    // Stays until an action is clicked: the backend announces a version once,
    // and an unattended machine must still show it when someone gets back.
    // One group, so a newer announcement replaces the old prompt in place.
    timeout: 0,
    group: 'tba-update',
    actions: [
      {
        label: 'Install & restart',
        color: 'white',
        handler: () => {
          // The download alone can take minutes: say something is going on.
          const dismissProgress = Notify.create({
            message: 'Downloading and installing the update…',
            spinner: true,
            color: 'primary',
            position: 'bottom',
            timeout: 0,
          })
          invoke('install_update')
            .catch((e: unknown) => {
              // On success the app restarts and this never runs.
              console.error('install_update failed:', e)
              const refusal = isInstallRefusal(e) ? e : { kind: 'failed', message: String(e) }
              if (refusal.kind === 'withdrawn') {
                notifyWarn(
                  `The update cannot be installed: ${refusal.message}`,
                  undefined,
                  TOAST_LONG,
                )
                return
              }
              if (refusal.kind === 'postponed') {
                notifyWarn(`The update is postponed: ${refusal.message}`, undefined, TOAST_LONG)
              } else {
                notifyError(`Update installation failed: ${refusal.message}`, undefined, TOAST_LONG)
              }
              showUpdateNotification(message)
            })
            .finally(dismissProgress)
        },
      },
      { label: 'Later', color: 'white' },
    ],
  })
}

// Closes the shown access toast. A grouped repeat replaces the toast in place,
// so the latest create() result always closes the one on screen.
let dismissAccess: (() => void) | null = null

function copyIdent(): void {
  copyToClipboard(serverIdent.value).catch((error) => console.error('Copy ident failed:', error))
}

// The server refuses the application connection: no device for the ident, or
// the credentials. Nothing works until it is fixed, so the toast stays on
// screen; a repeat replaces it in place and a connection closes it.
const appRefused = ref(false)
// The header shows the link to the server, which a refusal proves as well:
// whether the server has a device for this application is told apart from it.
const serverReached = computed(() => appConnected.value || appRefused.value)
let dismissAppRefused: (() => void) | null = null

function escapeHtml(text: string): string {
  return text.replace(
    /[&<>"']/g,
    (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[c] ?? c,
  )
}

/// The refusal as a titled list. Built here, not from the backend text: the
/// layout needs markup, and the ident is the only value in it (escaped).
function appRefusedHtml(): string {
  const ident = escapeHtml(serverIdent.value)
  // A TLS port closes a plain connection the same way a refusal looks.
  const tlsNote =
    serverConfig.value?.tls === 'true'
      ? ''
      : '<div class="tba-refused__note">Note: if TLS is enabled for the server port (the flespi channel TLS option), switch TLS on in Settings.</div>'
  return [
    `<div class="tba-refused__title">The server doesn't know this application (ident ${ident})</div>`,
    '<ul class="tba-refused__list">',
    "<li><b>New installation:</b> create a 'Tacho Bridge App' device with this ident on the server.</li>",
    '<li><b>Device already exists:</b> enter its ident in Settings.</li>',
    '</ul>',
    '<div class="tba-refused__note">Note: if the channel requires authentication, check the username and password in Settings.</div>',
    tlsNote,
  ].join('')
}

function handleAppRefused(raw: unknown): void {
  dismissAppRefused?.()
  dismissAppRefused = null
  appRefused.value = typeof raw === 'string'
  if (typeof raw !== 'string') return
  dismissAppRefused = Notify.create({
    message: appRefusedHtml(),
    html: true,
    group: 'tba-app-refused',
    badgeStyle: 'display: none',
    color: 'white',
    textColor: 'dark',
    position: 'center',
    multiLine: true,
    timeout: 0,
    actions: [
      { label: 'Copy ident', color: 'primary', noDismiss: true, handler: copyIdent },
      { label: 'Settings', color: 'primary', handler: () => (configOpen.value = true) },
      { label: 'OK', color: 'primary' },
    ],
  })
}

/// A TLS connection the server's certificate (or handshake) refused.
interface TlsFailure {
  host: string
  reason: string
  advice: string
}

function isTlsFailure(raw: unknown): raw is TlsFailure {
  const value = raw as Partial<TlsFailure> | null
  return (
    typeof value?.host === 'string' &&
    typeof value?.reason === 'string' &&
    typeof value?.advice === 'string'
  )
}

// TLS is on and the server certificate does not pass verification (expired,
// issued for another name, untrusted): no connection is possible with TLS.
// Raised once per connection setup, so the toast stays until dismissed; the
// backend closes it when a connection gets through or is set up anew.
let dismissTlsFailure: (() => void) | null = null

function handleTlsFailure(raw: unknown): void {
  dismissTlsFailure?.()
  dismissTlsFailure = null
  if (!isTlsFailure(raw)) return
  dismissTlsFailure = Notify.create({
    message: [
      '<div class="tba-refused__title">Secure (TLS) connection to the server failed</div>',
      `<div class="tba-refused__note">${escapeHtml(raw.reason)}</div>`,
      `<div class="tba-refused__note">Server: ${escapeHtml(raw.host)}</div>`,
      `<div class="tba-refused__note">${escapeHtml(raw.advice)}</div>`,
    ].join(''),
    html: true,
    icon: 'mdi-alert',
    iconColor: 'warning',
    iconSize: '32px',
    group: 'tba-tls-failure',
    badgeStyle: 'display: none',
    color: 'white',
    textColor: 'dark',
    position: 'center',
    multiLine: true,
    timeout: 0,
    actions: [
      { label: 'Settings', color: 'primary', handler: () => (configOpen.value = true) },
      { label: 'OK', color: 'primary' },
    ],
  })
}

/// Notification kinds the backend can raise, and how each is surfaced.
/// Keyed lookup rather than an if/else ladder so adding a kind is one entry.
const NOTIFICATION_HANDLERS: Record<string, (message: string) => void> = {
  // The config cannot be read: nothing works until the backend's retry loads
  // it, and then `access_restored` closes this toast.
  access: (message) => {
    dismissAccess = Notify.create({
      message: message || ACCESS_NOTIFICATION_TEXT,
      color: 'red',
      position: 'bottom',
      // Stays until the config loads or it is dismissed; a
      // repeat joins the shown toast instead of stacking a second one.
      timeout: 0,
      group: 'tba-access',
      actions: [{ label: 'Dismiss', color: 'white' }],
    })
  },

  // The log is written to a fallback folder, or nowhere: the application
  // works as usual, so a warning the user may dismiss.
  log_access: (message) =>
    Notify.create({
      message,
      group: 'tba-log-access',
      badgeStyle: 'display: none',
      color: 'orange',
      position: 'bottom',
      timeout: 0,
      actions: [{ label: 'Dismiss', color: 'white' }],
    }),

  // The backend loaded the config after a failed startup: the access problem
  // is gone, so its toast is too.
  access_restored: () => {
    dismissAccess?.()
    dismissAccess = null
  },

  // Backend message names the new version; install_update downloads,
  // verifies the signature, installs and restarts the app.
  update: showUpdateNotification,

  // Another instance (a headless run) serves the cards: this window has no
  // backend, so nothing in it works. Replayed on every reload; one dialog.
  another_instance: (message) => {
    if (anotherInstanceShown) return
    anotherInstanceShown = true
    $q.dialog({
      title: 'Another instance is running',
      message,
      persistent: true,
      ok: { label: 'Quit', color: 'primary', flat: true },
    }).onOk(() => {
      void invoke('quit_app')
    })
  },

  // The announced update is gone (the channel changed, or a check found
  // nothing newer): its toast would only offer an install that fails.
  update_withdrawn: () => {
    dismissUpdate?.()
    dismissUpdate = null
  },

  // Backend message names the COM port occupied by another application.
  // Grouped: every webview reload replays it, and one toast is enough.
  port_busy: (message) =>
    Notify.create({
      message: message || 'The card rack COM port is busy by another application.',
      group: 'tba-port-busy',
      badgeStyle: 'display: none',
      color: 'orange',
      position: 'bottom',
      timeout: 999000,
      actions: [{ label: 'Dismiss', color: 'white' }],
    }),

  // The broker refused the credentials (or requires some): the message names
  // which; the settings dialog is where to fix it.
  auth_rejected: (message) =>
    Notify.create({
      message: message || 'The server rejected the authentication.',
      group: 'tba-auth-rejected',
      badgeStyle: 'display: none',
      color: 'red',
      position: 'bottom',
      timeout: 15000,
      actions: [{ label: 'Settings', color: 'white', handler: () => (configOpen.value = true) }],
    }),

  // Use the backend-provided message verbatim — it contains the new
  // version string and the download URL.
  version: (message) =>
    Notify.create({
      message: message || 'A new version is available.',
      color: 'green',
      position: 'bottom',
      timeout: 15000,
      classes: 'animate__animated animate__shakeX',
    }),
}

// A new installation has no server address: nothing works until it is
// entered, so the prompt stays on screen and leaves with the address.
let dismissNoServer: (() => void) | null = null

function showNoServerPrompt(show: boolean): void {
  if (!show) {
    dismissNoServer?.()
    return
  }
  // Once per run: closed with OK, it does not come back on its own.
  if (dismissNoServer) return
  dismissNoServer = Notify.create({
    message:
      '<div class="tba-refused__title">Enter the server address</div>' +
      '<div class="tba-refused__note">Open Settings and enter the address of the flespi channel this application connects to.</div>',
    html: true,
    group: 'tba-no-server',
    badgeStyle: 'display: none',
    color: 'white',
    textColor: 'dark',
    position: 'center',
    multiLine: true,
    timeout: 0,
    actions: [
      { label: 'Settings', color: 'primary', handler: () => (configOpen.value = true) },
      { label: 'OK', color: 'primary' },
    ],
  })
}

function handleGlobalConfigServer(raw: unknown): void {
  if (!isGlobalConfigServerPayload(raw)) {
    console.warn('global-config-server: ignoring malformed payload', raw)
    return
  }
  const payload = raw
  serverConfig.value = payload
  const theme = parseThemeMode(payload.dark_theme)
  if (theme) $q.dark.set(theme === 'Auto' ? 'auto' : theme === 'Dark')
  serverHost.value = payload.host ?? ''
  serverIdent.value = payload.ident ?? ''
  showNoServerPrompt(serverHost.value.trim() === '')
  if (
    payload.auth_enabled === 'true' &&
    payload.auth_active !== 'true' &&
    !credentialsPromptShown &&
    !configOpen.value
  ) {
    credentialsPromptShown = true
    credentialsPromptOpen.value = true
  }
}

function handleGlobalNotification(raw: unknown): void {
  if (!raw || typeof raw !== 'object') return
  const payload = raw as { notification_type?: unknown; message?: unknown }
  const type = typeof payload.notification_type === 'string' ? payload.notification_type : ''
  const message = typeof payload.message === 'string' ? payload.message : ''

  console.log('global-notification:', type, 'message:', message)

  const handler = NOTIFICATION_HANDLERS[type]
  if (handler) handler(message)
  else console.log('global-notification: unknown type:', type)
}

// Registered from setup, not onMounted: the page inside the layout mounts
// first and emits `frontend-loaded` once these are in place (see
// LAYOUT_LISTENERS_READY), so the replayed config and notifications land.
let statusEventSeen = false
const listenersReady = Promise.all([
  on('global-config-server', handleGlobalConfigServer),
  // The backend connects before the webview loads, so the status event may
  // have fired with no listener: subscribe first, then pull the cached
  // snapshot. An event that arrives in between is fresher than the snapshot
  // and must not be overwritten by it.
  on('app-connection-status', (raw) => {
    statusEventSeen = true
    appConnected.value = raw === true
  }),
  on('app-connection-refused', handleAppRefused),
  on('tls-failure', handleTlsFailure),
  on('global-notification', handleGlobalNotification),
  on('cards-sync-conflict', (raw) => {
    cardsSyncConflict.value = isCardsSyncConflict(raw) ? raw : null
  }),
  on('cards-sync-status', (raw) => {
    cardsSyncStatus.value = isCardsSyncStatus(raw) ? raw : null
  }),
  on('app-shutdown', (raw) => {
    shutdownEventSeen = true
    handleShutdown(raw)
  }),
]).then(() => undefined)
provide(LAYOUT_LISTENERS_READY, listenersReady)
provide(APP_LINK, { connected: appConnected, refused: appRefused, ident: serverIdent })

onMounted(async () => {
  await listenersReady
  void invoke<unknown>('get_shutdown_state')
    .then((raw) => {
      if (!shutdownEventSeen) handleShutdown(raw)
    })
    .catch((error) => console.error('get_shutdown_state failed:', error))
  try {
    const online = await invoke<boolean>('get_app_connection_status')
    if (!statusEventSeen) appConnected.value = online === true
  } catch (error) {
    console.error('get_app_connection_status failed:', error)
  }
})
</script>
