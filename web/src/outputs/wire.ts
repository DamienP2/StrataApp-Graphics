// The wires of the output canvas (Video streams): one shape for all of them.

export type Point = { x: number; y: number };

/**
 * A wire from an output port (right side of a node) to an input port (left
 * side of another): one smooth Bézier curve leaving and entering
 * horizontally, as the routing of Strata Core draws them. An input further
 * left (nodes stacked or reversed): a loop out to the right and in from the
 * left, still one curve, never straight lines.
 */
export function wirePath(a: Point, b: Point): string {
  const dx = b.x - a.x;
  const c = dx >= 40 ? Math.max(40, dx / 2) : Math.min(120, Math.max(60, Math.abs(b.y - a.y) / 2));
  return `M${a.x},${a.y} C${a.x + c},${a.y} ${b.x - c},${b.y} ${b.x},${b.y}`;
}

/** The output and input ports' height under a node's top. */
export const PORT_Y = 27;
