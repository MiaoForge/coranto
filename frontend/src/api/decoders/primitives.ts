export type JsonRecord = Record<string, unknown>;

export function isRecord(value: unknown): value is JsonRecord {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

export function asRecord(value: unknown, label: string): JsonRecord {
  if (!isRecord(value)) {
    throw new Error(`Expected object for ${label}`);
  }
  return value;
}

export function reqString(obj: JsonRecord, key: string, label: string): string {
  const v = obj[key];
  if (typeof v !== "string") {
    throw new Error(`Expected string at ${label}.${key}`);
  }
  return v;
}

export function optString(obj: JsonRecord, key: string, label: string): string | undefined {
  const v = obj[key];
  if (v === undefined || v === null) {
    return undefined;
  }
  if (typeof v !== "string") {
    throw new Error(`Expected optional string at ${label}.${key}`);
  }
  return v;
}

export function reqNumber(obj: JsonRecord, key: string, label: string): number {
  const v = obj[key];
  if (typeof v !== "number" || !Number.isFinite(v)) {
    throw new Error(`Expected finite number at ${label}.${key}`);
  }
  return v;
}

export function optNumber(obj: JsonRecord, key: string, label: string): number | undefined {
  const v = obj[key];
  if (v === undefined || v === null) {
    return undefined;
  }
  if (typeof v !== "number" || !Number.isFinite(v)) {
    throw new Error(`Expected optional finite number at ${label}.${key}`);
  }
  return v;
}

export function reqBoolean(obj: JsonRecord, key: string, label: string): boolean {
  const v = obj[key];
  if (typeof v !== "boolean") {
    throw new Error(`Expected boolean at ${label}.${key}`);
  }
  return v;
}

export function optBoolean(obj: JsonRecord, key: string, label: string): boolean | undefined {
  const v = obj[key];
  if (v === undefined || v === null) {
    return undefined;
  }
  if (typeof v !== "boolean") {
    throw new Error(`Expected optional boolean at ${label}.${key}`);
  }
  return v;
}

export function decodeStringItem(value: unknown, label: string): string {
  if (typeof value !== "string") {
    throw new Error(`Expected string at ${label}`);
  }
  return value;
}

export function reqArray<T>(
  value: unknown,
  label: string,
  decodeItem: (item: unknown, itemLabel: string) => T,
): T[] {
  if (!Array.isArray(value)) {
    throw new Error(`Expected array for ${label}`);
  }
  return value.map((item, idx) => decodeItem(item, `${label}[${idx}]`));
}

export function reqStringArray(value: unknown, label: string): string[] {
  return reqArray(value, label, decodeStringItem);
}

export function optStringArray(obj: JsonRecord, key: string, label: string): string[] | undefined {
  const v = obj[key];
  if (v === undefined || v === null) {
    return undefined;
  }
  return reqStringArray(v, `${label}.${key}`);
}

export function decodeStringRecord(value: unknown, label: string): Record<string, string> {
  const obj = asRecord(value, label);
  const out: Record<string, string> = {};
  for (const [key, entry] of Object.entries(obj)) {
    if (typeof entry !== "string") {
      throw new Error(`Expected string value at ${label}.${key}`);
    }
    out[key] = entry;
  }
  return out;
}

export function optStringRecord(
  obj: JsonRecord,
  key: string,
  label: string,
): Record<string, string> | undefined {
  const v = obj[key];
  if (v === undefined || v === null) {
    return undefined;
  }
  return decodeStringRecord(v, `${label}.${key}`);
}

/**
 * Builds a strict runtime enum validator without type assertions or `any`.
 */
export function makeEnumDecoder<const T extends readonly string[]>(
  typeName: string,
  allowed: T,
): (value: unknown, label: string) => T[number] {
  return (value: unknown, label: string): T[number] => {
    const match = allowed.find((item) => item === value);
    if (match !== undefined) {
      return match;
    }
    throw new Error(`Invalid ${typeName} at ${label}`);
  };
}
