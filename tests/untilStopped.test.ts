import { describe, expect, test } from 'bun:test'
import { untilStopped } from '../src/lib/untilStopped'

/** A subscription whose unsubscribe function arrives when the test says so. */
function deferred() {
  let unsubscribed = 0
  let resolve!: () => void
  let reject!: (e: Error) => void
  const promise = new Promise<() => void>((res, rej) => {
    resolve = () => res(() => { unsubscribed++ })
    reject = rej
  })
  return { subscribe: () => promise, resolve, reject, unsubscribed: () => unsubscribed }
}

const settle = () => new Promise(r => setTimeout(r, 0))

describe('untilStopped', () => {
  // The Settings toggle kept its listener for good when it was closed before the subscription arrived.
  test('a subscription that arrives after the stop is dropped at once', async () => {
    const d = deferred()
    const stop = untilStopped(d.subscribe)
    stop()
    expect(d.unsubscribed()).toBe(0)
    d.resolve()
    await settle()
    expect(d.unsubscribed()).toBe(1)
  })

  test('a subscription that is already there is dropped by the stop, once', async () => {
    const d = deferred()
    const stop = untilStopped(d.subscribe)
    d.resolve()
    await settle()
    expect(d.unsubscribed()).toBe(0)
    stop()
    stop()
    expect(d.unsubscribed()).toBe(1)
  })

  test('a subscription that fails leaves nothing to stop', async () => {
    const d = deferred()
    const stop = untilStopped(d.subscribe)
    d.reject(new Error('no event system'))
    await settle()
    expect(() => stop()).not.toThrow()
    expect(d.unsubscribed()).toBe(0)
  })
})
