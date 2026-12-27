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
const user = { id: 'u1', username: 'admin', displayName: 'Admin', rights: [...manifest.matchAll(/^id = "(graphics\.[a-z.]+)"/gm)].map((m) => m[1]), projects: null, channels: null, disabled: false, lang: 'fr', theme: 'dark' };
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
async function open(browser, base, layout, embedded = false, change = () => {}) {
  const cfg = config();
  change(cfg);
  const routes = {
    '/api/auth/state': { needsSetup: false, user, serverName: 'Graphics', publicOutputs: true, cockpit: null },
    '/api/system': () => ({ version: '0', dataDir: '/', uptimeSecs: 1, timezone: 'Europe/Paris', config: cfg }),
    '/api/outputs/status': { ch1: { 'o-ndi': { ok: true, message: '' } } },
    '/api/core/sources': { sources: [1, 2].map((n) => ({ key: `ndi:cam${n}`, label: `Caméra ${n}`, kind: 'ndi', settling: false, disconnected: false })) },
    '/api/core/destinations': { destinations: [{ id: 'ndi:pgm', name: 'NDI PGM', kind: 'ndi', enabled: true, source: 'x', url: '' }, { id: 'st1', name: 'Stream', kind: 'stream', enabled: true, source: '', url: 'srt://x' }] },
    '/api/channels/ch1/status': { health: { frames } },
    '/api/inputs': () => (cfg.live ?? []).map((id) => ({ id, name: id, kind: 'core', live: true, message: '', width: 1920, height: 1080, fps: 25 })),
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
  return { page, frame, errors, cfg };
}

/** Chooses a source in the add menu, open. */
const pickSource = async (page, label) => {
  await page.locator('.oc-add-root').getByText('Source').first().hover();
  await page.locator('.oc-add-menu button').filter({ hasText: label }).last().click();
  await saved(page);
};
/** The change saved (250 ms after it). */
const saved = (page) => page.waitForTimeout(700);
/** From the output port of a node to another node, by the mouse. */
const wireTo = async (page, from, to) => {
  const a = await page.locator(`[data-node="${from}"] .oc-port.out`).boundingBox();
  const b = await page.locator(`[data-node="${to}"]`).boundingBox();
  await page.mouse.move(a.x + a.width / 2, a.y + a.height / 2);
  await page.mouse.down();
  await page.mouse.move(b.x + 60, b.y + 25, { steps: 5 });
  await page.mouse.up();
  await saved(page);
};
const under = (cfg) => {
  const { sources, background, graphicsOnly } = cfg.channels[0];
  return JSON.stringify({ sources, background, graphicsOnly });
};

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
  // A source added between the program and its formats goes under the graphics, however it is
  // added, whatever an older one left behind.
  {
    const none = (c) => ['sources', 'background'].forEach((k) => delete c.channels[0][k]);
    const add = {
      'the « + » of the program': (page) => page.locator('[data-node="program"] .oc-plus').click(),
      'a right click on the canvas': async (page) => {
        const p = await page.locator('[data-node="program"]').boundingBox();
        await page.mouse.click(p.x + p.width + 30, p.y + p.height + 90, { button: 'right' });
      },
    };
    const from = {
      'nothing before': none,
      'a source gone from the Core': (c) => Object.assign(c.channels[0], { sources: ['old'], background: 'old', graphicsOnly: ['main', 'vertical'] }),
      'a source taken off the canvas': (c) => (none(c), Object.assign(c.channels[0], { background: 'old', graphicsOnly: ['main'] })),
    };
    for (const [how, press] of Object.entries(add))
      for (const [state, change] of Object.entries(from)) {
        const { page, cfg, errors } = await open(browser, base, undefined, false, change);
        await press(page);
        await pickSource(page, 'Caméra 1');
        const ch = cfg.channels[0];
        check(ch.background === 'input-1' && ch.sources.includes('input-1') && !ch.graphicsOnly, `${how}, ${state}: under the graphics ${under(cfg)}`);
        const text = await page.locator('[data-node="src:input-1"]').innerText();
        check(/Pas de signal/.test(text) && !(await page.locator('[data-node="src:input-1"].loose').count()), `${how}, ${state}: wired, its state said (${text.replace(/\n+/g, ' · ')})`);
        check((await wires(page)).length >= 6, `${how}, ${state}: its wires are drawn`);
        check(!errors.length, `no error in the page ${errors.join(' | ')}`);
        await page.close();
      }
  }

  // A second source waits until it is wired; a wire from the program puts it under; the formats
  // fed the graphics only stay so. A source removed leaves nothing behind.
  {
    const { page, cfg } = await open(browser, base, undefined, false, (c) => {
      c.channels[0].graphicsOnly = ['vertical'];
      c.live = ['input-1'];
    });
    check(/Sous les graphiques/.test(await page.locator('[data-node="src:input-1"]').innerText()), 'a source with a picture: « Sous les graphiques »');
    await page.locator('[data-node="program"] .oc-plus').click();
    await pickSource(page, 'Caméra 2');
    const id = cfg.channels[0].sources[1];
    check(cfg.channels[0].background === 'input-1' && cfg.channels[0].sources.length === 2, `a second source: the first stays under ${under(cfg)}`);
    await wireTo(page, 'program', `src:${id}`);
    check(cfg.channels[0].background === id && String(cfg.channels[0].graphicsOnly) === 'vertical', `a wire from the program: under the graphics ${under(cfg)}`);
    await wireTo(page, 'src:input-1', 'pic:vertical');
    check(cfg.channels[0].background === 'input-1' && !cfg.channels[0].graphicsOnly, `a wire from a source to a format: over that source ${under(cfg)}`);
    await wireTo(page, 'program', 'pic:vertical');
    check(String(cfg.channels[0].graphicsOnly) === 'vertical', `a wire from the program to a format: graphics only ${under(cfg)}`);
    await page.locator('[data-node="src:input-1"] .oc-node-head').click();
    await page.locator('.oc-inspector, .inspector, aside').getByRole('button', { name: /Retirer|Supprimer/ }).first().click();
    await saved(page);
    check(under(cfg) === JSON.stringify({ sources: [id] }), `the source under removed: nothing left behind ${under(cfg)}`);
    await page.close();
  }

  // An HTML5 page: the source in place of its transparency, not on a page with a colour of its
  // own, nor in a format fed the graphics only.
  {
    const shot = await browser.newPage({ viewport: { width: 64, height: 36 } });
    await shot.setContent('<body style="margin:0;background:rgb(180,30,30)">');
    const jpeg = await shot.screenshot({ type: 'jpeg', quality: 95 });
    await shot.close();
    const mjpeg = Buffer.concat([Buffer.from(`--frame\r\nContent-Type: image/jpeg\r\nContent-Length: ${jpeg.length}\r\n\r\n`), jpeg, Buffer.from('\r\n')]);
    const seen = async (path, change = {}) => {
      const page = await browser.newPage({ viewport: { width: 640, height: 360 } });
      await page.route('**/api/**', (r) => (r.request().url().includes('/api/inputs/input-1/live.mjpeg') ? r.fulfill({ status: 200, contentType: 'multipart/x-mixed-replace; boundary=frame', body: mjpeg }) : r.fulfill({ status: 200, contentType: 'application/json', body: '[]' })));
      const html5 = [
        { path: 'canal-1', picture: 'main', background: '' },
        { path: 'canal-1/vert', picture: 'main', background: '#00b140' },
        { path: 'canal-1/9-16', picture: 'vertical', background: '' },
      ];
      const ch = { id: 'ch1', name: 'Canal 1', width: 1920, height: 1080, frameRate: { num: 25, den: 1 }, projectId: null, slateStyle: 'custom', slate: '', outputs: [], html5, renditions: [{ id: 'vertical', name: '9:16', width: 1080, height: 1920, slateStyle: 'custom', slate: '' }], background: 'input-1', graphicsOnly: ['vertical'], ...change };
      await page.routeWebSocket(/\/ws/, (ws) => ws.send(JSON.stringify({ type: 'hello', channels: [ch], projects: [], timezone: 'Europe/Paris', serverTime: Date.now() })));
      await page.goto(`${base}/output/${path}`);
      await page.waitForTimeout(1500);
      const n = await page.locator('img[data-live-under]').count();
      if (n && shots) await page.screenshot({ path: `${shots}/page-html5.png` });
      await page.close();
      return n;
    };
    check((await seen('canal-1')) === 1, 'HTML5 page: the source under the graphics');
    check((await seen('canal-1', { background: undefined })) === 0, 'HTML5 page, no source: transparent');
    check((await seen('canal-1/vert')) === 0, 'HTML5 page with a colour: the colour');
    check((await seen('canal-1/9-16')) === 0, 'HTML5 page of a format fed the graphics only: transparent');
  }
} finally {
  await browser.close();
  await server.close();
}
if (failures) {
  console.error(`${failures} failed`);
  process.exit(1);
}
