import { useLiveState } from "../lib/live";
import { Card } from "../ui/Card";
import { EmptyState } from "../ui/EmptyState";

export default function VoterHome() {
  const live = useLiveState();

  return (
    <main className="mx-auto max-w-md p-4 md:max-w-xl lg:max-w-2xl">
      <h1 className="text-2xl font-bold text-primary">E-Vote</h1>
      <div className="mt-4" aria-live="polite">
        {live === null && <p>Connecting…</p>}
        {live && live.position_title === null && (
          <EmptyState title="No position is open">
            This page updates by itself when voting starts.
          </EmptyState>
        )}
        {live && live.position_title !== null && (
          <Card>
            <p className="text-muted">{live.stage_label}</p>
            <p className="text-lg font-semibold">{live.position_title}</p>
            <p>{live.scope}</p>
            <p className="text-muted">Status: {live.phase}</p>
          </Card>
        )}
      </div>
    </main>
  );
}
