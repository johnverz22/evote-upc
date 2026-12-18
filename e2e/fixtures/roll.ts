import { deflateRawSync } from 'node:zlib';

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

function crc32(buf: Buffer): number {
  let c = 0xffffffff;
  for (let i = 0; i < buf.length; i++) {
    c ^= buf[i];
    for (let k = 0; k < 8; k++) {
      c = (c >>> 1) ^ (c & 1 ? 0xedb88320 : 0);
    }
  }
  return (c ^ 0xffffffff) >>> 0;
}

function buildZip(entries: { name: string; data: Buffer }[]): Buffer {
  const locals: Buffer[] = [];
  const centrals: Buffer[] = [];
  let offset = 0;

  for (const { name, data } of entries) {
    const nameBuf = Buffer.from(name, 'utf8');
    const compressed = deflateRawSync(data);
    const crc = crc32(data);

    const local = Buffer.alloc(30 + nameBuf.length);
    local.writeUInt32LE(0x04034b50, 0);
    local.writeUInt16LE(20, 4);
    local.writeUInt16LE(0, 6);
    local.writeUInt16LE(8, 8); // deflate
    local.writeUInt16LE(0, 10);
    local.writeUInt16LE(0, 12);
    local.writeUInt32LE(crc, 14);
    local.writeUInt32LE(compressed.length, 18);
    local.writeUInt32LE(data.length, 22);
    local.writeUInt16LE(nameBuf.length, 26);
    local.writeUInt16LE(0, 28);
    nameBuf.copy(local, 30);
    locals.push(local, compressed);

    const central = Buffer.alloc(46 + nameBuf.length);
    central.writeUInt32LE(0x02014b50, 0);
    central.writeUInt16LE(20, 4);
    central.writeUInt16LE(20, 6);
    central.writeUInt16LE(0, 8);
    central.writeUInt16LE(8, 10);
    central.writeUInt16LE(0, 12);
    central.writeUInt16LE(0, 14);
    central.writeUInt32LE(crc, 16);
    central.writeUInt32LE(compressed.length, 20);
    central.writeUInt32LE(data.length, 24);
    central.writeUInt16LE(nameBuf.length, 28);
    central.writeUInt16LE(0, 30);
    central.writeUInt16LE(0, 32);
    central.writeUInt16LE(0, 34);
    central.writeUInt16LE(0, 36);
    central.writeUInt32LE(0, 38);
    central.writeUInt32LE(offset, 42);
    nameBuf.copy(central, 46);
    centrals.push(central);

    offset += local.length + compressed.length;
  }

  const centralBuf = Buffer.concat(centrals);
  const eocd = Buffer.alloc(22);
  eocd.writeUInt32LE(0x06054b50, 0);
  eocd.writeUInt16LE(0, 4);
  eocd.writeUInt16LE(0, 6);
  eocd.writeUInt16LE(entries.length, 8);
  eocd.writeUInt16LE(entries.length, 10);
  eocd.writeUInt32LE(centralBuf.length, 12);
  eocd.writeUInt32LE(offset, 16);
  eocd.writeUInt16LE(0, 20);

  return Buffer.concat([...locals, centralBuf, eocd]);
}

function xmlEscape(s: string): string {
  return s
    .replaceAll('&', '&amp;')
    .replaceAll('<', '&lt;')
    .replaceAll('>', '&gt;')
    .replaceAll('"', '&quot;');
}

export function rollToXlsx(voters: TestVoter[]): Buffer {
  const rows: string[][] = [
    [
      'first_name',
      'middle_name',
      'last_name',
      'license_number',
      'birth_date',
      'sex',
      'district',
      'section',
      'license_level',
    ],
    ...voters.map((v) => [
      v.firstName,
      v.middleName,
      v.lastName,
      v.licenseNumber,
      v.birthdate,
      v.sex,
      v.district,
      v.section,
      v.licenseLevel,
    ]),
  ];

  const colLetter = (idx: number) => String.fromCharCode(65 + idx);
  const sheetRows = rows
    .map((cells, rIdx) => {
      const rNum = rIdx + 1;
      const cellXml = cells
        .map(
          (val, cIdx) =>
            `<c r="${colLetter(cIdx)}${rNum}" t="inlineStr"><is><t>${xmlEscape(val)}</t></is></c>`
        )
        .join('');
      return `<row r="${rNum}">${cellXml}</row>`;
    })
    .join('');

  const sheetXml =
    '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>' +
    '<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">' +
    `<sheetData>${sheetRows}</sheetData></worksheet>`;

  const workbookXml =
    '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>' +
    '<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" ' +
    'xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">' +
    '<sheets><sheet name="Roll" sheetId="1" r:id="rId1"/></sheets></workbook>';

  const relsXml =
    '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>' +
    '<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">' +
    '<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>' +
    '</Relationships>';

  const wbRelsXml =
    '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>' +
    '<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">' +
    '<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>' +
    '</Relationships>';

  const contentTypesXml =
    '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>' +
    '<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">' +
    '<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>' +
    '<Default Extension="xml" ContentType="application/xml"/>' +
    '<Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>' +
    '<Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>' +
    '</Types>';

  return buildZip([
    { name: '[Content_Types].xml', data: Buffer.from(contentTypesXml, 'utf8') },
    { name: '_rels/.rels', data: Buffer.from(relsXml, 'utf8') },
    { name: 'xl/workbook.xml', data: Buffer.from(workbookXml, 'utf8') },
    { name: 'xl/_rels/workbook.xml.rels', data: Buffer.from(wbRelsXml, 'utf8') },
    { name: 'xl/worksheets/sheet1.xml', data: Buffer.from(sheetXml, 'utf8') },
  ]);
}
