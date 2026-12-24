import { useQuery, useQueryClient } from "@tanstack/react-query";
import { NavLink, Navigate, Route, Routes } from "react-router";
import { api, ApiError } from "../lib/api";
import type { Account } from "../lib/types";
import Audit from "../operator/Audit";
import Live from "../operator/Live";
import { PrintSheet, QrPage } from "../operator/Paper";
import Prepare from "../operator/Prepare";
import SignIn from "../operator/SignIn";
import Verify from "../operator/Verify";
import { Button } from "../ui/Button";

const TABS = [
  ["prepare", "Prepare"],
  ["run", "Run"],
  ["verify", "Check receipt"],
  ["audit", "Audit"],
] as const;

export default function OperatorHome() {
  const client = useQueryClient();
  const me = useQuery({
    queryKey: ["me"],
    queryFn: () => api<Account>("/api/auth/me"),
    retry: false,
  });
  const code = me.error instanceof ApiError ? me.error.code : null;

  if (me.isPending) return <p className="p-4">Loading…</p>;
  if (code === "setup_required" || code === "not_signed_in") {
    return <SignIn firstRun={code === "setup_required"} onDone={() => client.resetQueries()} />;
  }
  if (!me.data) {
    return (
      <main className="mx-auto grid max-w-md gap-4 p-4">
        <p role="alert">{me.error?.message}</p>
        <Button onClick={() => me.refetch()}>Try again</Button>
      </main>
    );
  }

  const signOut = async () => {
    await api("/api/auth/logout", {}).catch(() => null);
    await client.resetQueries();
  };
  return (
    <>
      <header className="border-b border-divider print:hidden">
        <div className="mx-auto flex min-h-16 max-w-5xl flex-wrap items-center justify-between gap-2 px-4 py-2">
          <span className="font-bold text-primary">E-Vote Operator</span>
          <nav className="flex gap-1 rounded-xl bg-surface p-1">
            {TABS.map(([path, label]) => (
              <NavLink
                key={path}
                to={`/operator/${path}`}
                className={({ isActive }) =>
                  `flex h-10 items-center rounded-lg px-3.5 text-sm font-semibold ${isActive ? "bg-bg ring-1 ring-divider" : "text-muted"}`
                }
              >
                {label}
              </NavLink>
            ))}
          </nav>
          <Button variant="secondary" onClick={signOut}>
            Sign out
          </Button>
        </div>
      </header>
      <main className="mx-auto max-w-5xl space-y-4 px-4 py-6">
        <Routes>
          <Route index element={<Navigate to="run" replace />} />
          <Route path="run" element={<Live />} />
          <Route path="prepare" element={<Prepare />} />
          <Route path="qr" element={<QrPage />} />
          <Route path="print" element={<PrintSheet />} />
          <Route path="verify" element={<Verify />} />
          <Route path="audit" element={<Audit />} />
        </Routes>
      </main>
    </>
  );
}
