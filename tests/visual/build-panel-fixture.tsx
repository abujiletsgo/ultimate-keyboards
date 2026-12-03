/**
 * Browser fixture for the Build tab inside the real keyboard screen, with Tauri IPC mocked: a
 * ZMK config repo on GitHub whose build the test steers from outside (window.__build).
 * Needs the real Tauri plugins over the mock: run vite as `TAURI_ENV_PLATFORM=darwin vite`
 * (tests/visual/build-panel.mjs starts it that way).
 */
import { mockIPC } from '@tauri-apps/api/mocks'
import keymap from '../corpus/corne.keymap?raw'
import '../../src/styles/globals.css'
import '../../src/styles/ui.css'

const REPO = '/Users/me/zmk-config'
const KEYMAP = `${REPO}/config/corne.keymap`
const OLD = 'a'.repeat(40)
const NEW = 'b'.repeat(40)
const FIRMWARE = ['corne_left.uf2', 'corne_right.uf2'].map(f => `${REPO}/firmware/${NEW}/${f}`)

/** What GitHub does with the pushed commit, and what the app has asked for so far. */
interface Steer { run: 'in_progress' | 'failure' | 'success'; pushed: boolean; pushes: number; downloads: number; answered: string | null; delay: number }
const steer: Steer = { run: 'in_progress', pushed: false, pushes: 0, downloads: 0, answered: null, delay: 0 }
;(window as unknown as { __build: Steer }).__build = steer

const run = (id: number, sha: string, status: string, conclusion: string | null, displayTitle: string) =>
  ({ databaseId: id, status, conclusion, displayTitle, createdAt: `2026-01-0${id}T00:00:00Z`, updatedAt: `2026-01-0${id}T00:00:00Z`, headSha: sha, url: `https://github.com/me/zmk-config/actions/runs/${id}` })
const enc = (s: string) => Array.from(new TextEncoder().encode(s))

/** Reading the repo and GitHub takes `steer.delay` ms, so a tab that redraws from nothing shows it. */
const READS = new Set(['git_repo_status', 'git_diff_file', 'list_firmware', 'gh_info', 'gh_run_list'])

mockIPC(async (cmd, args: any) => {
  if (steer.delay && READS.has(cmd)) await new Promise(r => setTimeout(r, steer.delay))
  switch (cmd) {
    case 'git_repo_status': return { branch: 'main', ahead: 0, behind: 0, changes: steer.pushed ? [] : [' M config/corne.keymap'], remote: 'origin', github: 'me/zmk-config', head: steer.pushed ? NEW : OLD }
    case 'git_diff_file': return steer.pushed ? '' : '-            &kp A\n+            &kp B\n'
    case 'list_firmware': return steer.downloads > 0 && args.sha === NEW ? FIRMWARE : []
    case 'gh_info': return { available: true, logged_in: true, detail: '' }
    case 'gh_run_list': {
      const done = steer.run !== 'in_progress'
      const mine = steer.pushed ? [run(2, NEW, done ? 'completed' : 'in_progress', done ? steer.run : null, 'Update Corne keymap from Ultimate Keyboards')] : []
      if (args.commit) steer.answered = steer.run
      return JSON.stringify(args.commit ? mine.filter(r => r.headSha === args.commit) : [...mine, run(1, OLD, 'completed', 'success', 'Earlier build')])
    }
    case 'git_commit_push': steer.pushes++; steer.pushed = true; return NEW
    case 'gh_run_download': steer.downloads++; return FIRMWARE
    case 'plugin:fs|read_text_file': if (args.path === KEYMAP) return enc(keymap); throw new Error(`not found: ${args.path}`)
    case 'plugin:fs|exists': return args.path === KEYMAP
    case 'plugin:fs|read_dir': return []
    default: console.warn('unmocked', cmd, args); return null
  }
})

const React = await import('react')
const { createRoot } = await import('react-dom/client')
const { ToastProvider } = await import('../../src/components/ui/Toast')
const KeyboardSection = (await import('../../src/components/Keyboard/KeyboardSection')).default

const layout = { name: 'LAYOUT', keys: Array.from({ length: 42 }, (_, i) => ({ x: i % 12, y: Math.floor(i / 12) })), source: 'kle' } as any
const keyboard = { id: 'corne', name: 'Corne', firmware: 'zmk', repoPath: REPO, keymapPath: KEYMAP, shield: 'corne', layout, pointing: [], createdAt: '' } as any

createRoot(document.getElementById('root')!).render(
  <ToastProvider><div style={{ height: '100vh' }}><KeyboardSection keyboard={keyboard} onEditInSettings={() => {}} /></div></ToastProvider>,
)
