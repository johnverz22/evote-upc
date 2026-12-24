import { useState, type FormEvent } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { api, ApiError } from "../lib/api";
import type { Verification } from "../lib/types";
import { Button } from "../ui/Button";
import { Field } from "../ui/Field";

/** Whether a ballot was counted, never the choice. */
export default function Verify() {
  const client = useQueryClient();
  const [code, setCode] = useState("");
  const [found, setFound] = useState<Verification | null>(null);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);

  const check = async (event: FormEvent) => {
    event.preventDefault();
    setBusy(true);
    setError("");
    setFound(null);
    try {
      // The receipt shows the code in groups; the server takes it unbroken.
      setFound(await api<Verification>("/api/verify", { code: code.replace(/[\s-]/g, "") }));
    } catch (failure) {
      if (failure instanceof ApiError && failure.status === 401) await client.resetQueries();
      setError(failure instanceof Error ? failure.message : "Could not check the code.");
    } finally {
      setBusy(false);
    }
  };

  const where = found && `${found.position_title}, ${found.stage_label}`;
  return (
    <div className="mx-auto grid max-w-md gap-4">
      <div>
        <h1 className="text-2xl font-bold">Check a receipt</h1>
        <p className="text-muted">The voter’s choice is never shown.</p>
      </div>
      <form className="grid gap-4" onSubmit={check}>
        <Field
          label="Type the code"
          value={code}
          onChange={(e) => {
            setCode(e.target.value);
            setFound(null);
            setError("");
          }}
          autoComplete="off"
          autoCapitalize="none"
          spellCheck={false}
          required
        />
        <Button type="submit" disabled={busy}>Check</Button>
      </form>
      <div role="status">
        {error && <p className="rounded-lg bg-errbg px-4 py-3 font-semibold text-err">{error}</p>}
        {found?.status === "counted" && <p className="rounded-lg bg-okbg px-4 py-3 font-semibold text-ok">Counted: {where}</p>}
        {found?.status === "recorded" && (
          <p className="rounded-lg bg-warnbg px-4 py-3 font-semibold text-warn">Recorded, position still open: {where}</p>
        )}
        {found?.status === "not_found" && <p className="rounded-lg bg-errbg px-4 py-3 font-semibold text-err">Not found</p>}
      </div>
    </div>
  );
}
