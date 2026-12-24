import { ApiError } from "../lib/api.ts";
import type { Pending } from "./storage.ts";

export type Outcome =
  /** The same bytes can be sent again; `after` seconds means do it unasked. */
  | { kind: "retry"; message: string; after: number | null; unsure: boolean }
  /** The voter must unlock again, or this phone's standing changed. */
  | { kind: "unlock"; message: string }
  /** Final. `keepCode` when the server may already hold this ballot. */
  | { kind: "refused"; message: string; keepCode: boolean };

/** What to do when sending a ballot fails. */
export function submitFailure(error: unknown, pending: Pending): Outcome {
  if (!(error instanceof ApiError)) {
    return {
      kind: "retry",
      message: "Connection lost. Send again: your vote will not be counted twice.",
      after: null,
      unsure: true,
    };
  }
  if (error.code === "busy") {
    return {
      kind: "retry",
      message: error.message,
      after: error.retryAfter ?? 2,
      unsure: pending.unsure,
    };
  }
  if (error.status === 401 || error.code.startsWith("device_")) {
    return { kind: "unlock", message: error.message };
  }
  if (
    ["closed", "already_voted", "not_eligible", "malformed_ballot", "ballot_refused"].includes(
      error.code,
    )
  ) {
    // The server answers "closed" before it looks for the code, so after a lost
    // reply it cannot say whether the first attempt was recorded.
    if (error.code === "closed" && pending.unsure) {
      return {
        kind: "refused",
        message:
          "This position has closed. Show the code below to the operator to check your vote.",
        keepCode: true,
      };
    }
    return { kind: "refused", message: error.message, keepCode: false };
  }
  return { kind: "retry", message: error.message, after: null, unsure: true };
}
