import { useQuery } from "@tanstack/react-query";
import { api } from "../lib/api";
import { EmptyState } from "../ui/EmptyState";
import { ResultCard, type PublicResult } from "../ui/ResultCard";

export default function Results() {
  const { data, error } = useQuery({
    queryKey: ["results"],
    queryFn: () => api<{ results: PublicResult[] }>("/api/results"),
    refetchInterval: 15000,
  });
  return (
    <main className="mx-auto grid max-w-3xl gap-4 p-4">
      <h1 className="text-2xl font-bold">Results</h1>
      {error && <p role="alert" className="text-err">{error.message}</p>}
      {data?.results.length === 0 && <EmptyState title="No results published yet" />}
      {data?.results.map((r) => <ResultCard key={r.id} result={r} />)}
    </main>
  );
}
