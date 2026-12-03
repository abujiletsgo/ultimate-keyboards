// The Build tab inside the real keyboard screen (tests/visual/build-panel-fixture.tsx), in a
// browser: a build that is running is still there after another tab was opened and cannot be
// started twice, and a build that failed says why, also when it failed while another tab was
// open. Coming back to the tab draws what the app already read, not placeholders. Starts its own vite (real Tauri plugins over mocked IPC) unless VISUAL_BASE_URL is set.
//   PLAYWRIGHT_MODULE=/path/to/playwright/index.mjs node tests/visual/build-panel.mjs
import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { mkdir, writeFile } from 'node:fs/promises'
import { fileURLToPath } from 'node:url'
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE || 'playwright')
const root = fileURLToPath(new URL('../..', import.meta.url))
const out = process.env.VISUAL_OUTPUT || '/tmp/uk-build-panel'
await mkdir(out, { recursive: true })

let vite = null
let base = process.env.VISUAL_BASE_URL
if (!base) {
  const port = process.env.VISUAL_PORT || '5188'
  base = `http://127.0.0.1:${port}`
  vite = spawn(process.execPath, ['node_modules/vite/bin/vite.js', '--host', '127.0.0.1', '--port', port, '--strictPort'], { cwd: root, env: { ...process.env, TAURI_ENV_PLATFORM: 'darwin' }, stdio: 'ignore' })
  const gone = new Promise((_, reject) => vite.once('exit', code => reject(new Error(`vite stopped (exit ${code}): is port ${port} taken?`))))
  const up = (async () => { for (;;) { try { await fetch(base); return } catch { await new Promise(r => setTimeout(r, 200)) } } })()
  await Promise.race([up, gone, new Promise((_, reject) => setTimeout(() => reject(new Error('vite did not start within 30 s')), 30_000))])
}

const FAILED = 'The build for bbbbbbb failed. Open the run on GitHub for the error.'
const results = []
let browser = null
try {
  browser = await chromium.launch({ headless: true })
  for (const [w, h] of [[800, 600], [1280, 900]]) {
    const page = await browser.newPage({ viewport: { width: w, height: h }, reducedMotion: 'reduce' })
    const errors = []; page.on('pageerror', e => errors.push(String(e)))
    // BUILD_PANEL_MODULE=/src/…/Other.tsx runs the same steps against another version of the panel.
    if (process.env.BUILD_PANEL_MODULE) {
      await page.route('**/src/components/Keyboard/BuildPanel.tsx*', async route => {
        const other = await route.fetch({ url: base + process.env.BUILD_PANEL_MODULE })
        await route.fulfill({ response: other })
      })
    }
    await page.goto(`${base}/tests/visual/build-panel-fixture.html`)
    const tab = name => page.getByRole('tab', { name, exact: true })
    const button = name => page.getByRole('button', { name, exact: true })
    const steer = change => page.evaluate(c => Object.assign(window.__build, c), change)
    const seen = () => page.evaluate(() => ({ ...window.__build }))
    const refreshed = () => page.waitForFunction(() => [...document.querySelectorAll('button')].some(b => b.textContent.trim() === 'Refresh' && !b.disabled))
    const alert = page.getByRole('alert').filter({ hasText: FAILED })
    const shot = name => page.screenshot({ path: `${out}/${name}-${w}.png` })
    const placeholders = () => page.evaluate(() => [...document.querySelectorAll('.skeleton')].filter(e => e.getClientRects().length > 0).length)

    await tab('Keymap').waitFor()
    // Reads take a moment from here on. The first visit has nothing to draw yet, which also
    // proves that the checks further down can see a placeholder.
    await steer({ delay: 150 })
    await tab('Build').click()
    await page.waitForFunction(() => [...document.querySelectorAll('.skeleton')].some(e => e.getClientRects().length > 0), null, { polling: 'raf', timeout: 2000 })
    await page.getByText('The config on screen has changes that are not built yet.').waitFor()
    await refreshed()
    await shot('ready')

    // 1. A running build, another tab, and back.
    await button('Build').click()
    const running = page.getByRole('status').filter({ hasText: 'GitHub is building bbbbbbb (in progress)' })
    await running.waitFor()
    await tab('Keymap').click()
    await button('Refresh').waitFor({ state: 'detached' })
    await tab('Build').click()
    assert.equal(await placeholders(), 0, `${w}: back on the tab, what was already read is drawn at once`)
    await running.waitFor({ timeout: 3000 })
    assert.equal(await button('Building…').isDisabled(), true, `${w}: Build is not offered again while the build runs`)
    assert.equal(await button('Refresh').isDisabled(), true, `${w}: Refresh waits for the build`)
    assert.equal((await seen()).pushes, 1, `${w}: one push`)
    await shot('running-after-tab-switch')

    // 2. It fails while another tab is open; the reason is there on the way back.
    await tab('Keymap').click()
    await steer({ run: 'failure', answered: null })
    await page.waitForFunction(() => window.__build.answered === 'failure', null, { timeout: 20_000 })
    await tab('Build').click()
    assert.equal(await placeholders(), 0, `${w}: back on the tab after the failure, no placeholders`)
    await alert.waitFor({ timeout: 3000 })
    await refreshed()
    assert.equal(await alert.isVisible(), true, `${w}: the reason outlives the refresh`)
    assert.equal(await button('Build').isEnabled(), true, `${w}: Build is offered again after a failure`)
    await shot('failed-while-away')

    // 3. It fails with the Build tab open: the refresh that follows must not wipe the reason.
    await button('Refresh').click()
    await alert.waitFor({ state: 'detached' })
    await refreshed()
    await button('Build').click()
    await alert.waitFor({ timeout: 5000 })
    await refreshed()
    await page.waitForTimeout(300)
    assert.equal(await alert.isVisible(), true, `${w}: a failed build says why`)
    assert.equal((await seen()).pushes, 2, `${w}: two builds so far`)
    await shot('failed')

    // 4. A build that works: the firmware of that commit is offered for flashing.
    await steer({ run: 'success' })
    await button('Build').click()
    await page.getByText('Firmware matches the config on screen').waitFor({ timeout: 5000 })
    assert.equal(await alert.count(), 0, `${w}: the old failure is gone once a build passed`)
    assert.equal(await button('Flash').count(), 2, `${w}: both halves can be flashed`)
    await shot('built')

    const sw = await page.evaluate(() => document.documentElement.scrollWidth)
    assert.ok(sw <= w, `${w}: horizontal overflow ${sw}px`)
    assert.deepEqual(errors, [], `${w}: page errors`)
    results.push({ width: w, ...(await seen()), scrollWidth: sw })
    await page.close()
  }
  await writeFile(`${out}/results.json`, JSON.stringify(results, null, 2))
  console.log(`build tab: ${results.length} widths passed ${JSON.stringify(results)}`)
} finally {
  if (browser) await browser.close()
  if (vite) vite.kill()
}
