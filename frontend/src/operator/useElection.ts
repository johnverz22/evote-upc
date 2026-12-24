import { useQuery } from "@tanstack/react-query";
import { api } from "../lib/api";
import type { ElectionList } from "../lib/types";

/** The open election, or the first one. */
export function useElection() {
  const list = useQuery({ queryKey: ["elections"], queryFn: () => api<ElectionList>("/api/operator/elections") });
  return { list, election: list.data?.elections.find((e) => e.status === "open") ?? list.data?.elections[0] };
}
