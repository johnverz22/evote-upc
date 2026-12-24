/**
 * What must survive a reload, kept in this tab only (`sessionStorage`).
 *
 * Never the choice in readable form: a ballot waiting to be sent is already
 * sealed to the server's key.
 */

/** A ballot that was sent but not yet answered. */
export interface Pending {
  session_id: number;
  inclusion_code: string;
  sealed_payload: string;
  /** An earlier attempt may have reached the server. */
  unsure: boolean;
}

export interface Receipt {
  inclusion_code: string;
  qr_svg: string;
}

export type SavedReceipt = Receipt & {
  /** `Date.now()` when the receipt arrived. */
  at: number;
};

const PENDING = "evote-pending";
const RECEIPT = "evote-receipt";

/** How long a receipt stays on screen, as on the old ballot page. */
export const RECEIPT_MS = 60_000;

function read<T>(key: string): T | null {
  try {
    const text = sessionStorage.getItem(key);
    return text ? (JSON.parse(text) as T) : null;
  } catch {
    return null;
  }
}

/** A ballot read back after a reload may already be at the server. */
export function loadPending(): Pending | null {
  const pending = read<Pending>(PENDING);
  return pending && { ...pending, unsure: true };
}

/** Throws when the browser cannot keep it: then the ballot must not be sent. */
export function savePending(pending: Pending): void {
  sessionStorage.setItem(PENDING, JSON.stringify(pending));
}

export function loadReceipt(now = Date.now()): SavedReceipt | null {
  const receipt = read<SavedReceipt>(RECEIPT);
  return receipt && now - receipt.at < RECEIPT_MS ? receipt : null;
}

export function saveReceipt(receipt: SavedReceipt): void {
  try {
    sessionStorage.setItem(RECEIPT, JSON.stringify(receipt));
  } catch {
    // It is still on screen; only a reload would lose it.
  }
}

export function clearPending(): void {
  try {
    sessionStorage.removeItem(PENDING);
  } catch {
    // Nothing was kept.
  }
}

export function clearReceipt(): void {
  try {
    sessionStorage.removeItem(RECEIPT);
  } catch {
    // Nothing was kept.
  }
}
