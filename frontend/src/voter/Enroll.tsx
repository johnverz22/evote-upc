import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useState, type FormEvent } from "react";
import { api, ApiError } from "../lib/api";
import type { EnrollRecord, OkBody, VoterFields } from "../lib/types";
import { Button } from "../ui/Button";
import { Card } from "../ui/Card";
import { Field } from "../ui/Field";
import { errorText, Note, Screen } from "./Screen";

const RECORD = ["voter", "enroll-record"];

function fields(event: FormEvent<HTMLFormElement>): Record<string, string> {
  event.preventDefault();
  return Object.fromEntries(new FormData(event.currentTarget)) as Record<string, string>;
}

/**
 * Match, confirm, PIN. The server holds the step in a short-lived cookie, so a
 * reload resumes at the record.
 */
export function Enroll({ onDone }: { onDone: () => void }) {
  const queryClient = useQueryClient();
  const [notice, setNotice] = useState("");
  const record = useQuery({
    queryKey: RECORD,
    queryFn: () => api<EnrollRecord>("/api/voter/enroll/confirm"),
    retry: false,
    staleTime: Infinity,
    gcTime: 0,
    refetchOnReconnect: false,
    refetchOnWindowFocus: false,
  });

  const restart = (message: string) => {
    setNotice(message);
    void queryClient.resetQueries({ queryKey: RECORD });
  };

  if (record.isPending) return <p>Loading…</p>;
  if (!record.data) {
    // 401 only means there is no enrollment in progress yet.
    const unexpected = !(record.error instanceof ApiError && record.error.status === 401);
    return (
      <Match
        notice={notice || (unexpected ? errorText(record.error) : "")}
        onMatched={async () => {
          setNotice("");
          await queryClient.resetQueries({ queryKey: RECORD });
        }}
      />
    );
  }
  return <ConfirmAndPin record={record.data} onDone={onDone} onExpired={restart} />;
}

function Match({ notice, onMatched }: { notice: string; onMatched: () => Promise<void> }) {
  const match = useMutation({
    mutationFn: async (body: Record<string, string>) => {
      await api<OkBody>("/api/voter/enroll/match", body);
      await onMatched();
    },
  });
  const message = match.error ? errorText(match.error) : notice;
  return (
    <Screen title="Sign up to vote" lead="Step 1 of 2">
      <form
        className="grid gap-4"
        onSubmit={(event) => {
          const body = fields(event);
          if (!match.isPending) match.mutate(body);
        }}
      >
        <Field
          label="License number (no dashes)"
          name="license_number"
          required
          autoComplete="off"
          autoCapitalize="characters"
          autoCorrect="off"
          spellCheck={false}
          enterKeyHint="next"
        />
        <Field
          label="Birthdate (YYYYMMDD)"
          name="birth_date"
          required
          autoComplete="off"
          inputMode="numeric"
          enterKeyHint="go"
        />
        {message && <Note>{message}</Note>}
        <Button type="submit" className="w-full text-lg" disabled={match.isPending}>
          {match.isPending ? "Checking…" : "Continue"}
        </Button>
      </form>
    </Screen>
  );
}

const LABELS: Record<keyof VoterFields, string> = {
  first_name: "First name",
  middle_name: "Middle name",
  last_name: "Last name",
  license_number: "License number",
  birth_date: "Birthdate",
  sex: "Sex",
  district: "District",
  section: "Section",
};

