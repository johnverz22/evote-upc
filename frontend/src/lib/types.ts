/** The bodies of the JSON API. Mirrors `crates/server/src/api/types.rs`. */

export interface OkBody {
  ok: boolean;
}

export interface Created {
  id: number;
}

export interface Account {
  username: string;
}

export interface VoterStatus {
  election: string | null;
  enrollment_open: boolean;
  device: string;
  unlocked: boolean;
}

export interface VoterFields {
  first_name: string;
  middle_name: string | null;
  last_name: string;
  license_number: string;
  birth_date: string;
  sex: string;
  district: string;
  section: string;
}

export interface SectionRef {
  district: string;
  section: string;
}

export interface EnrollRecord {
  voter: VoterFields;
  pending: string[];
  districts: string[];
  sections: SectionRef[];
}

export interface Candidate {
  id: number;
  name: string;
}

export interface Ballot {
  session_id: number;
  position_title: string;
  stage: number;
  stage_label: string;
  public_key: string;
  candidates: Candidate[];
}

export interface PublishedList {
  session_id: number;
  count: number;
  merkle_root: string;
  hashes: string[];
}

export interface ElectionRow {
  id: number;
  name: string;
  date: string;
  scope: string;
  status: string;
}

export interface ElectionList {
  elections: ElectionRow[];
}

export interface ElectionBody {
  name: string;
  date: string;
  scope: string;
  district: string | null;
  new_district: string | null;
  section: string | null;
  new_section: string | null;
}

export interface Position {
  id: number;
  title: string;
  scope_kind: string;
  scope_district: string | null;
  scope_section: string | null;
  scope_label: string;
  min_license_rank: number | null;
  min_age: number | null;
  max_age: number | null;
  sex_rule: string;
  s1_seconds: number;
  s2_seconds: number;
  state: string;
  nominee_count: number;
  has_session: boolean;
}

export interface Preset {
  preset: string;
  title: string;
}

export interface ElectionDetail {
  election: ElectionRow;
  stage1_name: string;
  stage2_name: string;
  stage_seconds: number;
  roll_voters: number;
  enrolled_voters: number;
  pending_approvals: number;
  missing: string[];
  positions: Position[];
  presets: Preset[];
}

export interface StagesBody {
  stage1_name: string;
  stage2_name: string;
  seconds: number;
}

export interface PositionBody {
  title: string;
  scope: string;
  district: string | null;
  section: string | null;
  min_license_rank: number | null;
  min_age: number | null;
  max_age: number | null;
  sex_rule: string;
  s1_seconds: number;
  s2_seconds: number;
}

export interface PresetBody {
  preset: string;
}

export interface OrderBody {
  ids: number[];
}

export interface Nominee {
  id: number;
  voter_id: number | null;
  name: string;
  outside_person: boolean;
  qualified: boolean;
  qualification_reason: string | null;
  exception_reason: string | null;
}

export interface EligibleVoter {
  id: number;
  name: string;
  license_number: string;
  qualified: boolean;
  qualification_reason: string | null;
}

export interface Nominees {
  nominees: Nominee[];
  voters: EligibleVoter[];
}

export interface RollNomineeBody {
  voter_id: number;
  confirm_exception: boolean;
}

export interface OutsideNomineeBody {
  name: string;
  note: string | null;
}

export interface RollVoter {
  first_name: string;
  middle_name: string | null;
  last_name: string;
  license_number: string;
  birth_date: string;
  sex: string;
  district: string;
  section: string;
  license_level: string | null;
}

export interface Roll {
  voters: RollVoter[];
}

export interface ImportRow {
  row: number;
  status: string;
  reasons: string[];
  voter: RollVoter;
}

export interface ImportPreview {
  rows: ImportRow[];
}

export interface ImportDone {
  new: number;
  changed: number;
}

export interface References {
  districts: string[];
  sections: SectionRef[];
  license_levels: string[];
}

export interface ReferenceBody {
  action: string;
  name: string | null;
  district: string | null;
  old_name: string | null;
  levels: string[] | null;
}

export interface Correction {
  id: number;
  voter_name: string;
  field: string;
  old_value: string | null;
  new_value: string | null;
  status: string;
  decided_at: string | null;
  high_risk: boolean;
  post_opening_r_warning: boolean;
}

export interface Corrections {
  corrections: Correction[];
}

export interface ReasonBody {
  reason: string;
}

export interface Enrollment {
  device_id: number;
  voter_name: string;
  section: string;
  enrolled_at: string;
  label: string;
  status: string;
  locked: boolean;
  revoked_reason: string | null;
}

export interface Enrollments {
  enrolled: number;
  roll: number;
  voter_url: string;
  rows: Enrollment[];
}

export interface Settings {
  s1_default_seconds: number;
  s2_default_seconds: number;
  approve_enrollments: boolean;
  voter_address: string;
}

export interface Clock {
  now_utc: string;
  ok: boolean;
  confirmed: boolean;
  jumped: boolean;
}

export interface LiveSession {
  id: number;
  position_id: number;
  stage: number;
  stage_label: string;
  phase: string;
  remaining_ms: number;
  suspended: boolean;
  turnout: number;
  registered: number;
}

export interface ConsolePosition {
  id: number;
  title: string;
  state: string;
  state_label: string;
  registered: number | null;
  nominee_count: number;
  unopposed: boolean;
  start_block: string | null;
  closed_session: number | null;
  counted: boolean;
}

export interface AuditRow {
  at: string;
  actor: string;
  action: string;
}

export interface AuditEntry {
  id: number;
  at: string;
  actor: string;
  action: string;
  detail: string;
}

/** One page of the audit log. `chain` is `verified` or `broken`. */
export interface AuditView {
  chain: string;
  entries: number;
  head_hash: string;
  broken_at: number | null;
  actions: string[];
  rows: AuditEntry[];
  has_older: boolean;
}

/** The Live screen. It never holds a vote count. */
export interface Console {
  election: ElectionRow;
  clock: Clock;
  session: LiveSession | null;
  positions: ConsolePosition[];
  audit: AuditRow[];
}

export interface SecondsBody {
  seconds: number;
}

export interface VacateBody {
  reason: string;
  allow_previous_holder: boolean;
}

export interface Started {
  session_id: number | null;
  unopposed: boolean;
}

export interface Check {
  pass: boolean;
  detail: string;
}

export interface Flag {
  voter_id: number;
  reason: string;
}

export interface Reconciliation {
  r1: Check;
  r2: Check;
  r3: Check;
  flags: Flag[];
  acknowledged: boolean;
  allows_tally: boolean;
  allows_publish: boolean;
  notes: string[];
}

export interface NoteBody {
  note: string;
}

export interface Acknowledged {
  published: boolean;
}

export interface CountRow {
  nominee_id: number;
  name: string;
  votes: number;
}

export interface Top3 {
  ranked: CountRow[];
  tied: number[];
  preselected: number[];
}

/** A counted session. Only the server laptop may read it. */
export interface Review {
  stage: number;
  published: boolean;
  registered: number | null;
  counts: CountRow[];
  abstain: number;
  invalid: number;
  top3: Top3 | null;
  tie: CountRow[] | null;
}

export interface Top3Body {
  advance: number[];
  disqualify: number[];
}

export interface TieBody {
  winner: number;
}

export interface VerifyBody {
  code: string;
}

/** `status` is `counted`, `recorded` or `not_found`. */
export interface Verification {
  status: string;
  position_title: string | null;
  stage: number | null;
  stage_label: string | null;
}
