import type { ChannelConfig } from './types';

// The source under a channel's graphics (`background`): one of its placed sources, an input
// that is still there. A `background` left by a source since gone counts for none.

type Ch = Pick<ChannelConfig, 'sources' | 'background' | 'graphicsOnly'>;

/** The source under the graphics, null when none (or one no longer there). `inputs`: the ids of the live inputs. */
export const underOf = (ch: Ch, inputs: readonly string[]): string | null => (ch.background && inputs.includes(ch.background) && (ch.sources ?? []).includes(ch.background) ? ch.background : null);

/** No source under the graphics: the formats fed the graphics only are no longer told apart. */
export const clearUnder = (ch: Ch) => {
  delete ch.background;
  delete ch.graphicsOnly;
};

/** Puts `id` (a placed source) under the graphics. A first source goes under every format; one taking the place of another keeps the formats fed the graphics only. */
export const putUnder = (ch: Ch, id: string, inputs: readonly string[]) => {
  if (!underOf(ch, inputs)) clearUnder(ch);
  ch.background = id;
};

/** Places a source on the canvas; its video goes under the graphics when none does. */
export const placeSource = (ch: Ch, id: string, inputs: readonly string[]) => {
  if (!(ch.sources ?? []).includes(id)) ch.sources = [...(ch.sources ?? []), id];
  if (!underOf(ch, inputs)) putUnder(ch, id, inputs);
};

/** Takes a source off the canvas. */
export const removeSource = (ch: Ch, id: string) => {
  ch.sources = (ch.sources ?? []).filter((x) => x !== id);
  if (!ch.sources.length) delete ch.sources;
  if (!ch.background || ch.background === id) clearUnder(ch);
};

/** Feeds a format the graphics only, or (`only` false) the graphics over the source. */
export const setGraphicsOnly = (ch: Ch, picture: string, only: boolean) => {
  const rest = (ch.graphicsOnly ?? []).filter((x) => x !== picture);
  if (only) rest.push(picture);
  if (rest.length) ch.graphicsOnly = rest;
  else delete ch.graphicsOnly;
};
