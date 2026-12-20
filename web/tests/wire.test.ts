// node --test: the wires of the output canvas (src/outputs/wire.ts).
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { wirePath } from '../src/outputs/wire.ts';

/** The numbers of a path made of one move and one cubic Bézier, else null. */
const cubic = (d: string) => {
  const m = /^M(-?[\d.]+),(-?[\d.]+) C(-?[\d.]+),(-?[\d.]+) (-?[\d.]+),(-?[\d.]+) (-?[\d.]+),(-?[\d.]+)$/.exec(d);
  return m ? m.slice(1).map(Number) : null;
};

const cases: [string, { x: number; y: number }, { x: number; y: number }][] = [
  ['to the right', { x: 0, y: 0 }, { x: 300, y: 120 }],
  ['to the right, level', { x: 0, y: 50 }, { x: 300, y: 50 }],
  ['close', { x: 0, y: 0 }, { x: 20, y: 200 }],
  ['stacked', { x: 232, y: 27 }, { x: 0, y: 300 }],
  ['to the left, above', { x: 600, y: 400 }, { x: 100, y: 40 }],
  ['to the left, level', { x: 600, y: 80 }, { x: 100, y: 80 }],
];

for (const [name, a, b] of cases)
  test(`one smooth curve: ${name}`, () => {
    const d = wirePath(a, b);
    assert.doesNotMatch(d, /[HVQLA]/, 'no straight segments nor rounded corners');
    const n = cubic(d);
    assert.ok(n, `one cubic Bézier: ${d}`);
    const [x1, y1, c1x, c1y, c2x, c2y, x2, y2] = n;
    assert.deepEqual([x1, y1, x2, y2], [a.x, a.y, b.x, b.y]);
    // Out of the output port to the right, into the input port from the left.
    assert.equal(c1y, y1);
    assert.equal(c2y, y2);
    assert.ok(c1x > x1 && c2x < x2, d);
  });

test('the further the input, the wider the curve', () => {
  const near = cubic(wirePath({ x: 0, y: 0 }, { x: 100, y: 0 }))!;
  const far = cubic(wirePath({ x: 0, y: 0 }, { x: 600, y: 0 }))!;
  assert.ok(far[2] - far[0] > near[2] - near[0]);
});
