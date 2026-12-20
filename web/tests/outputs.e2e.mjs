// Video streams (the output canvas) in Chromium, the server's API faked:
// a click on each node selects it, nothing else moves, every wire is one curve.
// node tests/outputs.e2e.mjs (Chromium: npx playwright install chromium)
import { createServer } from 'vite';
import { chromium } from 'playwright';
import { fileURLToPath } from 'node:url';
import { readFileSync } from 'node:fs';
import { createServer as createHttpServer } from 'node:http';

const root = fileURLToPath(new URL('..', import.meta.url));
// What Strata Core's relay passes without saying who is signed in (`[relay] public`).
const manifest = readFileSync(fileURLToPath(new URL('../../strata-app.toml', import.meta.url)), 'utf8');
const publicPaths = JSON.parse(manifest.match(/^public = (\[.*\])$/m)[1]);
const isPublic = (path) => publicPaths.some((p) => path === p.replace(/\/$/, '') || path.startsWith(p.endsWith('/') ? p : `${p}/`));
const shots = process.env.E2E_SHOTS;

const config = () => ({
  name: 'Graphics',
  publicOutputs: true,
  timezone: 'Europe/Paris',
  mos: { projectId: '' },
  inputs: [{ id: 'input-1', name: 'Caméra 1', kind: 'core', coreSource: 'ndi:cam1', url: '', width: 1920, height: 1080, fps: 25, buffer: 2 }],
  channels: [
    {
      id: 'ch1',
      name: 'Canal 1',
      width: 1920,
      height: 1080,
      frameRate: { num: 25, den: 1 },
      sources: ['input-1'],
      background: 'input-1',
      outputs: { core: [{ id: 'o-ndi', name: 'NDI PGM', destination: 'ndi:pgm' }], html5: [{ id: 'html5-1', name: 'Page web', path: 'canal-1', background: '' }] },
      renditions: [{ id: 'vertical', name: '9:16', width: 1080, height: 1920, outputs: { core: [{ id: 'o-str', name: 'Stream', destination: 'st1' }], html5: [] } }],
    },
  ],
});
const user = { id: 'u1', username: 'admin', displayName: 'Admin', role: 'admin', projects: null, channels: null, disabled: false, lang: 'fr', theme: 'dark' };
const frames = { rendered: 1000, renderedLate: 0, renderP50Us: 4000, renderP99Us: 9000, sent: 1000, repeated: 0, skipped: 0, outLateP50Us: 100, outLateP99Us: 300, slipped: 0, queue: 2, renderHistogramMs: [2, 4, 8], renderHistogram: [10, 900, 90, 0], writeOffset: 0, writeOffsetMax: 0, testPattern: false };

let failures = 0;
const check = (ok, what) => {
  console.log(`${ok ? 'ok    ' : 'FAIL  '} ${what}`);
  if (!ok) failures++;
};

/** A page of the Core, on another origin, with the page of Graphics in an iframe (as AppFramePage). */
async function coreHost(src) {
  const server = createHttpServer((_, res) => {
    res.writeHead(200, { 'Content-Type': 'text/html' });
    res.end(`<!doctype html><body style="margin:0;background:#111"><iframe class="core-appframe" src="${src}" title="Flux de sorties" style="border:0;width:100vw;height:100vh"></iframe></body>`);
  });
  await new Promise((ok) => server.listen(0, '127.0.0.1', ok));
  return { server, url: `http://127.0.0.1:${server.address().port}/settings/graphics` };
}

/** `embedded`: as in Strata Core (Settings › Graphics › Output streams), an iframe of
 *  `/outputs?embed=1` on another origin, every request through the relay: a public path
 *  arrives without the person, Graphics answers 401 (no API key). */
async function open(browser, base, layout, embedded = false) {
  const cfg = config();
  const routes = {
    '/api/auth/state': { needsSetup: false, user, serverName: 'Graphics', publicOutputs: true, cockpit: null },
    '/api/system': () => ({ version: '0', dataDir: '/', uptimeSecs: 1, timezone: 'Europe/Paris', config: cfg }),
    '/api/outputs/status': { ch1: { 'o-ndi': { ok: true, message: '' } } },
    '/api/core/sources': { sources: [{ key: 'ndi:cam1', label: 'Caméra 1', kind: 'ndi', settling: false, disconnected: false }] },
    '/api/core/destinations': { destinations: [{ id: 'ndi:pgm', name: 'NDI PGM', kind: 'ndi', enabled: true, source: 'x', url: '' }, { id: 'st1', name: 'Stream', kind: 'stream', enabled: true, source: '', url: 'srt://x' }] },
    '/api/channels/ch1/status': { health: { frames } },
    '/api/inputs': [],
    '/api/me/display': {},
    '/api/learn': { project: null },
    '/api/station': { station: null, channels: [] },
  };
  const page = await browser.newPage({ viewport: { width: 1500, height: 820 } });
  const errors = [];
  page.on('pageerror', (e) => errors.push(e.message));
  await page.route('**/api/**', (r) => {
    const req = r.request();
    const path = new URL(req.url()).pathname;
    if (embedded && isPublic(path)) return r.fulfill({ status: 401, body: 'the key is missing' });
    if (req.method() === 'PUT' && path === '/api/system/config') Object.assign(cfg, JSON.parse(req.postData() ?? '{}'));
    if (req.method() !== 'GET') return r.fulfill({ status: 200, body: '' });
    const body = typeof routes[path] === 'function' ? routes[path]() : routes[path];
    return body === undefined ? r.fulfill({ status: 404, body: '' }) : r.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(body) });
  });
  await page.routeWebSocket(/\/ws/, (ws) => {
    ws.send(JSON.stringify({ type: 'hello', channels: [{ id: 'ch1', name: 'Canal 1', projectId: null }], projects: [], timezone: 'Europe/Paris', serverTime: Date.now() }));
  });
  if (layout) await page.addInitScript((l) => localStorage.setItem('pulse.outputsLayout', JSON.stringify(l)), layout);
  if (embedded) {
    const core = await coreHost(`${base}/outputs?embed=1`);
    await page.goto(core.url);
    page.once('close', () => core.server.close());
  } else await page.goto(`${base}/outputs`);
  const frame = embedded ? page.frameLocator('iframe') : page;
  await frame.locator('[data-node]').first().waitFor({ timeout: 30000 });
  await page.waitForTimeout(500);
  return { page, frame, errors };
}

