import { useQuery } from "@tanstack/react-query";
import { useState } from "react";
import { api } from "../lib/api";
import type { CountRow, Reconciliation, Review } from "../lib/types";
import { Button } from "../ui/Button";
import { Card } from "../ui/Card";
import { Table } from "../ui/Table";
import { useAction } from "./useAction";

/** A closed session: checks, counts, publishing, top 3 and ties. */
export default function Result({ base, counted }: { base: string; counted: boolean }) {
  const { busy, run } = useAction();
  const checks = useQuery({
    queryKey: ["checks", base],
    queryFn: () => api<Reconciliation>(`${base}/reconciliation`),
  });
  const review = useQuery({
    queryKey: ["review", base],
    queryFn: () => api<Review>(`${base}/review`),
    enabled: counted,
    retry: false,
  });
  // `null` until the operator changes the server's preselection.
  const [chosen, setChosen] = useState<number[] | null>(null);
  const [out, setOut] = useState<number[]>([]);
  const [winner, setWinner] = useState<number | null>(null);

  const c = checks.data;
  const r = review.data;
  const failed = c ? [c.r1, c.r2, c.r3].filter((check) => !check.pass) : [];
  const advance = (chosen ?? r?.top3?.preselected ?? []).filter((id) => !out.includes(id));
  const toggle = (ids: number[], id: number) =>
    ids.includes(id) ? ids.filter((other) => other !== id) : [...ids, id];

  return (
    <Card className="grid gap-4">
      {(checks.error || review.error) && (
        <p role="alert" className="text-err">
          {(checks.error ?? review.error)?.message}
        </p>
      )}
      {failed.map((check) => (
        <p key={check.detail} className="rounded-lg bg-errbg px-4 py-3 font-semibold text-err">
          {check.detail}
        </p>
      ))}
      {c && c.flags.length > 0 && !c.acknowledged && (
        <div className="grid gap-2 rounded-lg bg-warnbg px-4 py-3 text-warn">
          {c.flags.map((flag) => (
            <p key={flag.voter_id}>
              Voter {flag.voter_id}: {flag.reason}
            </p>
          ))}
          <Button variant="secondary" disabled={busy} onClick={() => run(`${base}/reconciliation/acknowledge`)}>
            Acknowledge flags
          </Button>
        </div>
      )}
      {!counted && (
        <>
          <p>This round has not been counted.</p>
          <Button
            disabled={busy}
            onClick={async () => {
              if (await run(`${base}/reconciliation/run`)) await run(`${base}/count`);
            }}
          >
            Check and count again
          </Button>
        </>
      )}
      {r && (
        <Table<CountRow>
          caption="Votes"
          rows={r.counts}
          rowKey={(row) => row.nominee_id}
          columns={[
            { header: "Nominee", cell: (row) => row.name },
            { header: "Votes", cell: (row) => row.votes, numeric: true },
          ]}
        />
      )}
      {r && (
        <p className="text-muted">
          Abstain {r.abstain}, invalid {r.invalid}
        </p>
      )}
      {r?.top3 && (
        <fieldset className="grid gap-2">
          <legend className="mb-2 font-semibold">Choose who goes to the next stage</legend>
          {r.top3.ranked.map((row) => (
            <div key={row.nominee_id} className="flex min-h-10 flex-wrap items-center justify-between gap-2">
              <label className="flex items-center gap-2">
                <input
                  type="checkbox"
                  checked={advance.includes(row.nominee_id)}
                  disabled={out.includes(row.nominee_id)}
                  onChange={() => setChosen(toggle(chosen ?? r.top3!.preselected, row.nominee_id))}
                />
                {row.name} ({row.votes}){r.top3!.tied.includes(row.nominee_id) && ", tied"}
              </label>
              <label className="flex items-center gap-2 text-muted">
                <input type="checkbox" checked={out.includes(row.nominee_id)} onChange={() => setOut(toggle(out, row.nominee_id))} />
                Disqualify
              </label>
            </div>
          ))}
          <Button disabled={busy || advance.length === 0} onClick={() => run(`${base}/top3`, { advance, disqualify: out })}>
            Approve {advance.length} for next stage
          </Button>
        </fieldset>
      )}
      {r?.tie && (
        <fieldset className="grid gap-2">
          <legend className="mb-2 font-semibold">Tie: choose the winner</legend>
          {r.tie.map((row) => (
            <label key={row.nominee_id} className="flex min-h-10 items-center gap-2">
              <input type="radio" name="winner" checked={winner === row.nominee_id} onChange={() => setWinner(row.nominee_id)} />
              {row.name} ({row.votes})
            </label>
          ))}
          <Button disabled={busy || winner === null} onClick={() => run(`${base}/tie`, { winner })}>
            Record winner and publish
          </Button>
        </fieldset>
      )}
      {r && !r.published && !r.tie && (
        <Button disabled={busy || !c?.allows_publish} onClick={() => run(`${base}/publish`)}>
          Publish
        </Button>
      )}
      {counted && (
        <p>
          <a className="underline" href={`${base}/evidence.json`} download>
            Download evidence (JSON)
          </a>
        </p>
      )}
    </Card>
  );
}
