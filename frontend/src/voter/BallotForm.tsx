import { useEffect, useRef, useState } from "react";
import type { ReceivedState } from "../lib/live";
import type { Ballot } from "../lib/types";
import { Button } from "../ui/Button";
import { Dialog } from "../ui/Dialog";
import { Note, Screen } from "./Screen";

/** Display only: the server's deadline is the one that counts. */
function Countdown({ live }: { live: ReceivedState }) {
  const [now, setNow] = useState(() => performance.now());
  useEffect(() => {
    const timer = window.setInterval(() => setNow(performance.now()), 500);
    return () => window.clearInterval(timer);
  }, []);
  const left = Math.max(
    0,
    Math.ceil((live.remaining_ms - Math.max(0, now - live.received_at)) / 1000),
  );
  return (
    <span className="tabular-nums">
      {String(Math.floor(left / 60)).padStart(2, "0")}:{String(left % 60).padStart(2, "0")} left.
    </span>
  );
}

/** Choose one, then review. Nothing leaves the phone until "Send my vote". */
export function BallotForm({
  ballot,
  live,
  error,
  onSend,
}: {
  ballot: Ballot;
  live: ReceivedState;
  error: string;
  onSend: (choice: number) => void;
}) {
  const [choice, setChoice] = useState<number | null>(null);
  const [reviewing, setReviewing] = useState(false);
  const [missing, setMissing] = useState(false);
  const options = [...ballot.candidates, { id: 0, name: "Abstain" }];
  const chosen = options.find((option) => option.id === choice);
  const paused = live.phase !== "open";
  // Sending cannot be undone, so the dialog opens with "Change" focused.
  const change = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    if (reviewing) change.current?.focus();
  }, [reviewing]);

  return (
    <Screen
      title={ballot.position_title}
      lead={
        <>
          {ballot.stage_label}. Tap one name. {!paused && <Countdown live={live} />}
        </>
      }
    >
      <form
        noValidate
        className="grid gap-4"
        onSubmit={(event) => {
          event.preventDefault();
          if (chosen) setReviewing(true);
          else setMissing(true);
        }}
      >
        <fieldset className="grid gap-3">
          <legend className="sr-only">Choose one</legend>
          {options.map((option) => (
            <label
              key={option.id}
              className="flex cursor-pointer items-center gap-4 rounded-lg border-2 border-divider p-4 has-checked:border-secondary has-checked:bg-surface has-focus-visible:outline-3 has-focus-visible:outline-secondary"
            >
              <input
                type="radio"
                name="choice"
                className="peer sr-only"
                checked={choice === option.id}
                onChange={() => {
                  setChoice(option.id);
                  setMissing(false);
                }}
              />
              <span
                aria-hidden="true"
                className="h-5 w-8 shrink-0 rounded-[50%] border-2 border-line peer-checked:border-ink peer-checked:bg-ink"
              />
              <span className="min-w-0 grow break-words">
                <b className="block text-lg">{option.name}</b>
                {option.id === 0 && <span className="text-muted">Choose nobody</span>}
              </span>
              <span
                aria-hidden="true"
                className="hidden font-semibold text-secondary peer-checked:inline"
              >
                ✓ Selected
              </span>
            </label>
          ))}
        </fieldset>
        {paused && <Note tone="warn">Voting is paused. Please wait for the operator.</Note>}
        {missing && <Note>Choose a name or Abstain first.</Note>}
        {error && <Note>{error}</Note>}
        <Button type="submit" className="w-full text-lg" disabled={paused}>
          Continue
        </Button>
      </form>
      <Dialog
        open={reviewing && !paused}
        title="You chose"
        onClose={() => setReviewing(false)}
        actions={
          <div className="grid w-full gap-2">
            <Button onClick={() => chosen && onSend(chosen.id)}>Send my vote</Button>
            <Button ref={change} variant="secondary" onClick={() => setReviewing(false)}>
              Change
            </Button>
          </div>
        }
      >
        <p className="text-2xl font-bold break-words">{chosen?.name}</p>
        <p>You cannot change this after sending.</p>
      </Dialog>
    </Screen>
  );
}
