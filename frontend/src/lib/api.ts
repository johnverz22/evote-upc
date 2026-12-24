export class ApiError extends Error {
  readonly status: number;
  readonly code: string;
  /** Seconds from `Retry-After`, when the server sends one. */
  readonly retryAfter: number | null;

  constructor(status: number, code: string, message: string, retryAfter: number | null = null) {
    super(message);
    this.status = status;
    this.code = code;
    this.retryAfter = retryAfter;
  }
}

const TIMEOUT_MS = 20_000;

/** Same-origin JSON request. Cookies carry the session; nothing is stored here. */
export async function api<T>(path: string, body?: unknown): Promise<T> {
  // Weak Wi-Fi can leave a request open for ever. (`AbortSignal.timeout` is
  // missing on older phones.)
  const abort = new AbortController();
  const timer = setTimeout(() => abort.abort(), TIMEOUT_MS);
  try {
    return await request<T>(path, abort.signal, body);
  } finally {
    clearTimeout(timer);
  }
}

async function request<T>(path: string, signal: AbortSignal, body?: unknown): Promise<T> {
  const response = await fetch(path, {
    signal,
    method: body === undefined ? "GET" : "POST",
    credentials: "same-origin",
    cache: "no-store",
    headers: body === undefined ? undefined : { "Content-Type": "application/json" },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  if (!response.ok) {
    const error = await response.json().catch(() => null);
    throw new ApiError(
      response.status,
      error?.code ?? "unknown",
      error?.message ?? "Something went wrong. Please try again.",
      Number(response.headers.get("Retry-After")) || null,
    );
  }
  return (await response.json()) as T;
}
