import { Card } from "./Card";

/** One published result, as `result_json` on the server writes it. */
export interface PublicResult {
  id: number;
  position_title: string;
  stage_label: string;
  winner: string | null;
  candidates: { name: string; votes: number }[];
  abstain: number;
  invalid: number;
}

export function ResultCard({ result }: { result: PublicResult }) {
  return (
    <Card className="grid gap-3">
      <h2 className="text-[1.25em] font-bold">{result.position_title}</h2>
      <p className="text-muted">{result.stage_label}</p>
      {result.winner && <p className="text-[1.5em] font-bold text-ok">{result.winner} is elected</p>}
      <table className="w-full">
        <tbody>
          {result.candidates.map((c) => (
            <tr key={c.name} className="border-t border-divider">
              <th scope="row" className="py-2 text-left font-normal">{c.name}</th>
              <td className="py-2 text-right tabular-nums">{c.votes}</td>
            </tr>
          ))}
        </tbody>
      </table>
      <p className="text-muted">Abstain {result.abstain}, invalid {result.invalid}</p>
      <p>
        <a className="underline" href={`/api/results/${result.id}/ballots.txt`} download>
          Published ballot list (.txt)
        </a>
      </p>
    </Card>
  );
}
