import { useQuery } from "@tanstack/react-query";
import { useState } from "react";
import { Link } from "react-router";
import { api } from "../lib/api";
import type { Console, ConsolePosition, ElectionDetail, ElectionList, LiveSession } from "../lib/types";
import { Button } from "../ui/Button";
import { Card } from "../ui/Card";
import { Dialog } from "../ui/Dialog";
import { EmptyState } from "../ui/EmptyState";
import { Field } from "../ui/Field";
import { Table } from "../ui/Table";
import Result from "./Result";
import { useAction } from "./useAction";

export default function Live() {
  const list = useQuery({
    queryKey: ["elections"],
    queryFn: () => api<ElectionList>("/api/operator/elections"),
  });
  const election =
    list.data?.elections.find((e) => e.status === "open") ?? list.data?.elections[0];
  const base = `/api/operator/elections/${election?.id}`;
  const console = useQuery({
    queryKey: ["console", election?.id],
    queryFn: () => api<Console>(`${base}/console`),
    enabled: !!election,
    refetchInterval: (query) => (query.state.data?.session ? 1000 : 5000),
  });
  const detail = useQuery({
    queryKey: ["detail", election?.id],
    queryFn: () => api<ElectionDetail>(base),
    enabled: !!election,
  });
  const { busy, run } = useAction();
  const [picked, setPicked] = useState<number | null>(null);
  const [vacating, setVacating] = useState<ConsolePosition | null>(null);

  const error = list.error ?? console.error ?? detail.error;
  const failed = error && (
    <p role="alert" className="rounded-lg bg-errbg px-4 py-3 font-semibold text-err">
      {error.message}
    </p>
  );
  if (list.data && !election) {
    return (
      <>
        <h1 className="text-2xl font-bold">Run the election</h1>
        <EmptyState title="No election yet">Create one under Prepare.</EmptyState>
      </>
    );
  }
  const data = console.data;
  if (!data || !detail.data) return failed || <p>Loading…</p>;

  const { session, positions, clock } = data;
  const current =
    positions.find((p) => p.id === session?.position_id) ??
    positions.find((p) => p.id === picked) ??
    positions.find((p) => p.closed_session !== null) ??
    positions.find((p) => ["draft", "ready", "s2_ready"].includes(p.state));
  const seconds = detail.data.positions.find((p) => p.id === current?.id);

  return (
    <>
      {failed}
      <div>
        <h1 className="text-2xl font-bold">{current?.title ?? "All positions done"}</h1>
        <p className="text-muted">{current?.state_label}</p>
      </div>
      {(!clock.confirmed || clock.jumped || !clock.ok) && (
        <div className="flex flex-wrap items-center gap-3 rounded-lg bg-warnbg px-4 py-3 text-warn">
          <p className="grow font-semibold">
            {clock.ok ? "Check the time: " : "The clock looks wrong: "}
            {new Date(clock.now_utc).toLocaleString()}
          </p>
          <Button variant="secondary" disabled={busy} onClick={() => run("/api/operator/clock/confirm")}>
            Time is correct
          </Button>
        </div>
      )}
      {data.election.status !== "open" && (
        <p className="rounded-lg bg-surface px-4 py-3">
          Voting is not open. <Link className="underline" to="/operator/prepare">Open it under Prepare</Link>.
        </p>
      )}
      <p className="flex gap-4">
        <Link className="underline" to="/operator/print">Print sheet</Link>
        <Link className="underline" to="/display" target="_blank">Venue display</Link>
      </p>
      <div className="grid items-start gap-4 lg:grid-cols-[2fr_1fr]">
        {session ? (
          <Open base={base} session={session} />
        ) : current?.closed_session != null ? (
          <Result key={current.closed_session} base={`${base}/sessions/${current.closed_session}`} counted={current.counted} />
        ) : current ? (
          <Ready base={base} position={current} seconds={current.state === "s2_ready" ? seconds?.s2_seconds : seconds?.s1_seconds} />
        ) : (
          <EmptyState title="Nothing left to run" />
        )}
        <Table<ConsolePosition>
          caption="Positions"
          rows={positions}
          rowKey={(p) => p.id}
          columns={[
            {
              header: "Position",
              cell: (p) => (
                <button
                  type="button"
                  disabled={!!session}
                  aria-current={p.id === current?.id || undefined}
                  className="min-h-10 cursor-pointer text-left underline aria-[current]:font-bold disabled:no-underline"
                  onClick={() => setPicked(p.id)}
                >
                  {p.title}
                </button>
              ),
            },
            { header: "Status", cell: (p) => p.state_label },
            {
              header: "Actions",
              cell: (p) =>
                p.state === "elected" ? (
                  <Button variant="secondary" onClick={() => setVacating(p)}>
                    Vacate
                  </Button>
                ) : null,
            },
          ]}
        />
      </div>
      <VacateDialog base={base} position={vacating} onClose={() => setVacating(null)} />
    </>
  );
}

