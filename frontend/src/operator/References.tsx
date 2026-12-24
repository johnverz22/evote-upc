import { useQuery } from "@tanstack/react-query";
import { useState, type ReactNode } from "react";
import { api } from "../lib/api";
import type { References } from "../lib/types";
import { Button } from "../ui/Button";
import { Field } from "../ui/Field";
import { Section, Select, submitter } from "./parts";
import { useAction } from "./useAction";

const PATH = "/api/operator/references";

/** Districts, sections and license levels: the names rolls and positions refer to. */
export default function References() {
  const { busy, run } = useAction();
  const data = useQuery({ queryKey: ["references"], queryFn: () => api<References>(PATH) });
  if (data.error) return <p role="alert" className="text-err">{data.error.message}</p>;
  if (!data.data) return <p>Loading…</p>;
  const refs = data.data;
  return (
    <Section title="Districts, sections and license levels" status={`${refs.districts.length} districts`}>
      <h3 className="font-semibold">Districts</h3>
      <ul className="grid gap-2">
        {refs.districts.map((d) => (
          <li key={d} className="flex flex-wrap items-center justify-between gap-2">
            <span>{d}</span>
            <Rename onSave={(name) => ({ action: "rename_district", name, district: null, old_name: d, levels: null })} />
          </li>
        ))}
      </ul>
      <AddRow onSave={(name) => ({ action: "district", name, district: null, old_name: null, levels: null })} label="Add district" />

      <h3 className="font-semibold">Sections</h3>
      <ul className="grid gap-2">
        {refs.sections.map((s) => (
          <li key={`${s.district}/${s.section}`} className="flex flex-wrap items-center justify-between gap-2">
            <span>{s.district} / {s.section}</span>
            <Rename onSave={(name) => ({ action: "rename_section", name, district: s.district, old_name: s.section, levels: null })} />
          </li>
        ))}
      </ul>
      <AddRow
        extra={
          <Select label="District" name="district" required>
            {refs.districts.map((d) => <option key={d} value={d}>{d}</option>)}
          </Select>
        }
        onSave={(name, district) => ({ action: "section", name, district, old_name: null, levels: null })}
        label="Add section"
      />

      <h3 className="font-semibold">License levels, lowest to highest</h3>
      <ol className="grid gap-2">
        {refs.license_levels.map((level) => (
          <li key={level} className="flex flex-wrap items-center justify-between gap-2">
            <span>{level}</span>
            <span className="flex gap-2">
              <Rename onSave={(name) => ({ action: "rename_level", name, district: null, old_name: level, levels: null })} />
              <Remove onSave={() => ({ action: "remove_level", name: level, district: null, old_name: null, levels: null })} />
            </span>
          </li>
        ))}
      </ol>
      <AddRow onSave={(name) => ({ action: "level", name, district: null, old_name: null, levels: null })} label="Add level" />
      {refs.license_levels.length > 1 && (
        <form
          className="grid gap-3"
          onSubmit={submitter((v) =>
            run(PATH, {
              action: "reorder_levels",
              name: null,
              district: null,
              old_name: null,
              levels: (v.levels ?? "").split(",").map((s) => s.trim()).filter(Boolean),
            }),
          )}
        >
          <Field label="Order, lowest to highest (comma-separated)" name="levels" defaultValue={refs.license_levels.join(", ")} required />
          <Button type="submit" variant="secondary" disabled={busy}>Save order</Button>
        </form>
      )}
    </Section>
  );
}

function Rename({ onSave }: { onSave: (name: string) => object }) {
  const { busy, run } = useAction();
  const [open, setOpen] = useState(false);
  if (!open) {
    return (
      <Button variant="secondary" onClick={() => setOpen(true)}>Rename</Button>
    );
  }
  return (
    <form
      className="flex items-end gap-2"
      onSubmit={submitter(async (v) => {
        if (await run(PATH, onSave(v.name ?? ""))) setOpen(false);
        return true;
      })}
    >
      <Field label="New name" name="name" required className="w-40" />
      <Button type="submit" variant="secondary" disabled={busy}>Save</Button>
      <Button variant="secondary" onClick={() => setOpen(false)}>Cancel</Button>
    </form>
  );
}

function Remove({ onSave }: { onSave: () => object }) {
  const { busy, run } = useAction();
  return (
    <Button variant="secondary" className="text-err" disabled={busy} onClick={() => run(PATH, onSave())}>
      Remove
    </Button>
  );
}

function AddRow({
  onSave,
  label,
  extra,
}: {
  onSave: (name: string, district?: string) => object;
  label: string;
  extra?: ReactNode;
}) {
  const { busy, run } = useAction();
  return (
    <form
      className="flex flex-wrap items-end gap-2"
      onSubmit={submitter(async (v) => run(PATH, onSave(v.name ?? "", v.district)), true)}
    >
      {extra}
      <Field label="New name" name="name" required className="w-40" />
      <Button type="submit" variant="secondary" disabled={busy}>{label}</Button>
    </form>
  );
}
