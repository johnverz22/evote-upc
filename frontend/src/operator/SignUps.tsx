import { useQuery } from "@tanstack/react-query";
import { useState } from "react";
import { Link } from "react-router";
import { api } from "../lib/api";
import type { Corrections, ElectionDetail, Enrollments, Settings } from "../lib/types";
import { Button } from "../ui/Button";
import { Field } from "../ui/Field";
import { Section, submitter } from "./parts";
import { useAction } from "./useAction";

export default function SignUps({ base, detail }: { base: string; detail: ElectionDetail }) {
  const { busy, run } = useAction();
  const refetchInterval = 5000;
  const phones = useQuery({ queryKey: ["enrollments", base], queryFn: () => api<Enrollments>(`${base}/enrollments`), refetchInterval });
  const fixes = useQuery({ queryKey: ["corrections", base], queryFn: () => api<Corrections>(`${base}/corrections`), refetchInterval });
  const settings = useQuery({ queryKey: ["settings"], queryFn: () => api<Settings>("/api/operator/settings") });
  const [reasons, setReasons] = useState<Record<number, string>>({});
  const waiting = fixes.data?.corrections.filter((c) => c.status === "pending") ?? [];
  const error = phones.error ?? fixes.error ?? settings.error;
  const s = settings.data;

  return (
    <Section title="4. Phone sign-ups" status={`${detail.enrolled_voters} of ${detail.roll_voters}, ${waiting.length + detail.pending_approvals} to review`}>
      {error && <p role="alert" className="text-err">{error.message}</p>}
      <p><Link className="underline" to="/operator/qr">Show the QR code</Link></p>
      {phones.data && <p>Voters open <b className="break-all">{phones.data.voter_url}</b></p>}
      {s && (
        <form
          className="grid gap-3"
          onSubmit={submitter((v) =>
            run("/api/operator/settings", { ...s, voter_address: v.address, approve_enrollments: v.approve === "on" }),
          )}
        >
          <Field label="Voter address" name="address" defaultValue={s.voter_address} />
          <label className="flex min-h-10 items-center gap-2">
            <input type="checkbox" name="approve" defaultChecked={s.approve_enrollments} />
            Approve each sign-up
          </label>
          <Button type="submit" variant="secondary" disabled={busy}>Save</Button>
        </form>
      )}
      {waiting.map((c) => (
        <div key={c.id} className="grid gap-2 rounded-lg bg-surface p-3">
          <p><b>{c.voter_name}</b>, {c.field}: {c.old_value ?? "blank"} → {c.new_value ?? "blank"}</p>
          {(c.high_risk || c.post_opening_r_warning) && (
            <p className="text-warn">
              {c.high_risk && "Check this one against an ID. "}
              {c.post_opening_r_warning && "Voting has opened; the registered count stays fixed."}
            </p>
          )}
          <Field label="Reason (required)" value={reasons[c.id] ?? ""} onChange={(e) => setReasons({ ...reasons, [c.id]: e.target.value })} />
          <div className="flex gap-2">
            {(["approve", "reject"] as const).map((verb) => (
              <Button
                key={verb}
                variant="secondary"
                className="capitalize"
                disabled={busy || !reasons[c.id]?.trim()}
                onClick={() => run(`${base}/corrections/${c.id}/${verb}`, { reason: reasons[c.id] })}
              >
                {verb}
              </Button>
            ))}
          </div>
        </div>
      ))}
      <ul className="grid gap-2">
        {phones.data?.rows.map((row) => {
          const act = (verb: string, label: string) => (
            <Button variant="secondary" disabled={busy} onClick={() => run(`${base}/enrollments/${row.device_id}/${verb}`)}>{label}</Button>
          );
          return (
            <li key={row.device_id} className="flex flex-wrap items-center justify-between gap-2 border-t border-divider pt-2">
              <span>
                <b>{row.voter_name}</b>, {row.section}, {row.label}: {row.status.replace("_", " ")}
                {row.locked && ", locked"}
              </span>
              <span className="flex flex-wrap gap-2">
                {row.status === "pending_approval" && act("approve", "Approve")}
                {row.locked && act("clear-lockout", "Unlock")}
                {row.status !== "revoked" && act("revoke", "Revoke")}
              </span>
            </li>
          );
        })}
      </ul>
    </Section>
  );
}
