import { useQuery } from "@tanstack/react-query";
import { useState } from "react";
import { api } from "../lib/api";
import type { ElectionDetail, Nominees, Position } from "../lib/types";
import { Button } from "../ui/Button";
import { Field } from "../ui/Field";
import { Section, Select, submitter } from "./parts";
import { useAction } from "./useAction";

export default function Positions({ base, detail }: { base: string; detail: ElectionDetail }) {
  const { busy, run } = useAction();
  const ids = detail.positions.map((p) => p.id);
  const moveUp = (index: number) => {
    const next = [...ids];
    [next[index - 1], next[index]] = [next[index]!, next[index - 1]!];
    return run(`${base}/positions/order`, { ids: next });
  };
  return (
    <Section title="2. Positions and nominees" status={`${ids.length} positions`}>
      {detail.positions.map((p, index) => (
        <Section key={p.id} title={p.title} status={`${p.scope_label}, ${p.nominee_count} nominees, ${p.state}`}>
          <Nomination base={`${base}/positions/${p.id}`} position={p} />
          <div className="flex flex-wrap gap-2">
            {index > 0 && <Button variant="secondary" disabled={busy} onClick={() => moveUp(index)}>Move up</Button>}
            <Button variant="secondary" className="text-err" disabled={busy} onClick={() => run(`${base}/positions/${p.id}/remove`)}>
              Remove position
            </Button>
          </div>
        </Section>
      ))}
      <div className="flex flex-wrap gap-2">
        {detail.presets.map((preset) => (
          <Button key={preset.preset} variant="secondary" disabled={busy} onClick={() => run(`${base}/positions/preset`, { preset: preset.preset })}>
            Add {preset.title}
          </Button>
        ))}
      </div>
      {/* A custom position takes the whole event; narrower scopes and limits stay on the old pages. */}
      <form
        className="grid gap-3"
        onSubmit={submitter((v) => {
          const [kind, name = ""] = detail.election.scope.split(": ");
          const [district = null, section = null] = name ? name.split(" / ") : [];
          return run(`${base}/positions`, {
            title: v.title,
            scope: kind === "District" ? "district" : kind === "Section" ? "section" : "national",
            district,
            section,
            min_license_rank: null,
            min_age: null,
            max_age: null,
            sex_rule: "any",
            s1_seconds: detail.stage_seconds,
            s2_seconds: detail.stage_seconds,
          });
        }, true)}
      >
        <Field label="Other position" name="title" required />
        <Button type="submit" variant="secondary" disabled={busy}>Add position</Button>
      </form>
    </Section>
  );
}

function Nomination({ base, position }: { base: string; position: Position }) {
  const { busy, run } = useAction();
  const data = useQuery({ queryKey: ["nominees", position.id], queryFn: () => api<Nominees>(`${base}/nominees`) });
  const [voter, setVoter] = useState("");
  const [exception, setException] = useState(false);
  const chosen = data.data?.voters.find((v) => String(v.id) === voter);
  return (
    <>
      {data.error && <p role="alert" className="text-err">{data.error.message}</p>}
      <ul className="grid gap-2">
        {data.data?.nominees.map((n) => (
          <li key={n.id} className="flex flex-wrap items-center justify-between gap-2">
            <span>{n.name}{n.outside_person && " (outside)"}</span>
            <Button variant="secondary" disabled={busy} onClick={() => run(`${base}/nominees/${n.id}/remove`)}>Remove</Button>
          </li>
        ))}
      </ul>
      <Select label="Add from voter list" value={voter} onChange={(e) => { setVoter(e.target.value); setException(false); }}>
        <option value="">Choose a voter</option>
        {data.data?.voters.map((v) => (
          <option key={v.id} value={v.id}>{v.name}, {v.license_number}{!v.qualified && " (not qualified)"}</option>
        ))}
      </Select>
      {chosen && !chosen.qualified && (
        <label className="flex min-h-10 items-center gap-2 text-warn">
          <input type="checkbox" checked={exception} onChange={(e) => setException(e.target.checked)} />
          Add anyway: {chosen.qualification_reason}
        </label>
      )}
      <Button
        variant="secondary"
        disabled={busy || !chosen || (!chosen.qualified && !exception)}
        onClick={async () => {
          if (await run(`${base}/nominees/roll`, { voter_id: Number(voter), confirm_exception: exception })) setVoter("");
        }}
      >
        Add nominee
      </Button>
      <form className="grid gap-3" onSubmit={submitter((v) => run(`${base}/nominees/outside`, { name: v.name, note: null }), true)}>
        <Field label="Or a person not on the list" name="name" required />
        <Button type="submit" variant="secondary" disabled={busy}>Add outside nominee</Button>
      </form>
      {position.state === "draft" && (
        <Button disabled={busy || position.nominee_count === 0} onClick={() => run(`${base}/ready`)}>Mark ready</Button>
      )}
    </>
  );
}
