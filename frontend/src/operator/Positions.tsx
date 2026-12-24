import { useQuery } from "@tanstack/react-query";
import { useId, useState } from "react";
import { api } from "../lib/api";
import type { ElectionDetail, Nominees, Position, PositionBody, References } from "../lib/types";
import { Button } from "../ui/Button";
import { Dialog } from "../ui/Dialog";
import { Field } from "../ui/Field";
import { Section, Select, submitter } from "./parts";
import { useAction } from "./useAction";

export default function Positions({ base, detail }: { base: string; detail: ElectionDetail }) {
  const { busy, run } = useAction();
  const ids = detail.positions.map((p) => p.id);
  const [editing, setEditing] = useState<Position | null>(null);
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
            {!p.has_session && (
              <Button variant="secondary" onClick={() => setEditing(p)}>Edit</Button>
            )}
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
      <Section title="Other position">
        <PositionForm
          defaults={{ s1: detail.stage_seconds, s2: detail.stage_seconds }}
          onSubmit={(body) => run(`${base}/positions`, body)}
          submitLabel="Add position"
        />
      </Section>
      <Dialog
        open={editing !== null}
        title={`Edit ${editing?.title ?? ""}`}
        onClose={() => setEditing(null)}
        actions={
          <Button variant="secondary" onClick={() => setEditing(null)}>
            Cancel
          </Button>
        }
      >
        {editing && (
          <PositionForm
            key={editing.id}
            position={editing}
            defaults={{ s1: editing.s1_seconds, s2: editing.s2_seconds }}
            onSubmit={async (body) => {
              if (await run(`${base}/positions/${editing.id}`, body)) setEditing(null);
              return true;
            }}
            submitLabel="Save position"
          />
        )}
      </Dialog>
    </Section>
  );
}

function positionBody(v: Record<string, string>, defaults: { s1: number; s2: number }): PositionBody {
  const number = (value: string) => (value === "" ? null : Number(value));
  const district = v.scope === "national" ? null : v.district || null;
  return {
    title: v.title,
    scope: v.scope,
    district,
    section: v.scope === "section" ? v.section || null : null,
    min_license_rank: number(v.level ?? ""),
    min_age: number(v.min_age ?? ""),
    max_age: number(v.max_age ?? ""),
    sex_rule: v.sex_rule || "any",
    s1_seconds: Number(v.s1_seconds) || defaults.s1,
    s2_seconds: Number(v.s2_seconds) || defaults.s2,
  };
}

function PositionForm({
  position,
  defaults,
  onSubmit,
  submitLabel,
}: {
  position?: Position;
  defaults: { s1: number; s2: number };
  onSubmit: (body: PositionBody) => Promise<boolean>;
  submitLabel: string;
}) {
  const refs = useQuery({ queryKey: ["references"], queryFn: () => api<References>("/api/operator/references") });
  const [scope, setScope] = useState(position?.scope_kind ?? "national");
  const [district, setDistrict] = useState(position?.scope_district ?? "");
  const uid = useId();
  const sections = (refs.data?.sections ?? []).filter((s) => !district || s.district === district);
  const save = submitter(async (v) => onSubmit(positionBody(v, defaults)), true);
  return (
    <form className="grid gap-3" onSubmit={save}>
      <Field label="Position title" name="title" defaultValue={position?.title} required hint="Include the department, for example Treasurer, Finance." />
      <Select label="Who it covers" name="scope" value={scope} onChange={(e) => setScope(e.target.value)}>
        <option value="national">Everyone</option>
        <option value="district">One district</option>
        <option value="section">One section</option>
      </Select>
      {scope !== "national" && (
        <Field label="District" name="district" list={`${uid}-districts`} defaultValue={position?.scope_district ?? ""} required onChange={(e) => setDistrict(e.target.value)} />
      )}
      {scope === "section" && (
        <Field label="Section" name="section" list={`${uid}-sections`} defaultValue={position?.scope_section ?? ""} required />
      )}
      <datalist id={`${uid}-districts`}>{refs.data?.districts.map((n) => <option key={n} value={n} />)}</datalist>
      <datalist id={`${uid}-sections`}>{sections.map((s) => <option key={`${s.district}/${s.section}`} value={s.section} />)}</datalist>
      <Select label="Minimum license level" name="level" defaultValue={position?.min_license_rank?.toString() ?? ""}>
        <option value="">None</option>
        {(refs.data?.license_levels ?? []).map((level, i) => (
          <option key={level} value={i + 1}>{i + 1}. {level}</option>
        ))}
      </Select>
      <Select label="Sex" name="sex_rule" defaultValue={position?.sex_rule ?? "any"}>
        <option value="any">Any</option>
        <option value="M">Male</option>
        <option value="F">Female</option>
      </Select>
      <div className="grid grid-cols-2 gap-3">
        <Field label="Minimum age" name="min_age" type="number" min="0" step="1" defaultValue={position?.min_age ?? ""} />
        <Field label="Maximum age" name="max_age" type="number" min="0" step="1" defaultValue={position?.max_age ?? ""} />
      </div>
      <div className="grid grid-cols-2 gap-3">
        <Field label="Stage 1 (seconds)" name="s1_seconds" type="number" min="1" step="1" defaultValue={defaults.s1} required />
        <Field label="Stage 2 (seconds)" name="s2_seconds" type="number" min="1" step="1" defaultValue={defaults.s2} required />
      </div>
      <Button type="submit" variant="secondary">{submitLabel}</Button>
    </form>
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
