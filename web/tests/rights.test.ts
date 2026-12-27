// Les droits que lit la page sont ceux du manifeste (strata-app.toml).
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

const read = (path: string) => readFileSync(new URL(path, import.meta.url), 'utf8');

test('the page reads the rights of the manifest', () => {
  const known = new Set([...read('../../strata-app.toml').matchAll(/^id = "graphics\.([a-z.]+)"/gm)].map((m) => m[1]));
  const store = read('../src/store.ts');
  const list = store.slice(store.indexOf('export const can = {'), store.indexOf('} satisfies'));
  const used = new Set([...list.matchAll(/(?:right|prepares)\('([a-z.]+)'\)/g)].map((m) => m[1]));
  // Sans bouton dans la page : l'accès (sans lui, elle ne s'ouvre pas) et l'export en vidéo (panneau Premiere).
  assert.deepEqual([...used, 'access', 'render'].sort(), [...known].sort());
});