const places = (page) => page.locator('[data-node]').evaluateAll((ns) => Object.fromEntries(ns.map((n) => [n.dataset.node, `${n.style.left},${n.style.top}`])));
const wires = (page) => page.locator('.oc-wires path').evaluateAll((ps) => ps.map((p) => p.getAttribute('d')));
const oneCurve = (d) => /^M-?[\d.]+,-?[\d.]+ C-?[\d.]+,-?[\d.]+ -?[\d.]+,-?[\d.]+ -?[\d.]+,-?[\d.]+$/.test(d);

const server = await createServer({ root, logLevel: 'error', server: { port: 0, host: '127.0.0.1' } });
await server.listen();
const base = server.resolvedUrls.local[0].replace(/\/$/, '');
const browser = await chromium.launch();
try {
  // Each node, clicked: selected, in the inspector, nothing moves.
  {
    const { page, errors } = await open(browser, base);
    const ids = await page.$$eval('[data-node]', (ns) => ns.map((n) => n.dataset.node));
    check(ids[0] === 'program' && ids.length === 7, `7 nodes, the program first (${ids.join(' ')})`);
    const before = await places(page);
    for (const id of ids) {
      await page.locator(`[data-node="${id}"] .oc-node-head`).click();
      await page.waitForTimeout(250);
      const sel = await page.$$eval('.oc-node.sel', (ns) => ns.map((n) => n.dataset.node));
      check(sel.length === 1 && sel[0] === id, `click on ${id}: selected`);
      check(JSON.stringify(await places(page)) === JSON.stringify(before), `click on ${id}: no node moves`);
    }
    check(!errors.length, `no error in the page ${errors.join(' | ')}`);
    const ds = await wires(page);
    check(ds.length > 0 && ds.every(oneCurve), `every wire is one Bézier curve (${ds.length})`);
    await page.close();
  }

  // Places saved when the sources stood before the program (older versions): the program
  // moved by the mouse moves, the source stays where it is drawn.
  {
    const { page, errors } = await open(browser, base, { ch1: { program: { x: 380, y: 60 }, 'src:input-1': { x: 40, y: 60 } } });
    const before = await places(page);
    const box = await page.locator('[data-node="program"] .oc-node-head').boundingBox();
    await page.mouse.move(box.x + 40, box.y + 10);
    await page.mouse.down();
    await page.mouse.move(box.x + 40, box.y + 130, { steps: 4 });
    await page.mouse.up();
    await page.waitForTimeout(250);
    const after = await places(page);
    check(after['src:input-1'] === before['src:input-1'], `the source stays (${before['src:input-1']} → ${after['src:input-1']})`);
    check(after.program !== before.program, `the program moves (${before.program} → ${after.program})`);
    const ds = await wires(page);
    check(ds.every(oneCurve), 'every wire is one Bézier curve');
    check(!errors.length, `no error in the page ${errors.join(' | ')}`);
    await page.close();
  }

  // Nodes stacked or reversed: still curves.
  {
    const { page } = await open(browser, base, { ch1: { 'o-ndi': { x: 300, y: 500 }, 'o-str': { x: 100, y: 420 } } });
    const ds = await wires(page);
    check(ds.length > 0 && ds.every(oneCurve), `wires back to the left: one curve each (${ds.length})`);
    await page.close();
  }

  // Inside Strata Core: each node clicked, the first one too, the page stays (no « Open Strata
  // Graphics from Strata Core »), even while the statistics are polled.
  {
    const { page, frame, errors } = await open(browser, base, undefined, true);
    const ids = await frame.locator('[data-node]').evaluateAll((ns) => ns.map((n) => n.dataset.node));
    check(ids[0] === 'program' && ids.length === 7, `in the Core: 7 nodes, the program first (${ids.join(' ')})`);
    for (const [i, id] of ids.entries()) {
      await frame.locator(`[data-node="${id}"] .oc-node-head`).click();
      await page.waitForTimeout(i ? 300 : 2500);
      if (shots && !i) await page.screenshot({ path: `${shots}/core-flux-first-node.png` });
      if (!i) check(!!(await frame.getByText('p50 4 ms').count()), 'in the Core, the program: its frames shown');
      const guard = await frame.locator('.no-rights').count();
      const sel = await frame.locator('.oc-node.sel').evaluateAll((ns) => ns.map((n) => n.dataset.node));
      check(!guard && sel.length === 1 && sel[0] === id, `in the Core, click on ${id}: still signed in, selected`);
      if (guard) break;
    }
    check(!errors.length, `no error in the page ${errors.join(' | ')}`);
    await page.close();
  }
} finally {
  await browser.close();
  await server.close();
}
if (failures) {
  console.error(`${failures} failed`);
  process.exit(1);
}
