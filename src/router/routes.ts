import type { RouteRecordRaw } from 'vue-router'
// The only page is imported eagerly: lazy chunks would keep the window empty
// until both load, and splitting a one-page app saves nothing.
import MainLayout from '@/layouts/MainLayout.vue'
import IndexPage from '@/pages/IndexPage.vue'

const routes: RouteRecordRaw[] = [
  {
    path: '/',
    component: MainLayout,
    children: [{ path: '', component: IndexPage }],
  },

  // The catch-all goes last.
  {
    path: '/:catchAll(.*)*',
    component: () => import('@/pages/ErrorNotFound.vue'),
  },
]

export default routes
