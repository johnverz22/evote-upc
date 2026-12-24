import { useEffect, useState } from "react";
import { api } from "./api";

// `LiveState` is built by hand on the server, so it is not in `types.ts`.

/** The keys of `state_json` in `crates/server/src/live.rs`. */
export interface LiveState {
  version: number;
  phase: string;
  election: string | null;
  position_title: string | null;
  scope: string | null;
  stage: 1 | 2 | null;
  stage_label: string | null;
  remaining_ms: number;
  result: unknown;
}

/** A state and when it arrived (`performance.now()`), for the countdown. */
export type ReceivedState = LiveState & { received_at: number };

const STATE_URL = "/api/session/state";
const EVENTS_URL = "/api/session/events";

/**
 * Live session state over SSE. While the stream is down it polls every 5 to 15
 * seconds and reconnects with a growing wait. A hidden tab holds no stream.
 */
export function useLiveState(): ReceivedState | null {
  const [state, setState] = useState<ReceivedState | null>(null);

  useEffect(() => {
    let stream: EventSource | null = null;
    let pollTimer: number | undefined;
    let retryTimer: number | undefined;
    let backoff = 1000;
    let stopped = false;

    // A lower version is older news. A server restart starts again from a low
    // number, so a new stream's first message is always taken.
    const apply = (next: LiveState, fresh = false) =>
      setState((current) =>
        !fresh && current && next.version < current.version
          ? current
          : { ...next, received_at: performance.now() },
      );

    const stopPolling = () => {
      window.clearTimeout(pollTimer);
      pollTimer = undefined;
    };

    const poll = () => {
      pollTimer = window.setTimeout(
        async () => {
          try {
            apply(await api<LiveState>(STATE_URL), true);
          } catch {
            // Try again on the next round.
          }
          if (!stopped && pollTimer !== undefined) poll();
        },
        5000 + Math.random() * 10000,
      );
    };

    const close = () => {
      stream?.close();
      stream = null;
      window.clearTimeout(retryTimer);
      stopPolling();
    };

    const open = () => {
      close();
      if (document.hidden) return;
      let fresh = true;
      stream = new EventSource(EVENTS_URL);
      stream.onmessage = (event) => {
        backoff = 1000;
        stopPolling();
        try {
          apply(JSON.parse(event.data) as LiveState, fresh);
          fresh = false;
        } catch {
          // A malformed event is replaced by the next one.
        }
      };
      stream.onerror = () => {
        close();
        poll();
        retryTimer = window.setTimeout(open, backoff * (0.5 + Math.random()));
        backoff = Math.min(backoff * 2, 60000);
      };
    };

    open();
    document.addEventListener("visibilitychange", open);
    return () => {
      stopped = true;
      document.removeEventListener("visibilitychange", open);
      close();
    };
  }, []);

  return state;
}
