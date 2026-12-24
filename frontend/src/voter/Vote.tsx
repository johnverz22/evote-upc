import { useQuery } from "@tanstack/react-query";
import { useCallback, useEffect, useRef, useState } from "react";
import { api } from "../lib/api";
import type { ReceivedState } from "../lib/live";
import { newInclusionCode, sealBallot } from "../lib/seal";
import type { Ballot } from "../lib/types";
import { Button } from "../ui/Button";
import { BallotForm } from "./BallotForm";
import { errorText, Note, Screen } from "./Screen";
import {
  clearPending,
  savePending,
  type Pending,
  type Receipt,
  type SavedReceipt,
} from "./storage";
import { submitFailure } from "./submit";

export const BALLOT = ["voter", "ballot"];

/** The ballot of an unlocked voter, and sending it. */
export function Vote({
  live,
  pending,
  setPending,
  message,
  setMessage,
  onReceipt,
  onStatusChange,
}: {
  live: ReceivedState;
  pending: Pending | null;
  setPending: (pending: Pending | null) => void;
  /** Why the last send failed. Held above, so it outlives this screen. */
  message: string;
  setMessage: (message: string) => void;
  onReceipt: (receipt: SavedReceipt) => void;
  onStatusChange: () => Promise<unknown>;
}) {
  const ballot = useQuery({
    queryKey: BALLOT,
    queryFn: () => api<Ballot>("/api/voter/ballot"),
    retry: 1,
    staleTime: Infinity,
    gcTime: 0,
  });
  const [sending, setSending] = useState(false);
  const retry = useRef<number | undefined>(undefined);
  const busy = useRef(false);
  useEffect(() => () => window.clearTimeout(retry.current), []);

  const send = useCallback(
    async (ballot: Pending) => {
      window.clearTimeout(retry.current);
      if (busy.current) return;
      busy.current = true;
      setSending(true);
      setMessage("");
      try {
        const receipt = await api<Receipt>("/api/voter/submit", {
          inclusion_code: ballot.inclusion_code,
          sealed_payload: ballot.sealed_payload,
        });
        if (receipt.inclusion_code !== ballot.inclusion_code)
          throw new Error("receipt for another code");
        clearPending();
        setPending(null);
        onReceipt({ ...receipt, at: Date.now() });
        void onStatusChange();
      } catch (error) {
        const outcome = submitFailure(error, ballot);
        setMessage(outcome.message);
        if (outcome.kind === "retry") {
          const next = { ...ballot, unsure: outcome.unsure };
          setPending(next);
          if (outcome.after !== null) {
            retry.current = window.setTimeout(() => void send(next), outcome.after * 1000);
          }
        } else if (outcome.kind === "unlock") {
          void onStatusChange();
        } else if (!outcome.keepCode) {
          clearPending();
          setPending(null);
        }
      } finally {
        busy.current = false;
        setSending(false);
      }
    },
    [setPending, setMessage, onReceipt, onStatusChange],
  );

  const start = (data: Ballot, choice: number) => {
    let next: Pending;
    try {
      next = {
        session_id: data.session_id,
        inclusion_code: newInclusionCode(),
        sealed_payload: sealBallot(data.session_id, choice, data.public_key),
        unsure: false,
      };
      // Kept before it is sent, so a reload resends the same bytes and code.
      savePending(next);
    } catch {
      setMessage("This browser cannot safely seal and keep your ballot. Ask a helper at the desk.");
      return;
    }
    setPending(next);
    void send(next);
  };

  // A ballot kept from an earlier round is of no use in this one.
  const current = pending && ballot.data && pending.session_id === ballot.data.session_id;

  if (pending && (current || !ballot.data)) {
    return (
      <Screen
        title={sending ? "Sending your vote…" : "Your vote is not confirmed yet"}
        lead="Keep this page open."
      >
        {message && <Note>{message}</Note>}
        <p className="text-muted">
          Your code: <span className="font-mono break-all">{pending.inclusion_code}</span>
        </p>
        <Button className="w-full text-lg" disabled={sending} onClick={() => void send(pending)}>
          Send again
        </Button>
      </Screen>
    );
  }
  if (!ballot.data) {
    return (
      <Screen title="Your ballot">
        {ballot.error ? (
          <>
            <Note tone="warn">{errorText(ballot.error)}</Note>
            <Button onClick={() => void ballot.refetch()}>Try again</Button>
          </>
        ) : (
          <p>Loading…</p>
        )}
      </Screen>
    );
  }
  return (
    <BallotForm
      key={ballot.data.session_id}
      ballot={ballot.data}
      live={live}
      error={message}
      onSend={(choice) => start(ballot.data, choice)}
    />
  );
}
