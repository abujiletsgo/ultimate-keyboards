import { describe, expect, test } from 'bun:test'
import { buildJob, clearBuildError, onBuildJobChange, runBuildJob } from '../src/lib/buildJobs'
import type { BuildStep } from '../src/lib/buildFlow'

/** A build the test finishes by hand. */
function pending<T>() {
  let resolve!: (v: T) => void
  let reject!: (e: Error) => void
  const promise = new Promise<T>((res, rej) => { resolve = res; reject = rej })
  return { promise, resolve, reject }
}

describe('build jobs', () => {
  // Opening another tab unmounted the Build tab; the tab that came back offered Build again
  // while the first build was still running.
  test('a repo has one build at a time, and anyone can see it running', async () => {
    const repo = '/repos/one'
    const work = pending<string>()
    let report!: (s: BuildStep) => void
    const first = runBuildJob(repo, onStep => { report = onStep; return work.promise })
    expect(buildJob(repo)).toEqual({ running: true, step: null, error: null })

    report({ kind: 'pushing' })
    expect(buildJob(repo).step).toEqual({ kind: 'pushing' })
    await expect(runBuildJob(repo, async () => 'second')).rejects.toThrow('already being built')
    expect(buildJob(repo).running).toBe(true)

    work.resolve('done')
    expect(await first).toBe('done')
    expect(buildJob(repo)).toEqual({ running: false, step: null, error: null })
    // Finished: the next build may start.
    expect(await runBuildJob(repo, async () => 'again')).toBe('again')
  })

  // The refresh that followed a build cleared its error in the same breath: a failed build said nothing.
  test('a failed build keeps its reason until the next build or an explicit clear', async () => {
    const repo = '/repos/two'
    await expect(runBuildJob(repo, async () => { throw new Error('The build for abc1234 failed.') })).rejects.toThrow('abc1234')
    expect(buildJob(repo)).toEqual({ running: false, step: null, error: 'The build for abc1234 failed.' })

    const work = pending<void>()
    const next = runBuildJob(repo, () => work.promise)
    expect(buildJob(repo).error).toBeNull()
    work.reject(new Error('still broken'))
    await expect(next).rejects.toThrow('still broken')
    expect(buildJob(repo).error).toBe('still broken')

    clearBuildError(repo)
    expect(buildJob(repo)).toEqual({ running: false, step: null, error: null })
  })

  test('builds of different repos do not block each other, and clearing never stops a running one', async () => {
    const a = pending<void>()
    const runA = runBuildJob('/repos/a', () => a.promise)
    expect(await runBuildJob('/repos/b', async () => 'b')).toBe('b')
    clearBuildError('/repos/a')
    expect(buildJob('/repos/a').running).toBe(true)
    a.resolve()
    await runA
  })

  test('listeners hear every change and stop hearing when removed; the job object is stable in between', async () => {
    const repo = '/repos/three'
    let calls = 0
    const off = onBuildJobChange(() => { calls++ })
    const work = pending<void>()
    const run = runBuildJob(repo, onStep => { onStep({ kind: 'saving' }); return work.promise })
    expect(calls).toBe(2) // started, then the first step
    expect(buildJob(repo)).toBe(buildJob(repo))
    off()
    work.resolve()
    await run
    expect(calls).toBe(2)
  })
})
