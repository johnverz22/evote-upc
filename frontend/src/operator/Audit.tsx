import { useQuery } from "@tanstack/react-query";
import { useState } from "react";
import { api } from "../lib/api";
import type { AuditView } from "../lib/types";
import { Button } from "../ui/Button";
import { Card } from "../ui/Card";
import { Select } from "./parts";
import { Table } from "../ui/Table";

/** The audit log: chain status, a filter by action, and paging into the past. */
export default function Audit() {
  const [action, setAction] = useState("");
  const [before, setBefore] = useState<number | null>(null);
  const params = new URLSearchParams();
  if (action) params.set("action", action);
  if (before !== null) params.set("before", String(before));
  const query = params.toString();
  const { data, error } = useQuery({
    queryKey: ["audit", action, before],
    queryFn: () => api<AuditView>(`/api/operator/audit${query ? `?${query}` : ""}`),
  });

  return (
    <>
      <h1 className="text-2xl font-bold">Audit log</h1>
      {error && <p role="alert" className="text-err">{error.message}</p>}
      {data?.chain === "broken" && (
        <p role="alert" className="rounded-lg bg-errbg px-4 py-3 font-semibold text-err">
          AUDIT CHAIN BROKEN at entry {data.broken_at}
        </p>
      )}
      {data?.chain === "verified" && (
        <p className="rounded-lg bg-okbg px-4 py-3 text-ok">
          Audit chain verified: {data.entries} entries
        </p>
      )}
      <Card className="grid gap-4">
        <div className="flex flex-wrap items-end gap-3">
          <Select label="Action" value={action} onChange={(e) => { setAction(e.target.value); setBefore(null); }} className="w-56">
            <option value="">All actions</option>
            {data?.actions.map((a) => <option key={a} value={a}>{a}</option>)}
          </Select>
          <a className="underline" href="/api/operator/audit/chain.json" download>
            Download audit chain (JSON)
          </a>
        </div>
        {data && (
          <Table
            caption="Audit entries, newest first"
            rows={data.rows}
            rowKey={(r) => r.id}
            columns={[
              { header: "Id", cell: (r) => r.id, numeric: true },
              { header: "Time", cell: (r) => r.at.replace("T", " ").replace("Z", "") },
              { header: "Actor", cell: (r) => r.actor },
              { header: "Action", cell: (r) => r.action },
              { header: "Detail", cell: (r) => r.detail },
            ]}
          />
        )}
        {data?.has_older && data.rows.length > 0 && (
          <Button
            variant="secondary"
            onClick={() => setBefore(data.rows[data.rows.length - 1]!.id)}
          >
            Older entries
          </Button>
        )}
      </Card>
    </>
  );
}
