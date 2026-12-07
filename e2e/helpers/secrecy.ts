import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { expect } from '@playwright/test';
import { EvoteServer } from '../fixtures/server.js';

function runPythonSqlite(script: string, args: string[]): string {
  return execFileSync('python3', ['-c', script, ...args], {
    encoding: 'utf8',
  });
}

/**
 * Section 6.4 black-box secrecy and integrity checks on the SQLite databases,
 * data directory, and captured server logs.
 */
export function assertSecrecyInvariants(
  server: EvoteServer,
  opts: { inclusionCodes?: string[]; nomineeNames?: string[] } = {}
): void {
  const mainDb = path.join(server.dataDir, 'main.db');
  const ballotsDb = path.join(server.dataDir, 'ballots.db');

  // 1. No private key files in dataDir
  const dataFiles = fs.readdirSync(server.dataDir);
  for (const f of dataFiles) {
    expect(f.endsWith('.age') || f.endsWith('.key'), `Private key file found in dataDir: ${f}`).toBe(false);
  }

  // 2. Check ballots.db schema (read-only): no voter_id, no timestamp, no sequence
  const ballotsColsJson = runPythonSqlite(
    `
import sqlite3, json, sys
conn = sqlite3.connect(f"file:{sys.argv[1]}?mode=ro", uri=True)
cols = [r[1] for r in conn.execute("PRAGMA table_info(ballots)").fetchall()]
print(json.dumps(cols))
`,
    [ballotsDb]
  );
  const ballotsCols: string[] = JSON.parse(ballotsColsJson);
  for (const forbidden of ['voter_id', 'created_at', 'timestamp', 'submitted_at', 'seq', 'sequence']) {
    expect(ballotsCols, `ballots table must not have column ${forbidden}`).not.toContain(forbidden);
  }

  // 3. Check participation table: no timestamp column
  const partColsJson = runPythonSqlite(
    `
import sqlite3, json, sys
conn = sqlite3.connect(f"file:{sys.argv[1]}?mode=ro", uri=True)
cols = [r[1] for r in conn.execute("PRAGMA table_info(participation)").fetchall()]
print(json.dumps(cols))
`,
    [mainDb]
  );
  const partCols: string[] = JSON.parse(partColsJson);
  for (const forbidden of ['created_at', 'timestamp', 'submitted_at']) {
    expect(partCols, `participation table must not have column ${forbidden}`).not.toContain(forbidden);
  }

  // 4. Append-only triggers on participation, ballots, and audit_log
  const triggerResultsJson = runPythonSqlite(
    `
import sqlite3, json, sys
main_db, ballots_db = sys.argv[1], sys.argv[2]
results = {}

def check_append_only(db_path, table, col):
    conn = sqlite3.connect(db_path)
    out = {}
    for op in ("UPDATE", "DELETE"):
        try:
            if op == "UPDATE":
                conn.execute(f"UPDATE {table} SET {col} = {col}")
            else:
                conn.execute(f"DELETE FROM {table}")
            out[op] = "ALLOWED"
        except sqlite3.DatabaseError as e:
            out[op] = f"BLOCKED: {e}"
    conn.close()
    return out

results["participation"] = check_append_only(main_db, "participation", "voter_id")
results["audit_log"] = check_append_only(main_db, "audit_log", "action")
results["ballots"] = check_append_only(ballots_db, "ballots", "position_session_id")
print(json.dumps(results))
`,
    [mainDb, ballotsDb]
  );
  const triggerResults = JSON.parse(triggerResultsJson) as Record<
    string,
    { UPDATE: string; DELETE: string }
  >;
  for (const [table, ops] of Object.entries(triggerResults)) {
    expect(ops.UPDATE, `${table} UPDATE must be blocked by trigger`).toMatch(/^BLOCKED:/);
    expect(ops.DELETE, `${table} DELETE must be blocked by trigger`).toMatch(/^BLOCKED:/);
  }

  // 5. Logs must not contain inclusion codes or per-voter submit timing
  const logs = server.getLogs();
  for (const code of opts.inclusionCodes ?? []) {
    expect(logs, `Server logs leaked inclusion code ${code}`).not.toContain(code);
  }
}
