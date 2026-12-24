import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useCallback, useEffect, useState, type ReactNode } from "react";
import { api } from "../lib/api";
import { useLiveState, type ReceivedState } from "../lib/live";
import type { VoterStatus } from "../lib/types";
import { Button } from "../ui/Button";
import { Enroll } from "../voter/Enroll";
import { Receipt } from "../voter/Receipt";
import { errorText, Note, Screen } from "../voter/Screen";
import {
  clearReceipt,
  loadPending,
  loadReceipt,
  saveReceipt,
  type Pending,
  type SavedReceipt,
} from "../voter/storage";
import { Unlock } from "../voter/Unlock";
import { BALLOT, Vote } from "../voter/Vote";

const STATUS = ["voter", "status"];

/**
 * One address for the whole voter journey. The server says where this phone
 * stands, so a reload lands on the right screen.
 */
export default function VoterHome() {
  const live = useLiveState();
  const queryClient = useQueryClient();
  const status = useQuery({
    queryKey: STATUS,
    queryFn: () => api<VoterStatus>("/api/voter/status"),
    // Approval, a cleared lockout and enrollment opening are not in the live
    // stream. Spread out so a full hall does not ask at once.
    refetchInterval: (query) =>
      query.state.data?.unlocked ? false : 10_000 + Math.random() * 10_000,
  });
  const [pending, setPending] = useState<Pending | null>(loadPending);
  const [receipt, setReceipt] = useState<SavedReceipt | null>(() => loadReceipt());
  // The position this phone has just voted in, until the live state moves on.
  const [voted, setVoted] = useState<string | null>(null);
  const [notice, setNotice] = useState("");
  const [sendError, setSendError] = useState("");

  const round = live?.position_title ? `${live.position_title}|${live.stage}` : null;
  const phase = live?.phase;

  const refresh = useCallback(
    () => queryClient.invalidateQueries({ queryKey: STATUS }),
    [queryClient],
  );

  useEffect(() => {
    void refresh();
    void queryClient.invalidateQueries({ queryKey: BALLOT });
    // A closed or voided round can open again under the same name.
    if (phase !== "open") setVoted(null);
    else setSendError("");
  }, [phase, round, refresh, queryClient]);

  const device = status.data?.device;
  useEffect(() => {
    // The server forgets such a phone at once, so keep the reason on screen.
    if (device === "revoked")
      setNotice("This phone was removed. Sign up again or see the operator.");
    if (device === "expired") setNotice("Your earlier sign-up has ended. Please sign up again.");
    if (device === "active") setNotice("");
  }, [device]);

  const onReceipt = useCallback(
    (next: SavedReceipt) => {
      // Kept so a reload does not lose it.
      saveReceipt(next);
      setReceipt(next);
      setVoted(round);
    },
    [round],
  );
  const dismiss = useCallback(() => {
    clearReceipt();
    setReceipt(null);
  }, []);

  let screen: ReactNode;
  if (receipt) {
    screen = <Receipt receipt={receipt} onDone={dismiss} />;
  } else if (!status.data) {
    screen = status.error ? (
      <Screen title="Not connected">
        <Note tone="warn">{errorText(status.error)}</Note>
        <Button onClick={() => void status.refetch()}>Try again</Button>
      </Screen>
    ) : (
      <p>Connecting…</p>
    );
  } else if (device === "pending_approval") {
    screen = (
      <Screen
        title="Waiting for approval"
        lead="Please see the operator. This page updates by itself."
      />
    );
  } else if (device === "locked") {
    screen = (
      <Screen
        title="Phone locked"
        lead="Too many wrong PIN attempts. Please see the operator to clear the lockout."
      />
    );
  } else if (device !== "active") {
    screen = (
      <>
        {notice && <Note tone="warn">{notice}</Note>}
        {status.data.enrollment_open ? (
          <Enroll onDone={() => void refresh()} />
        ) : (
          <Screen
            title="Sign-up is closed"
            lead="This page updates by itself. Ask a helper if you still need to sign up."
          />
        )}
      </>
    );
  } else if (status.data.unlocked && live) {
    screen = (
      <Vote
        live={live}
        pending={pending}
        setPending={setPending}
        message={sendError}
        setMessage={setSendError}
        onReceipt={onReceipt}
        onStatusChange={refresh}
      />
    );
  } else {
    screen = (
      <Waiting
        live={live}
        pending={pending}
        error={sendError}
        voted={voted}
        onAgain={() => setVoted(null)}
        onChange={refresh}
      />
    );
  }

  return (
    <>
      <header className="border-b border-divider px-4 py-3">
        <p className="mx-auto max-w-md font-bold text-primary md:max-w-xl lg:max-w-2xl">
          {status.data?.election ?? "E-Vote"}
        </p>
      </header>
      <main className="mx-auto grid max-w-md gap-4 px-4 pt-6 pb-[max(1.5rem,env(safe-area-inset-bottom))] md:max-w-xl lg:max-w-2xl">
        {screen}
      </main>
    </>
  );
}

/** An enrolled phone with no unlocked ballot. */
function Waiting({
  live,
  pending,
  error,
  voted,
  onAgain,
  onChange,
}: {
  live: ReceivedState | null;
  pending: Pending | null;
  error: string;
  voted: string | null;
  onAgain: () => void;
  onChange: () => Promise<unknown>;
}) {
  if (voted) {
    return (
      <Screen centered title="You have voted" lead="Keep this page open for the next position.">
        <Button variant="secondary" onClick={onAgain}>
          Enter PIN again
        </Button>
      </Screen>
    );
  }
  if (live?.phase === "open") {
    return <Unlock position={live.position_title ?? "A position"} onChange={onChange} />;
  }
  const paused = live?.phase === "paused";
  return (
    <Screen
      centered
      title={paused ? "Voting is paused" : "You are signed up"}
      lead={
        paused
          ? "Please wait for the operator."
          : "Keep this page open. The ballot appears when voting starts."
      }
    >
      {error && <Note>{error}</Note>}
      {pending?.unsure && (
        <Note tone="warn">
          A vote from this phone was not confirmed. The operator can check this code:{" "}
          <span className="font-mono break-all">{pending.inclusion_code}</span>
        </Note>
      )}
    </Screen>
  );
}
