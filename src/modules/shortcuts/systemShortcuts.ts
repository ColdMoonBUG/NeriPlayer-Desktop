// 系统级全局快捷键：窗口最小化 / 在托盘里也能控制播放
import { ref } from 'vue'
import { isTauri } from '@tauri-apps/api/core'
import { register, unregisterAll } from '@tauri-apps/plugin-global-shortcut'
import { createLogger } from '@/utils/logger'
import { effectiveShortcuts, toAccelerator, type ShortcutActionId, type ShortcutBindings } from './bindings'
import { runShortcutAction, type ShortcutActions } from './globalShortcuts'

const log = createLogger('shortcuts')

/// 注册失败（多半被其它程序占用）的动作，设置页据此逐项提示
export const systemShortcutFailures = ref<ShortcutActionId[]>([])

let generation = 0
let pending = Promise.resolve()

// Wait for in-flight native registrations before clearing them on rebind or disable.
function replaceShortcuts(registerLatest?: (current: number) => Promise<void>): Promise<void> {
  if (!isTauri()) return Promise.resolve()
  const current = ++generation
  pending = pending.then(async () => {
    if (current !== generation) return
    try {
      await unregisterAll()
    } catch (error) {
      log.warn('unregister global shortcuts failed:', error)
    }
    if (current !== generation) return
    systemShortcutFailures.value = []
    await registerLatest?.(current)
  }).catch(error => log.warn('update global shortcuts failed:', error))
  return pending
}

export function applySystemShortcuts(
  bindings: ShortcutBindings,
  enabled: boolean,
  actions: ShortcutActions,
): Promise<void> {
  if (!enabled) return clearSystemShortcuts()
  return replaceShortcuts(current => registerBindings(bindings, actions, current))
}

async function registerBindings(bindings: ShortcutBindings, actions: ShortcutActions, current: number) {
  const failed: ShortcutActionId[] = []
  const taken = new Set<string>()
  for (const [id, combo] of Object.entries(effectiveShortcuts(bindings, 'global')) as [ShortcutActionId, string][]) {
    if (!combo) continue
    const accelerator = toAccelerator(combo)
    // 同一组合只注册给第一个动作，重复的在设置页已标成冲突
    if (!accelerator || taken.has(accelerator)) {
      if (!accelerator) failed.push(id)
      continue
    }
    taken.add(accelerator)
    try {
      await register(accelerator, (event) => {
        if (current === generation && event.state === 'Pressed') runShortcutAction(id, actions)
      })
    } catch (error) {
      failed.push(id)
      log.warn(`global shortcut ${accelerator} unavailable:`, error)
    }
    if (current !== generation) return
  }
  systemShortcutFailures.value = failed
}

export function clearSystemShortcuts(): Promise<void> {
  return replaceShortcuts()
}
