import { afterEach, describe, expect, it } from 'vitest'
import { computed, effectScope, nextTick, ref, type EffectScope } from 'vue'
import { createMemoryHistory, createRouter } from 'vue-router'
import { useExploreRouteSync } from '@/composables/useExploreRouteSync'
import type { ExploreKind, ExplorePlatform } from '@/stores/exploreSearch'

async function flushNavigation(router: ReturnType<typeof createRouter>) {
  await nextTick()
  await router.isReady()
  await new Promise(resolve => setTimeout(resolve, 0))
  await nextTick()
}

async function goBack(router: ReturnType<typeof createRouter>) {
  const done = new Promise<void>((resolve) => {
    const off = router.afterEach(() => {
      off()
      resolve()
    })
  })
  router.back()
  await done
  await nextTick()
}

describe('useExploreRouteSync', () => {
  let scope: EffectScope | null = null

  afterEach(() => {
    scope?.stop()
    scope = null
  })

  async function setup(initialPath = '/') {
    const router = createRouter({
      history: createMemoryHistory(),
      routes: [
        { path: '/', name: 'home', component: { template: '<div />' } },
        { path: '/explore', name: 'explore', component: { template: '<div />' } },
        { path: '/library', name: 'library', component: { template: '<div />' } },
        { path: '/playlist/qq/:id', name: 'qq-playlist', component: { template: '<div />' } },
      ],
    })
    await router.push(initialPath)
    await router.isReady()

    const searchQuery = ref('')
    const activeTab = ref<ExplorePlatform>('netease')
    const searchKinds = ref<Record<Exclude<ExplorePlatform, 'link'>, ExploreKind>>({
      netease: 'songs',
      qq: 'songs',
      bilibili: 'songs',
      youtube: 'songs',
    })
    const activeKind = computed<ExploreKind>(() =>
      activeTab.value === 'link' ? 'songs' : searchKinds.value[activeTab.value],
    )
    function selectKind(kind: ExploreKind) {
      if (activeTab.value === 'link' || searchKinds.value[activeTab.value] === kind) return
      searchKinds.value = { ...searchKinds.value, [activeTab.value]: kind }
    }

    scope = effectScope()
    scope.run(() => {
      useExploreRouteSync({
        route: router.currentRoute.value,
        router,
        searchQuery,
        activeTab,
        activeKind,
        selectKind,
      })
    })

    // Expose live route syncing through reactive currentRoute by binding in a second helper when needed
    return { router, searchQuery, activeTab, activeKind, selectKind }
  }

  async function setupReactive(initialPath = '/') {
    const router = createRouter({
      history: createMemoryHistory(),
      routes: [
        { path: '/', name: 'home', component: { template: '<div />' } },
        { path: '/explore', name: 'explore', component: { template: '<div />' } },
        { path: '/library', name: 'library', component: { template: '<div />' } },
        { path: '/playlist/qq/:id', name: 'qq-playlist', component: { template: '<div />' } },
      ],
    })
    await router.push(initialPath)
    await router.isReady()

    // Simulate vue-router's useRoute() reactive proxy backed by router.currentRoute
    const reactiveRoute = new Proxy({} as typeof router.currentRoute.value, {
      get(_target, prop) {
        return router.currentRoute.value[prop as keyof typeof router.currentRoute.value]
      },
    })

    const searchQuery = ref('')
    const activeTab = ref<ExplorePlatform>('netease')
    const searchKinds = ref<Record<Exclude<ExplorePlatform, 'link'>, ExploreKind>>({
      netease: 'songs',
      qq: 'songs',
      bilibili: 'songs',
      youtube: 'songs',
    })
    const activeKind = computed<ExploreKind>(() =>
      activeTab.value === 'link' ? 'songs' : searchKinds.value[activeTab.value],
    )
    function selectKind(kind: ExploreKind) {
      if (activeTab.value === 'link' || searchKinds.value[activeTab.value] === kind) return
      searchKinds.value = { ...searchKinds.value, [activeTab.value]: kind }
    }

    scope = effectScope()
    scope.run(() => {
      useExploreRouteSync({
        route: reactiveRoute,
        router,
        searchQuery,
        activeTab,
        activeKind,
        selectKind,
      })
    })

    return { router, searchQuery, activeTab, activeKind, selectKind }
  }

  it('keeps QQ playlist search state when returning from a QQ playlist after a previous home search', async () => {
    const { router, searchQuery, activeTab, activeKind, selectKind } = await setupReactive('/')

    // Previous search from HomeView lands on NetEase with ?q=&platform=netease
    await router.push({ name: 'explore', query: { q: '旧搜索', platform: 'netease' } })
    await flushNavigation(router)
    expect(activeTab.value).toBe('netease')
    expect(searchQuery.value).toBe('旧搜索')

    // User switches to QQ playlists and searches a new keyword
    activeTab.value = 'qq'
    await flushNavigation(router)
    selectKind('playlists')
    await flushNavigation(router)
    searchQuery.value = '跑步歌单'
    await flushNavigation(router)

    expect(router.currentRoute.value.query).toEqual({
      q: '跑步歌单',
      platform: 'qq',
      kind: 'playlists',
    })

    // User opens a QQ playlist and then clicks back
    await router.push({ name: 'qq-playlist', params: { id: '123456' }, query: { name: '跑步歌单', cover: '' } })
    await flushNavigation(router)
    await goBack(router)

    expect(router.currentRoute.value.name).toBe('explore')
    expect(activeTab.value).toBe('qq')
    expect(activeKind.value).toBe('playlists')
    expect(searchQuery.value).toBe('跑步歌单')

    // Syncing used replace rather than push, so one more back returns to home
    await goBack(router)
    expect(router.currentRoute.value.name).toBe('home')
  })

  it('preserves QQ tab and playlist kind on back even when the keyword was unchanged', async () => {
    const { router, searchQuery, activeTab, activeKind, selectKind } = await setupReactive('/')

    await router.push({ name: 'explore', query: { q: '纯音乐', platform: 'netease' } })
    await flushNavigation(router)

    activeTab.value = 'qq'
    await flushNavigation(router)
    selectKind('playlists')
    await flushNavigation(router)

    await router.push({ name: 'qq-playlist', params: { id: '999' }, query: { name: '纯音乐歌单', cover: '' } })
    await goBack(router)

    expect(activeTab.value).toBe('qq')
    expect(activeKind.value).toBe('playlists')
    expect(searchQuery.value).toBe('纯音乐')
  })

  it('keeps cleared discovery state on back instead of restoring an older search', async () => {
    const { router, searchQuery, activeTab } = await setupReactive('/')

    await router.push({ name: 'explore', query: { q: '旧搜索', platform: 'netease' } })
    await flushNavigation(router)

    searchQuery.value = ''
    await flushNavigation(router)
    activeTab.value = 'qq'
    await flushNavigation(router)

    await router.push({ name: 'qq-playlist', params: { id: '888' }, query: { name: '推荐歌单', cover: '' } })
    await goBack(router)

    expect(activeTab.value).toBe('qq')
    expect(searchQuery.value).toBe('')
  })

  it('preserves KeepAlive search state when re-entering /explore without query params', async () => {
    const { router, searchQuery, activeTab, activeKind, selectKind } = await setupReactive('/explore')

    activeTab.value = 'qq'
    await flushNavigation(router)
    selectKind('playlists')
    await flushNavigation(router)
    searchQuery.value = '夜跑'
    await flushNavigation(router)

    await router.push('/library')
    await router.push('/explore')
    await flushNavigation(router)

    expect(activeTab.value).toBe('qq')
    expect(activeKind.value).toBe('playlists')
    expect(searchQuery.value).toBe('夜跑')
  })

  it('restores QQ playlist search after detouring through an artist search from the playlist', async () => {
    const { router, searchQuery, activeTab, activeKind, selectKind } = await setupReactive('/explore')

    activeTab.value = 'qq'
    await flushNavigation(router)
    selectKind('playlists')
    await flushNavigation(router)
    searchQuery.value = '跑步歌单'
    await flushNavigation(router)

    await router.push({ name: 'qq-playlist', params: { id: '123456' } })
    // User opens artist from NowPlaying while on the QQ playlist
    await router.push({ name: 'explore', query: { q: '周杰伦', platform: 'netease', kind: 'artists' } })
    await flushNavigation(router)

    expect(activeTab.value).toBe('netease')
    expect(activeKind.value).toBe('artists')
    expect(searchQuery.value).toBe('周杰伦')

    await goBack(router)
    expect(router.currentRoute.value.name).toBe('qq-playlist')

    await goBack(router)
    expect(router.currentRoute.value.name).toBe('explore')
    expect(activeTab.value).toBe('qq')
    expect(activeKind.value).toBe('playlists')
    expect(searchQuery.value).toBe('跑步歌单')
  })

  it('does not strip trailing whitespace while typing and omits kind for the link tab', async () => {
    const { router, searchQuery, activeTab } = await setupReactive('/explore')

    searchQuery.value = '周杰伦'
    await flushNavigation(router)
    searchQuery.value = '周杰伦 '
    await flushNavigation(router)
    expect(searchQuery.value).toBe('周杰伦 ')

    activeTab.value = 'link'
    await flushNavigation(router)
    expect(searchQuery.value).toBe('周杰伦 ')
    expect(router.currentRoute.value.query).toEqual({
      q: '周杰伦',
      platform: 'link',
    })
  })

  it('applies initial explore route query immediately on first mount', async () => {
    const { searchQuery, activeTab, activeKind } = await setup('/explore?q=%E5%91%A8%E6%9D%B0%E4%BC%A6&platform=qq&kind=playlists')
    expect(activeTab.value).toBe('qq')
    expect(activeKind.value).toBe('playlists')
    expect(searchQuery.value).toBe('周杰伦')
  })
})