function VacateDialog({
  base,
  position,
  onClose,
}: {
  base: string;
  position: ConsolePosition | null;
  onClose: () => void;
}) {
  const { busy, run } = useAction();
  const [reason, setReason] = useState("");
  const [allowPrevious, setAllowPrevious] = useState(false);
  return (
    <Dialog
      open={position !== null}
      title={`Vacate ${position?.title ?? ""}`}
      onClose={onClose}
      actions={
        <>
          <Button variant="secondary" onClick={onClose}>
            Cancel
          </Button>
          <Button
            disabled={busy || !reason.trim()}
            onClick={async () => {
              if (position && (await run(`${base}/positions/${position.id}/vacate`, { reason, allow_previous_holder: allowPrevious }))) {
                setReason("");
                setAllowPrevious(false);
                onClose();
              }
            }}
          >
            Vacate
          </Button>
        </>
      }
    >
      <p>The seat is declared empty. The result is kept and marked vacated; a new round of the same position is created for stage 1.</p>
      <Field label="Reason (required)" value={reason} onChange={(e) => setReason(e.target.value)} />
      <label className="flex min-h-10 items-center gap-2">
        <input type="checkbox" checked={allowPrevious} onChange={(e) => setAllowPrevious(e.target.checked)} />
        Allow the previous holder to stand again
      </label>
    </Dialog>
  );
}

function Ready({ base, position, seconds }: { base: string; position: ConsolePosition; seconds?: number }) {
  const { busy, run } = useAction();
  const path = `${base}/positions/${position.id}`;
  if (!["draft", "ready", "s2_ready"].includes(position.state)) {
    return <Card>Nothing to do for this position.</Card>;
  }
  const unopposed = position.state === "ready" && position.nominee_count === 1;
  return (
    <Card className="grid gap-4 text-center">
      <p>
        {position.nominee_count} {position.nominee_count === 1 ? "nominee" : "nominees"}
      </p>
      {position.start_block && <p className="text-warn">{position.start_block}</p>}
      <Button
        disabled={busy || !!position.start_block || seconds === undefined}
        onClick={() => run(`${path}/${unopposed ? "elect-unopposed" : "start"}`, unopposed ? {} : { seconds })}
      >
        {unopposed ? "Declare elected unopposed" : "Start voting"}
      </Button>
    </Card>
  );
}

function Open({ base, session }: { base: string; session: LiveSession }) {
  const { busy, run } = useAction();
  const [voiding, setVoiding] = useState(false);
  const [reason, setReason] = useState("");
  const path = `${base}/sessions/${session.id}`;
  const left = Math.ceil(session.remaining_ms / 1000);
  return (
    <Card className="grid gap-4 text-center">
      <p className="text-6xl font-bold tabular-nums">
        {String(Math.floor(left / 60)).padStart(2, "0")}:{String(left % 60).padStart(2, "0")}
      </p>
      <p>
        {session.turnout} of {session.registered} have voted ({session.phase})
      </p>
      <progress className="w-full" max={session.registered || 1} value={session.turnout} aria-label="Turnout" />
      {session.suspended ? (
        <Button disabled={busy} onClick={() => run(`${path}/resume`, { seconds: 60 })}>
          Resume with 1 minute
        </Button>
      ) : (
        <Button disabled={busy} onClick={() => run(`${path}/close`)}>
          Close voting
        </Button>
      )}
      <div className="flex flex-wrap justify-center gap-2">
        {!session.suspended && (
          <Button variant="secondary" disabled={busy} onClick={() => run(`${path}/extend`, { seconds: 60 })}>
            Add 1 minute
          </Button>
        )}
        <Button variant="secondary" className="text-err" onClick={() => setVoiding(true)}>
          Void round
        </Button>
      </div>
      <Dialog
        open={voiding}
        title="Void this round?"
        onClose={() => setVoiding(false)}
        actions={
          <>
            <Button variant="secondary" onClick={() => setVoiding(false)}>
              Keep round
            </Button>
            <Button
              disabled={busy || !reason.trim()}
              onClick={async () => {
                if (await run(`${base}/positions/${session.position_id}/void`, { reason })) setVoiding(false);
              }}
            >
              Void round
            </Button>
          </>
        }
      >
        <Field label="Reason (required)" value={reason} onChange={(e) => setReason(e.target.value)} />
      </Dialog>
    </Card>
  );
}