function ConfirmAndPin({
  record,
  onDone,
  onExpired,
}: {
  record: EnrollRecord;
  onDone: () => void;
  onExpired: (message: string) => void;
}) {
  const { voter, pending } = record;
  const [district, setDistrict] = useState(voter.district);
  // Saved corrections must not be replaced by "the record is right" later.
  const [corrections, setCorrections] = useState<"none" | "unsaved" | "saved">("none");
  const correct = useMutation({
    mutationFn: (body: Record<string, string>) => api<OkBody>("/api/voter/enroll/confirm", body),
    onSuccess: () => setCorrections("saved"),
    onError: (error) => {
      if (error instanceof ApiError && error.code === "start_again") onExpired(error.message);
    },
  });
  const save = useMutation({
    mutationFn: async (body: Record<string, string>) => {
      if (corrections !== "saved") {
        await api<OkBody>("/api/voter/enroll/confirm", { confirm: "ok" });
      }
      await api<OkBody>("/api/voter/enroll/pin", body);
    },
    onSuccess: onDone,
    onError: (error) => {
      // Any other refusal has used up the ticket: start over with the reason.
      if (error instanceof ApiError && !["invalid_pin", "busy"].includes(error.code))
        onExpired(error.message);
    },
  });
  const pin = {
    type: "password",
    required: true,
    inputMode: "numeric",
    pattern: "[0-9]{4}",
    title: "Four numbers",
    maxLength: 4,
    autoComplete: "new-password",
  } as const;
  const name = [voter.first_name, voter.middle_name, voter.last_name].filter(Boolean).join(" ");

  const input = (key: keyof VoterFields, type = "text") => {
    const waiting = pending.includes(key);
    return (
      <Field
        key={key}
        label={LABELS[key]}
        hint={waiting ? "Waiting for operator approval. You cannot change this now." : undefined}
        name={key}
        type={type}
        defaultValue={voter[key] ?? ""}
        readOnly={waiting}
        required={key !== "middle_name"}
        autoComplete="off"
      />
    );
  };

  const select = (
    key: "sex" | "district" | "section",
    options: string[],
    onChange?: (value: string) => void,
  ) => {
    // A disabled control is not sent; the server keeps the roll value for a
    // field that is waiting for approval.
    const waiting = pending.includes(key);
    return (
      <label className="grid gap-1.5 font-semibold">
        {LABELS[key]}
        {waiting && (
          <span className="text-sm font-normal text-muted">Waiting for operator approval.</span>
        )}
        <select
          name={key}
          defaultValue={options.includes(voter[key]) ? voter[key] : options[0]}
          disabled={waiting}
          required
          onChange={(event) => onChange?.(event.target.value)}
          className="h-12 w-full min-w-0 rounded-lg border border-line bg-bg px-3 font-normal"
        >
          {options.map((option) => (
            <option key={option}>{option}</option>
          ))}
        </select>
      </label>
    );
  };

  const sections = record.sections.filter((s) => s.district === district).map((s) => s.section);
  // The roll value stays listed, but only under its own district.
  const listed = (value: string, options: string[]) => [...new Set([value, ...options])];

  return (
    <Screen title="Is this you?" lead="Step 2 of 2">
      <Card>
        <p className="text-xl font-bold break-words">{name}</p>
        <p className="break-words">
          {voter.district}, {voter.section}
        </p>
        <p className="text-muted">
          License {voter.license_number}, born {voter.birth_date}, sex {voter.sex}
        </p>
        <details className="group mt-3 rounded-xl border border-divider">
          <summary className="flex min-h-14 cursor-pointer list-none items-center gap-3 px-4 font-semibold [&::-webkit-details-marker]:hidden">
            <span className="grow">Something is wrong</span>
            <span
              aria-hidden="true"
              className="mr-1 size-2 rotate-45 border-r-2 border-b-2 border-muted group-open:rotate-[225deg]"
            />
          </summary>
          <form
            className="grid gap-4 border-t border-divider p-4"
            onChange={() => setCorrections("unsaved")}
            onSubmit={(event) => {
              const body = fields(event);
              if (!correct.isPending) correct.mutate(body);
            }}
          >
            {input("first_name")}
            {input("middle_name")}
            {input("last_name")}
            {input("license_number")}
            {input("birth_date", "date")}
            {select("sex", listed(voter.sex, ["M", "F"]))}
            {select("district", listed(voter.district, record.districts), setDistrict)}
            {/* Remounted per district so the choice is always one of its sections. */}
            <div key={district} className="contents">
              {select(
                "section",
                district === voter.district ? listed(voter.section, sections) : sections,
              )}
            </div>
            {correct.error && <Note>{errorText(correct.error)}</Note>}
            {corrections === "saved" && (
              <p role="status" className="font-semibold text-ok">
                Saved. The operator will check your corrections.
              </p>
            )}
            <Button type="submit" variant="secondary" disabled={correct.isPending}>
              Save corrections
            </Button>
          </form>
        </details>
      </Card>
      <form
        className="grid gap-4"
        onSubmit={(event) => {
          const body = fields(event);
          if (corrections !== "unsaved" && !save.isPending) save.mutate(body);
        }}
      >
        <Field {...pin} label="Make a 4-digit PIN" name="pin" enterKeyHint="next" />
        <Field {...pin} label="Type it again" name="pin_confirm" enterKeyHint="done" />
        {corrections === "unsaved" && <Note tone="warn">Save your corrections above first.</Note>}
        {save.error && <Note>{errorText(save.error)}</Note>}
        <Button type="submit" className="w-full text-lg" disabled={save.isPending}>
          {save.isPending ? "Saving…" : "Save and finish"}
        </Button>
      </form>
    </Screen>
  );
}
