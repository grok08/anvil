export type FetchLike = (
  input: string | URL | Request,
  init?: RequestInit,
) => Promise<Response>;

export function createHeaderEnforcingFetch(
  baseFetch: FetchLike,
  enforcedHeaders: Record<string, string>,
): typeof globalThis.fetch {
  const wrapped: FetchLike = (input, init) => {
    const merged = new Headers(
      input instanceof Request ? input.headers : undefined,
    );
    if (init?.headers) {
      new Headers(init.headers).forEach((value, key) => {
        merged.set(key, value);
      });
    }
    for (const [key, value] of Object.entries(enforcedHeaders)) {
      merged.set(key, value);
    }
    return baseFetch(input, {
      ...init,
      headers: merged,
    });
  };

  return Object.assign(wrapped, {
    preconnect: globalThis.fetch.preconnect.bind(globalThis.fetch),
  });
}
