export interface TestVoter {
  firstName: string;
  middleName: string;
  lastName: string;
  licenseNumber: string;
  licenseLevel: 'Student' | 'Non-Professional' | 'Professional';
  birthdate: string; // YYYY-MM-DD
  sex: 'M' | 'F';
  district: string;
  section: string;
  email: string;
  phone: string;
}

const DISTRICTS = ['North', 'South'] as const;
const SECTIONS = ['Alpha', 'Beta', 'Gamma'] as const;
const LEVELS: TestVoter['licenseLevel'][] = ['Professional', 'Non-Professional', 'Student'];
const FIRST_NAMES = [
  'Avery', 'Blake', 'Casey', 'Devon', 'Emery', 'Finley', 'Gray', 'Harper',
  'Indigo', 'Jordan', 'Kai', 'Logan', 'Morgan', 'Noel', 'Oakley', 'Parker',
  'Quinn', 'Riley', 'Sage', 'Taylor',
];
const LAST_NAMES = [
  'Abad', 'Bautista', 'Castro', 'Delgado', 'Enriquez', 'Flores', 'Garcia', 'Hernandez',
  'Ibarra', 'Jimenez', 'Katigbak', 'Lim', 'Mendoza', 'Navarro', 'Ocampo', 'Pascual',
  'Quizon', 'Reyes', 'Santos', 'Torres',
];

function mulberry32(seed: number): () => number {
  let a = seed >>> 0;
  return () => {
    a |= 0;
    a = (a + 0x6d2b79f5) | 0;
    let t = Math.imul(a ^ (a >>> 15), 1 | a);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

/**
 * Generates a deterministic roll of invented voters (never real people).
 */
export function generateRoll(count = 60, seed = 20261207): TestVoter[] {
  const rng = mulberry32(seed);
  const voters: TestVoter[] = [];

  for (let i = 0; i < count; i++) {
    const first = FIRST_NAMES[i % FIRST_NAMES.length];
    const last = LAST_NAMES[Math.floor(i / FIRST_NAMES.length) % LAST_NAMES.length];
    const middle = String.fromCharCode(65 + (i % 26));
    const district = DISTRICTS[i % DISTRICTS.length];
    const section = SECTIONS[i % SECTIONS.length];
    // Ensure at least the first 10 voters are Professional & >= 25 yrs old for nominee eligibility
    const licenseLevel = i < 12 ? 'Professional' : LEVELS[Math.floor(rng() * LEVELS.length)];
    const year = i < 12 ? 1980 + (i % 15) : 1960 + Math.floor(rng() * 44);
    const month = 1 + ((i * 3) % 12);
    const day = 1 + ((i * 5) % 28);
    const pad = (n: number) => String(n).padStart(2, '0');
    const licenseNumber = `TEST-${String(100000 + i).padStart(6, '0')}`;

    voters.push({
      firstName: `${first}${i}`,
      middleName: middle,
      lastName: last,
      licenseNumber,
      licenseLevel,
      birthdate: `${year}-${pad(month)}-${pad(day)}`,
      sex: i % 2 === 0 ? 'M' : 'F',
      district,
      section,
      email: `test.voter.${i}@example.invalid`,
      phone: `0900000${String(1000 + i).slice(-4)}`,
    });
  }

  return voters;
}

export function rollToCsv(voters: TestVoter[]): string {
  const header =
    'first_name,middle_name,last_name,license_number,birth_date,sex,district,section,license_level';
  const rows = voters.map((v) =>
    [
      v.firstName,
      v.middleName,
      v.lastName,
      v.licenseNumber,
      v.birthdate,
      v.sex,
      v.district,
      v.section,
      v.licenseLevel,
    ].join(',')
  );
  return [header, ...rows].join('\n') + '\n';
}

export function badRollCsv(validSample: TestVoter[]): string {
  const header =
    'first_name,middle_name,last_name,license_number,birth_date,sex,district,section,license_level';
  const good = rollToCsv(validSample.slice(0, 2)).split('\n').slice(1, 3);
  const badDate = 'BadDate,A,Voter,TEST-990001,1990-99-99,M,North,Alpha,Professional';
  const dupLic = `DupLic,B,Voter,${validSample[0].licenseNumber},1990-01-01,F,North,Alpha,Professional`;
  const badDistrict = 'BadDist,C,Voter,TEST-990003,1990-01-01,M,Atlantis,Alpha,Professional';
  return [header, ...good, badDate, dupLic, badDistrict].join('\n') + '\n';
}
