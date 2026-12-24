import { useQuery } from "@tanstack/react-query";
import { api } from "../lib/api";
import { Button } from "../ui/Button";
import { useElection } from "./useElection";

interface Sheet {
  election_name: string;
  positions: {
    title: string;
    stages: {
      label: string;
      rows: [string, number][];
      abstain: number;
      invalid: number;
      winner: [string, string] | null;
      merkle_root: string;
      ballot_count: number;
    }[];
    vacancy_history: string[];
    r5_notes: string[];
  }[];
  audit_head_hash: string;
  binary_hash: string;
}

function useElectionData<T>(what: "qr" | "print") {
  const { election } = useElection();
  return useQuery({
    queryKey: [what, election?.id],
    queryFn: () => api<T>(`/api/operator/elections/${election?.id}/${what}`),
    enabled: !!election,
  });
}

const PrintButton = () => (
  <Button className="print:hidden" onClick={() => window.print()}>Print</Button>
);

export function QrPage() {
  const { data, error } = useElectionData<{ url: string; svg: string }>("qr");
  if (error) return <p role="alert" className="text-err">{error.message}</p>;
  if (!data) return <p>Loading…</p>;
  const local = /^https?:\/\/(localhost|127\.)/.test(data.url);
  return (
    <div className="grid justify-items-center gap-4 text-center">
      <h1 className="text-3xl font-bold">Scan to sign up</h1>
      {local && (
        <p className="rounded-lg bg-warnbg px-4 py-3 text-warn print:hidden">
          Phones cannot open this address. Set the voter address under Prepare.
        </p>
      )}
      <img src={`data:image/svg+xml;charset=utf-8,${encodeURIComponent(data.svg)}`} alt="Sign-up QR code" className="size-80 bg-white p-3" />
      <p className="text-2xl font-bold break-all">{data.url}</p>
      <p>Enter your license number and birth date without dashes.</p>
      <PrintButton />
    </div>
  );
}

export function PrintSheet() {
  const { data, error } = useElectionData<Sheet>("print");
  if (error) return <p role="alert" className="text-err">{error.message}</p>;
  if (!data) return <p>Loading…</p>;
  return (
    <div className="grid gap-6">
      <PrintButton />
      <h1 className="text-2xl font-bold">{data.election_name}</h1>
      {data.positions.map((p) => (
        <section key={p.title} className="grid gap-2">
          <h2 className="text-xl font-bold">{p.title}</h2>
          {p.stages.length === 0 && <p>Not published.</p>}
          {p.stages.map((s) => (
            <div key={s.label} className="grid break-inside-avoid gap-1">
              <h3 className="font-semibold">{s.label}</h3>
              <p>{s.winner ? `Winner: ${s.winner[0]}, rule ${s.winner[1]}` : "No winner at this stage."}</p>
              <table className="w-full">
                <tbody>
                  {[...s.rows, ["Abstained", s.abstain] as const, ["Invalid ballots", s.invalid] as const].map(([name, votes]) => (
                    <tr key={name} className="border-t border-divider">
                      <th scope="row" className="text-left font-normal">{name}</th>
                      <td className="text-right tabular-nums">{votes}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
              <p className="text-sm break-all">{s.ballot_count} ballots. Merkle root {s.merkle_root || "(not recorded)"}</p>
            </div>
          ))}
          {[...p.vacancy_history, ...p.r5_notes].map((note, i) => <p key={i} className="text-sm">{note}</p>)}
        </section>
      ))}
      <p className="text-sm break-all">
        Audit chain head {data.audit_head_hash || "(not recorded)"}. Program hash {data.binary_hash || "(not recorded)"}.
      </p>
      <p>Signature: ______________________ Date: ____________</p>
    </div>
  );
}
