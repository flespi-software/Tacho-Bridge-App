import type { RouteRecordRaw } from 'vue-router'
// The only page is imported eagerly: lazy chunks kept the window empty until
// both loaded, and splitting a one-page app saves nothing.
import MainLayout from '@/layouts/MainLayout.vue'
import IndexPage from '@/pages/IndexPage.vue'

const routes: RouteRecordRaw[] = [
  {
    path: '/',
    component: MainLayout,
    children: [{ path: '', component: IndexPage }],
  },

  // Always leave this as last one,
  // but you can also remove it
  {
    path: '/:catchAll(.*)*',
    component: () => import('@/pages/ErrorNotFound.vue'),
  },
]

export default routes
