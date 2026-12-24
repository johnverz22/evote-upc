import { useEffect, useState } from "react";
import { useLiveState } from "../lib/live";
import { ResultCard, type PublicResult } from "../ui/ResultCard";

/** The projector screen. Text scales with the window. */
export default function Display() {
  const state = useLiveState();
  const [now, setNow] = useState(() => performance.now());
  useEffect(() => {
    const timer = window.setInterval(() => setNow(performance.now()), 500);
    return () => window.clearInterval(timer);
  }, []);

  const result = state?.result as PublicResult | null | undefined;
  const open = state?.phase === "open";
  const left = state ? Math.ceil(Math.max(0, state.remaining_ms - (open ? Math.max(0, now - state.received_at) : 0)) / 1000) : 0;

  return (
    <main className="mx-auto grid min-h-dvh max-w-[90vw] content-center gap-6 p-6 text-center text-[clamp(1rem,2.5vw,2.5rem)]">
      {state?.election && <p className="text-muted">{state.election}</p>}
      {result ? (
        <ResultCard result={result} />
      ) : state?.position_title ? (
        <>
          <h1 className="text-[2em] font-bold">{state.position_title}</h1>
          <p>{state.stage_label}</p>
          {open ? (
            <p className="text-[4em] font-bold tabular-nums">
              {Math.floor(left / 60)}:{String(left % 60).padStart(2, "0")}
            </p>
          ) : (
            <p className="text-[1.5em] font-bold">{state.phase === "paused" ? "Voting is paused" : "Voting is closed"}</p>
          )}
        </>
      ) : (
        <h1 className="text-[2em] font-bold">{state ? "Waiting for the next position" : "Connecting…"}</h1>
      )}
    </main>
  );
}
