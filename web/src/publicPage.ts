// An HTML5 output page is reached through Strata Core's relay without
// signing in (`[relay] public = ["/output/", …]` in strata-app.toml): what
// it reads of the API goes by `/output/_/…`, the only part of it the relay
// lets through without a session (the server maps it back, read-only).

export const onOutputPage = location.pathname.startsWith('/output/');

/** The address of an API read (`/api/…`, `/ws`) as this page may reach it. */
export function apiUrl(url: string): string {
  if (!onOutputPage) return url;
  return url.startsWith('/api/') || url === '/ws' || url.startsWith('/ws?') ? `/output/_${url}` : url;
}

if (onOutputPage) {
  const fetch0 = window.fetch.bind(window);
  window.fetch = (input: RequestInfo | URL, init?: RequestInit) =>
    fetch0(typeof input === 'string' ? apiUrl(input) : input, init);
}
