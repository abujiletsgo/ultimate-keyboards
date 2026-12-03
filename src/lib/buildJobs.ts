/**
 * Builds in flight, one per config repo.
 *
 * A build takes minutes, and the Build tab is unmounted as soon as another tab is opened. The
 * build carried on, but the tab that came back knew nothing of it: it offered Build again (a
 * second build of the same commit, both writing the same firmware folder) and never showed
 * how the first one ended. The job lives here instead, outside any component.
 */
import type { BuildStep } from './buildFlow'

export interface BuildJob {
  running: boolean
  /** the step a running build is on */
  step: BuildStep | null
  /** why the last build of this repo failed; cleared when the next one starts */
  error: string | null
}

const IDLE: BuildJob = { running: false, step: null, error: null }
const jobs = new Map<string, BuildJob>()
const listeners = new Set<() => void>()

function set(repo: string, job: BuildJob): void {
  if (job === IDLE) jobs.delete(repo)
  else jobs.set(repo, job)
  for (const listener of [...listeners]) listener()
}

/** The job of `repo`: the same object until it changes, so it can back `useSyncExternalStore`. */
export function buildJob(repo: string): BuildJob {
  return jobs.get(repo) ?? IDLE
}

export function onBuildJobChange(listener: () => void): () => void {
  listeners.add(listener)
  return () => { listeners.delete(listener) }
}

/** Run `work` as the one build of `repo`. A second call while it runs is refused. */
export async function runBuildJob<T>(repo: string, work: (onStep: (step: BuildStep) => void) => Promise<T>): Promise<T> {
  if (buildJob(repo).running) throw new Error('This config is already being built.')
  set(repo, { running: true, step: null, error: null })
  try {
    const result = await work(step => set(repo, { running: true, step, error: null }))
    set(repo, IDLE)
    return result
  } catch (e) {
    set(repo, { running: false, step: null, error: String(e instanceof Error ? e.message : e) })
    throw e
  }
}

/** Forget the last failure (the user asked for a fresh look at the repo). */
export function clearBuildError(repo: string): void {
  const job = buildJob(repo)
  if (!job.running && job.error !== null) set(repo, IDLE)
}
