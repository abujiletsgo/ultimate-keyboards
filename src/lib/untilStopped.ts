/**
 * Hold a subscription for as long as a component lives.
 *
 * Tauri's `listen` hands back its unsubscribe function later. A component that goes away
 * before then has nothing to call in its cleanup, so the listener (and the state setter it
 * closes over) stays registered for the rest of the session. This returns the cleanup at
 * once and drops the subscription whenever it arrives.
 */
export function untilStopped(subscribe: () => Promise<() => void>): () => void {
  let stopped = false
  let unsubscribe: (() => void) | undefined
  subscribe()
    .then(un => { if (stopped) un(); else unsubscribe = un })
    .catch(() => {})
  return () => {
    stopped = true
    unsubscribe?.()
    unsubscribe = undefined
  }
}
