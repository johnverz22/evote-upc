// Type check only, never bundled: `tsc` fails when a sample and its type differ.
import samples from "./api-samples.json";
import type {
  OkBody,
  Created,
  Account,
  VoterStatus,
  EnrollRecord,
  Ballot,
  PublishedList,
  ElectionList,
  ElectionBody,
  ElectionDetail,
  StagesBody,
  PositionBody,
  PresetBody,
  OrderBody,
  Nominees,
  RollNomineeBody,
  OutsideNomineeBody,
  Roll,
  ImportPreview,
  ImportDone,
  References,
  ReferenceBody,
  Corrections,
  ReasonBody,
  Enrollments,
  Settings,
  Console,
  AuditView,
  SecondsBody,
  VacateBody,
  Started,
  Reconciliation,
  NoteBody,
  Acknowledged,
  Review,
  Top3Body,
  TieBody,
  VerifyBody,
  Verification,
} from "./types";

/** Refuses a key that the type does not have, at any depth. */
type Exact<S, T> = S extends readonly (infer Item)[]
  ? Exact<Item, NonNullable<T> extends readonly (infer U)[] ? U : never>[]
  : S extends object
    ? { [K in keyof S]: K extends keyof NonNullable<T> ? Exact<S[K], NonNullable<T>[K]> : never }
    : S;

interface Samples {
  OkBody: OkBody;
  Created: Created;
  Account: Account;
  VoterStatus: VoterStatus;
  EnrollRecord: EnrollRecord;
  Ballot: Ballot;
  PublishedList: PublishedList;
  ElectionList: ElectionList;
  ElectionBody: ElectionBody;
  ElectionDetail: ElectionDetail;
  StagesBody: StagesBody;
  PositionBody: PositionBody;
  PresetBody: PresetBody;
  OrderBody: OrderBody;
  Nominees: Nominees;
  RollNomineeBody: RollNomineeBody;
  OutsideNomineeBody: OutsideNomineeBody;
  Roll: Roll;
  ImportPreview: ImportPreview;
  ImportDone: ImportDone;
  References: References;
  ReferenceBody: ReferenceBody;
  Corrections: Corrections;
  ReasonBody: ReasonBody;
  Enrollments: Enrollments;
  Settings: Settings;
  Console: Console;
  AuditView: AuditView;
  SecondsBody: SecondsBody;
  VacateBody: VacateBody;
  Started: Started;
  Reconciliation: Reconciliation;
  NoteBody: NoteBody;
  Acknowledged: Acknowledged;
  Review: Review;
  Top3Body: Top3Body;
  TieBody: TieBody;
  VerifyBody: VerifyBody;
  Verification: Verification;
}

export const typed: Samples = samples;
export const exact: Exact<typeof samples, Samples> = samples;
