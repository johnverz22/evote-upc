import { useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { api, ApiError } from "../lib/api";
import { useToast } from "../ui/Toast";

/** Posts one operator action, then reloads what is on screen. */
export function useAction() {
  const client = useQueryClient();
  const toast = useToast();
  const [busy, setBusy] = useState(false);
  const run = async (path: string, body: unknown = {}) => {
    setBusy(true);
    try {
      await api(path, body);
      return true;
    } catch (error) {
      toast(error instanceof Error ? error.message : "That did not work.", "err");
      if (error instanceof ApiError && error.status === 401) await client.resetQueries();
      return false;
    } finally {
      await client.invalidateQueries();
      setBusy(false);
    }
  };
  return { busy, run };
}
