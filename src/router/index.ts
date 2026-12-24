import { defineRouter } from '#q-app'
import {
  createMemoryHistory,
  createRouter,
  createWebHashHistory,
  createWebHistory,
} from 'vue-router'
import routes from './routes'

export default defineRouter(function () {
  // Quasar CLI passes its build flags as `import.meta.env.QUASAR_*`; there is
  // no `process.env` in the webview.
  const createHistory = import.meta.env.QUASAR_SERVER
    ? createMemoryHistory
    : import.meta.env.QUASAR_VUE_ROUTER_MODE === 'history'
      ? createWebHistory
      : createWebHashHistory

  const Router = createRouter({
    scrollBehavior: () => ({ left: 0, top: 0 }),
    routes,

    // The mode and the base come from `build.vueRouterMode` and
    // `build.publicPath` of the Quasar config.
    history: createHistory(import.meta.env.QUASAR_VUE_ROUTER_BASE),
  })

  return Router
})
