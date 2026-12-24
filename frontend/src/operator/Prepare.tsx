import { useQuery } from "@tanstack/react-query";
import { useState } from "react";
import { api } from "../lib/api";
import type { ElectionDetail, ElectionRow, References } from "../lib/types";
import { Button } from "../ui/Button";
import { Dialog } from "../ui/Dialog";
import { Field } from "../ui/Field";
import { Section, Select, submitter } from "./parts";
import Positions from "./Positions";
import ReferenceData from "./References";
import SignUps from "./SignUps";
import { useAction } from "./useAction";
import { useElection } from "./useElection";
import Voters from "./Voters";

export default function Prepare() {
  const { list, election } = useElection();
  const base = `/api/operator/elections/${election?.id}`;
  const detail = useQuery({
    queryKey: ["detail", election?.id],
    queryFn: () => api<ElectionDetail>(base),
    enabled: !!election,
  });
  const { busy, run } = useAction();
  const [opening, setOpening] = useState(false);
  const error = list.error ?? detail.error;

  if (error) return <p role="alert" className="text-err">{error.message}</p>;
  if (list.isPending || (election && !detail.data)) return <p>Loading…</p>;
  const d = detail.data;

  return (
    <>
      <h1 className="text-2xl font-bold">Prepare the election</h1>
      <Section title="1. Event" status={election ? election.status : "Not saved"}>
        <EventForm key={election?.id ?? 0} election={election} />
        {d && (
          <form
            className="grid gap-3"
            onSubmit={submitter((v) =>
              run(`${base}/stages`, { stage1_name: v.one, stage2_name: v.two, seconds: Number(v.minutes) * 60 }),
            )}
          >
            <Field label="First stage name" name="one" defaultValue={d.stage1_name} required />
            <Field label="Second stage name" name="two" defaultValue={d.stage2_name} required />
            <Field label="Minutes per round" name="minutes" type="number" min="1" step="any" defaultValue={d.stage_seconds / 60} required />
            <Button type="submit" variant="secondary" disabled={busy}>Save rounds</Button>
          </form>
        )}
      </Section>
      {d && election && (
        <>
          <Positions base={base} detail={d} />
          <Voters base={base} count={d.roll_voters} />
          <ReferenceData />
          <SignUps base={base} detail={d} />
          {election.status === "draft" && (
            <Button className="w-full" disabled={busy} onClick={() => run(`${base}/registration`)}>
              Start phone sign-ups
            </Button>
          )}
          {election.status === "registration" && (
            <>
              {d.missing.length > 0 && (
                <ul className="list-disc rounded-lg bg-warnbg py-3 pr-4 pl-8 text-warn">
                  {d.missing.map((item) => <li key={item}>{item}</li>)}
                </ul>
              )}
              <Button className="w-full" disabled={busy || d.missing.length > 0} onClick={() => setOpening(true)}>
                Open voting
              </Button>
              <Dialog
                open={opening}
                title="Open voting?"
                onClose={() => setOpening(false)}
                actions={
                  <>
                    <Button variant="secondary" onClick={() => setOpening(false)}>Not yet</Button>
                    <Button disabled={busy} onClick={async () => { await run(`${base}/open`); setOpening(false); }}>
                      Open voting
                    </Button>
                  </>
                }
              >
                <p>This closes sign-ups.</p>
              </Dialog>
            </>
          )}
        </>
      )}
    </>
  );
}

function EventForm({ election }: { election?: ElectionRow }) {
  const { busy, run } = useAction();
  const refs = useQuery({ queryKey: ["references"], queryFn: () => api<References>("/api/operator/references") });
  // The server summarises a scope as "District: D" or "Section: D / S".
  const [kind, name = ""] = (election?.scope ?? "").split(": ");
  const [oldDistrict = "", oldSection = ""] = name.split(" / ");
  const [scope, setScope] = useState(kind === "District" ? "district" : kind === "Section" ? "section" : "national");
  const save = submitter((v) =>
    run(election ? `/api/operator/elections/${election.id}` : "/api/operator/elections", {
      name: v.name,
      date: v.date,
      scope,
      district: null,
      new_district: v.district ?? null,
      section: null,
      new_section: v.section ?? null,
    }),
  );
  return (
    <form className="grid gap-3" onSubmit={save}>
      <Field label="Event name" name="name" defaultValue={election?.name} required />
      <Field label="Voting date" name="date" type="date" defaultValue={election?.date} required />
      <Select label="Who votes" value={scope} onChange={(e) => setScope(e.target.value)}>
        <option value="national">Everyone</option>
        <option value="district">One district</option>
        <option value="section">One section</option>
      </Select>
      {/* A name that already exists is reused by the server. */}
      {scope !== "national" && <Field label="District" name="district" list="districts" defaultValue={oldDistrict} required />}
      {scope === "section" && <Field label="Section" name="section" list="sections" defaultValue={oldSection} required />}
      <datalist id="districts">{refs.data?.districts.map((n) => <option key={n} value={n} />)}</datalist>
      <datalist id="sections">{refs.data?.sections.map((s) => <option key={`${s.district}/${s.section}`} value={s.section} />)}</datalist>
      <Button type="submit" disabled={busy}>Save event</Button>
    </form>
  );
}
