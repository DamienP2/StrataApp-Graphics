// An HTML5 output page is reached through Strata Core's relay without
// signing in (`[relay] public = ["/output/", …]` in strata-app.toml): what
// it reads of the API goes by `/output/_/…`, the only part of it the relay
// lets through without a session (the server maps it back, read-only).
// The HTML5 MOS plugin (`/mos/plugin?key=pcg_…`) likewise reads by
// `/mos/_/…`, with its API key (crates/cg-server/src/guard.rs); without a
// key (inside Strata Newsroom, signed in to the Core) it reads the API as
// any page, with the person's session.

export const onOutputPage = location.pathname.startsWith('/output/');
export const onMosPage = location.pathname.startsWith('/mos/');

/** The API key of the MOS plugin (`?key=`). */
const mosKey = onMosPage ? new URLSearchParams(location.search).get('key') : null;

/** Public through the relay as they are (the relay never says who is signed in there). */
export const PUBLIC = ['/api/fonts/file/', '/api/qr', '/api/v1/'];

/** The address of an API read (`/api/…`, `/ws`) as this page may reach it. */
export function apiUrl(url: string): string {
  // Without a key (opened by a newsroom of the same Core, Strata Newsroom): the person's session.
  if (onMosPage) return mosKey && url.startsWith('/api/') && !PUBLIC.some((p) => url.startsWith(p)) ? `/mos/_${url}` : url;
  if (!onOutputPage) return url;
  return url.startsWith('/api/') || url === '/ws' || url.startsWith('/ws?') ? `/output/_${url}` : url;
}

if (onOutputPage || onMosPage) {
  const fetch0 = window.fetch.bind(window);
  window.fetch = (input: RequestInfo | URL, init?: RequestInit) => {
    if (typeof input !== 'string') return fetch0(input, init);
    const url = apiUrl(input);
    if (mosKey && url.startsWith('/mos/_/')) {
      const headers = new Headers(init?.headers);
      if (!headers.has('Authorization')) headers.set('Authorization', `Bearer ${mosKey}`);
      init = { ...init, headers };
    }
    return fetch0(url, init);
  };
}
