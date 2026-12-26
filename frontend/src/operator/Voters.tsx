import { useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { ApiError } from "../lib/api";
import type { ImportDone, ImportPreview } from "../lib/types";
import { Button } from "../ui/Button";
import { Field } from "../ui/Field";
import { useToast } from "../ui/Toast";
import { Section, submitter } from "./parts";
import { useAction } from "./useAction";

const FIELDS = [
  ["first_name", "First name"],
  ["middle_name", "Middle name"],
  ["last_name", "Last name"],
  ["license_number", "License number"],
  ["birth_date", "Birth date"],
  ["sex", "Sex"],
  ["district", "District"],
  ["section", "Section"],
  ["license_level", "License level"],
] as const;
const OPTIONAL = ["middle_name", "license_level"];

export default function Voters({ base, count }: { base: string; count: number }) {
  const client = useQueryClient();
  const toast = useToast();
  const { busy, run } = useAction();
  const [file, setFile] = useState<File | null>(null);
  const [preview, setPreview] = useState<ImportPreview | null>(null);
  const [update, setUpdate] = useState(false);
  const [fresh, setFresh] = useState(false);
  const [sending, setSending] = useState(false);

  const send = async <T,>(step: "preview" | "commit"): Promise<T | null> => {
    const body = new FormData();
    body.set("file", file!);
    body.set("update_matches", String(update));
    body.set("confirm_new_references", String(fresh));
    setSending(true);
    try {
      const response = await fetch(`${base}/roll/import/${step}`, { method: "POST", body, credentials: "same-origin" });
      const json = await response.json();
      if (!response.ok) throw new ApiError(response.status, json.code, json.message);
      return json as T;
    } catch (error) {
      toast(error instanceof Error ? error.message : "Import failed.", "err");
      return null;
    } finally {
      setSending(false);
    }
  };
  const tally = (status: string) => preview?.rows.filter((r) => r.status === status).length ?? 0;
  const usable = tally("new") + tally("changed");

  return (
    <Section title="3. Voter list" status={`${count} voters`}>
      <p>
        <a className="underline" href="/api/operator/roll/template.xlsx">Download template</a>
        {" or "}
        <a className="underline" href={`${base}/roll.xlsx`}>export the list</a>
      </p>
      <input type="file" accept=".xlsx" aria-label="Voter list file" onChange={(e) => { setFile(e.target.files?.[0] ?? null); setPreview(null); }} />
      <label className="flex min-h-10 items-center gap-2">
        <input type="checkbox" checked={update} onChange={(e) => { setUpdate(e.target.checked); setPreview(null); }} />
        Update voters already on the list
      </label>
      <label className="flex min-h-10 items-center gap-2">
        <input type="checkbox" checked={fresh} onChange={(e) => { setFresh(e.target.checked); setPreview(null); }} />
        Accept new districts, sections and license levels
      </label>
      <Button variant="secondary" disabled={!file || sending} onClick={async () => setPreview(await send<ImportPreview>("preview"))}>
        Check file
      </Button>
      {preview && (
        <>
          <p>{tally("new")} new, {tally("changed")} changed, {tally("unchanged")} unchanged, {tally("rejected")} rejected</p>
          <ul className="max-h-60 overflow-y-auto text-err" tabIndex={0}>
            {preview.rows.filter((r) => r.status === "rejected").map((r) => (
              <li key={r.row}>Row {r.row}: {r.reasons.join(", ")}</li>
            ))}
          </ul>
          <Button
            disabled={sending || usable === 0}
            onClick={async () => {
              const done = await send<ImportDone>("commit");
              if (!done) return;
              toast(`Imported ${done.new} new and ${done.changed} changed.`);
              setPreview(null);
              await client.invalidateQueries();
            }}
          >
            Import {usable} voters
          </Button>
        </>
      )}
      <Section title="Add one voter">
        <form
          className="grid gap-3"
          onSubmit={submitter((v) => run(`${base}/roll`, { ...v, middle_name: v.middle_name || null, license_level: v.license_level || null }), true)}
        >
          {FIELDS.map(([name, label]) => (
            <Field key={name} name={name} label={label} type={name === "birth_date" ? "date" : "text"} required={!OPTIONAL.includes(name)} />
          ))}
          <Button type="submit" variant="secondary" disabled={busy}>Add voter</Button>
        </form>
      </Section>
    </Section>
  );
}
