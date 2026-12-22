import assert from 'node:assert/strict';
import test from 'node:test';
import { placeSource, putUnder, removeSource, setGraphicsOnly, underOf } from '../src/outputs/under.ts';

type Ch = { sources?: string[]; background?: string | null; graphicsOnly?: string[] };

test('a source placed goes under the graphics when none does', () => {
  const ch: Ch = {};
  placeSource(ch, 'a', ['a', 'b']);
  assert.deepEqual(ch, { sources: ['a'], background: 'a' });
  // A second one waits: the first stays under.
  placeSource(ch, 'b', ['a', 'b']);
  assert.deepEqual(ch, { sources: ['a', 'b'], background: 'a' });
});

test('a background no longer there keeps no source out', () => {
  // Its input gone from the Core.
  const gone: Ch = { sources: ['old'], background: 'old', graphicsOnly: ['main'] };
  assert.equal(underOf(gone, ['a']), null);
  placeSource(gone, 'a', ['a']);
  assert.equal(gone.background, 'a');
  assert.equal(gone.graphicsOnly, undefined);
  // Its input there, but taken off the canvas.
  const off: Ch = { background: 'old' };
  placeSource(off, 'a', ['a', 'old']);
  assert.equal(off.background, 'a');
});

test('a source removed leaves nothing behind', () => {
  const ch: Ch = { sources: ['a', 'b'], background: 'a', graphicsOnly: ['vertical'] };
  removeSource(ch, 'a');
  assert.deepEqual(ch, { sources: ['b'] });
  // Another one than the one under: nothing changes under.
  const two: Ch = { sources: ['a', 'b'], background: 'a', graphicsOnly: ['vertical'] };
  removeSource(two, 'b');
  assert.deepEqual(two, { sources: ['a'], background: 'a', graphicsOnly: ['vertical'] });
  removeSource(two, 'a');
  assert.deepEqual(two, {});
});

test('a format fed the graphics only stays so when the source under changes', () => {
  const ch: Ch = { sources: ['a', 'b'], background: 'a' };
  setGraphicsOnly(ch, 'vertical', true);
  setGraphicsOnly(ch, 'vertical', true);
  putUnder(ch, 'b', ['a', 'b']);
  assert.deepEqual(ch, { sources: ['a', 'b'], background: 'b', graphicsOnly: ['vertical'] });
  setGraphicsOnly(ch, 'vertical', false);
  assert.deepEqual(ch, { sources: ['a', 'b'], background: 'b' });
});
