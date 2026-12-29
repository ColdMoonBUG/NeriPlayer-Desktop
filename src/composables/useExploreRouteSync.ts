import { watch, type ComputedRef, type Ref } from 'vue'
import type { LocationQuery, LocationQueryValue, RouteLocationNormalizedLoaded, Router } from 'vue-router'
import { EXPLORE_KINDS, type ExploreKind, type ExplorePlatform } from '@/stores/exploreSearch'

const EXPLORE_PLATFORMS: readonly ExplorePlatform[] = ['netease', 'qq', 'bilibili', 'youtube', 'link']

export interface ExploreRouteSyncOptions<T extends string = ExplorePlatform> {
  route: RouteLocationNormalizedLoaded
  router: Pick<Router, 'replace'>
  searchQuery: Ref<string>
  activeTab: Ref<T>
  activeKind: ComputedRef<ExploreKind>
  selectKind: (kind: ExploreKind) => void
}

function readSingleQuery(value: LocationQueryValue | LocationQueryValue[] | undefined): string | undefined {
  const raw = Array.isArray(value) ? value[0] : value
  return typeof raw === 'string' ? raw : undefined
}

export function isExplorePlatform(value: unknown): value is ExplorePlatform {
  return typeof value === 'string' && EXPLORE_PLATFORMS.includes(value as ExplorePlatform)
}

export function buildExploreRouteQuery(
  query: string,
  platform: ExplorePlatform,
  kind: ExploreKind,
): Record<string, string> {
  const next: Record<string, string> = { platform }
  if (platform !== 'link') next.kind = kind
  const trimmed = query.trim()
  if (trimmed) next.q = trimmed
  return next
}

function sameExploreRouteQuery(current: LocationQuery, next: Record<string, string>): boolean {
  const currentQ = readSingleQuery(current.q)?.trim() || ''
  const currentPlatform = readSingleQuery(current.platform) || ''
  const currentKind = readSingleQuery(current.kind) || ''
  return currentQ === (next.q || '')
    && currentPlatform === (next.platform || '')
    && currentKind === (next.kind || '')
}

export function useExploreRouteSync<T extends string = ExplorePlatform>(options: ExploreRouteSyncOptions<T>) {
  const { route, router, searchQuery, activeTab, activeKind, selectKind } = options
  let applyingRouteQuery = false

  function applyRouteQuery() {
    if (route.name !== 'explore') return
    const rawQ = readSingleQuery(route.query.q)
    const rawPlatform = readSingleQuery(route.query.platform)
    const rawKind = readSingleQuery(route.query.kind)
    // 无搜索参数进入探索页（如侧栏点击 / Ctrl+F）时保留 KeepAlive 当前状态
    if (rawQ === undefined && rawPlatform === undefined && rawKind === undefined) return
    // 音乐服务器与模组标签由各自独立逻辑处理
    if (rawPlatform !== undefined && !isExplorePlatform(rawPlatform)) return

    applyingRouteQuery = true
    try {
      if (isExplorePlatform(rawPlatform) && activeTab.value !== rawPlatform) {
        activeTab.value = rawPlatform as unknown as T
      }
      if (
        rawKind !== undefined
        && isExplorePlatform(activeTab.value)
        && activeTab.value !== 'link'
        && EXPLORE_KINDS[activeTab.value].includes(rawKind as ExploreKind)
      ) {
        selectKind(rawKind as ExploreKind)
      }
      const nextQuery = rawQ?.trim() ?? ''
      if (searchQuery.value.trim() !== nextQuery) {
        searchQuery.value = nextQuery
      }
    } finally {
      applyingRouteQuery = false
    }
  }

  function syncRouteQuery() {
    if (applyingRouteQuery || route.name !== 'explore' || !isExplorePlatform(activeTab.value)) return
    const nextQuery = buildExploreRouteQuery(searchQuery.value, activeTab.value, activeKind.value)
    if (sameExploreRouteQuery(route.query, nextQuery)) return
    void router.replace({ name: 'explore', query: nextQuery })
  }

  // KeepAlive 缓存下离开探索页时忽略其它页面的 route.query；返回或带参跳入时按
  // platform -> kind -> q 顺序一次性同步，避免旧平台过滤掉新平台的 kind。
  watch(
    () => (route.name === 'explore'
      ? [readSingleQuery(route.query.q), readSingleQuery(route.query.platform), readSingleQuery(route.query.kind)] as const
      : null),
    (next) => {
      if (next) applyRouteQuery()
    },
    { immediate: true },
  )

  // 在探索页内改关键词、切平台或切分类时原地同步 URL query，
  // 避免从歌单/歌手页返回时被入口历史记录里的旧参数冲回上一次搜索。
  watch([searchQuery, activeTab, activeKind], syncRouteQuery, { flush: 'sync' })
}
