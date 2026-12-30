/**
 * `address` as a message shows it: scheme, host, port and path, without user info, query or
 * fragment, which may carry credentials. A path with an `@` may be the rest of a password with an
 * unescaped `/`, so it is left out. An address that does not parse is not repeated; `name` says
 * where it came from.
 */
export function shownUrl(address: string, name: string): string {
  const url = URL.parse(address);
  if (url === null || !["http:", "https:"].includes(url.protocol)) return name;
  const path = url.pathname.includes("@") ? "/..." : url.pathname;
  return `${url.origin}${path}`;
}
