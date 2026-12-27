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
          <!-- Why the last attempt failed and when the next one comes: the
               word "Disconnected" alone leaves the user guessing. -->
          <q-tooltip v-else-if="!serverReached && linkFailure" max-width="320px">
            <div>{{ linkFailure.text }}</div>
            <div>{{ linkRetryLine }}</div>
            <div class="app-connection__hint">
              The log has the details: Settings, Diagnostics, Open log folder.
            </div>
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
import { useQuasar } from 'quasar'
import { ref, shallowRef, computed, onMounted, onUnmounted, provide, watch } from 'vue'
import {
  useTauriListeners,
  APP_LINK,
  LAYOUT_LISTENERS_READY,
} from '@/composables/useTauriListeners'
import { useBackendNotifications } from '@/composables/useBackendNotifications'
import {
  TBA_IDENT_REGEXP,
  isCardsSyncConflict,
  isCardsSyncStatus,
  isGlobalConfigServerPayload,
  parseThemeMode,
  type CardsSyncConflict,
  type CardsSyncStatus,
  type GlobalConfigServerPayload,
} from '@/components/models'
import { themeToDark } from '@/components/serverSettings'
import { expiryWarnDays, parseExpiryWarnDays } from '@/components/expirySetting'
import { isLinkFailure, retryLine, type LinkFailure } from '@/components/linkFailure'
import { invoke } from '@tauri-apps/api/core'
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

// Toasts and dialogs for what the backend reports: notifications, a refused
// app connection, a failed TLS connection, a missing server address.
const {
  appRefused,
  showNoServerPrompt,
  listenersReady: notificationListenersReady,
} = useBackendNotifications({ on, $q, configOpen, serverIdent, serverConfig })

// The header shows the link to the server, which a refusal proves as well:
// whether the server has a device for this application is told apart from it.
const serverReached = computed(() => appConnected.value || appRefused.value)

// The last failed attempt of the app connection, null once it is up. Its
// countdown ticks only while there is a failure to count down from.
const linkFailure = shallowRef<LinkFailure | null>(null)
const linkClock = ref(Date.now())
const linkRetryLine = computed(() =>
  linkFailure.value ? retryLine(linkFailure.value, linkClock.value) : '',
)
let linkTimer: ReturnType<typeof setInterval> | undefined
function stopLinkTimer(): void {
  if (linkTimer !== undefined) clearInterval(linkTimer)
  linkTimer = undefined
}
watch(linkFailure, (failure) => {
  stopLinkTimer()
  if (!failure) return
  linkClock.value = Date.now()
  linkTimer = setInterval(() => (linkClock.value = Date.now()), 1000)
})
onUnmounted(stopLinkTimer)

function handleGlobalConfigServer(raw: unknown): void {
  if (!isGlobalConfigServerPayload(raw)) {
    console.warn('global-config-server: ignoring malformed payload', raw)
    return
  }
  const payload = raw
  serverConfig.value = payload
  const theme = parseThemeMode(payload.dark_theme)
  if (theme) $q.dark.set(themeToDark(theme))
  // The card board reads the period from here on every evaluation.
  expiryWarnDays.value = parseExpiryWarnDays(payload.expiry_warn_days)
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

// Registered from setup, not onMounted: the page inside the layout mounts
// first and emits `frontend-loaded` once these are in place (see
// LAYOUT_LISTENERS_READY), so the replayed config and notifications land.
let statusEventSeen = false
const listenersReady = Promise.all([
  notificationListenersReady,
  on('global-config-server', handleGlobalConfigServer),
  // The backend connects before the webview loads, so the status event may
  // have fired with no listener: subscribe first, then pull the cached
  // snapshot. An event that arrives in between is fresher than the snapshot
  // and must not be overwritten by it.
  on('app-connection-status', (raw) => {
    statusEventSeen = true
    appConnected.value = raw === true
  }),
  on('app-connection-failure', (raw) => {
    linkFailure.value = isLinkFailure(raw) ? raw : null
  }),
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
provide(APP_LINK, {
  connected: appConnected,
  refused: appRefused,
  ident: serverIdent,
  host: serverHost,
  openSettings: () => (configOpen.value = true),
})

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
