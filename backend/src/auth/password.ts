import {
  constantTimeEqualBytes,
  fromBase64Url,
  generateRandomBytes,
  toBase64Url,
} from "./crypto";

export const PBKDF2_ALGORITHM_ID = "pbkdf2-sha256";
export const PBKDF2_ITERATIONS = 100_000;
export const PBKDF2_SALT_BYTES = 16;
export const PBKDF2_HASH_BYTES = 32;
export const MIN_PBKDF2_ITERATIONS = 10_000;
export const MAX_PBKDF2_ITERATIONS = 100_000;

const DUMMY_PASSWORD_HASH =
  "$pbkdf2-sha256$i=100000$AAAAAAAAAAAAAAAAAAAAAA$AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

const encoder = new TextEncoder();

async function derivePbkdf2Sha256(
  password: string,
  salt: Uint8Array<ArrayBuffer>,
  iterations: number,
): Promise<Uint8Array<ArrayBuffer>> {
  const keyMaterial = await crypto.subtle.importKey(
    "raw",
    encoder.encode(password),
    "PBKDF2",
    false,
    ["deriveBits"],
  );
  const derivedBits = await crypto.subtle.deriveBits(
    {
      name: "PBKDF2",
      salt,
      iterations,
      hash: "SHA-256",
    },
    keyMaterial,
    PBKDF2_HASH_BYTES * 8,
  );
  return new Uint8Array(derivedBits);
}

function parsePasswordHash(encoded: string): {
  iterations: number;
  salt: Uint8Array<ArrayBuffer>;
  hash: Uint8Array<ArrayBuffer>;
} | null {
  const parts = encoded.split("$");
  if (parts.length !== 5 || parts[0] !== "" || parts[1] !== PBKDF2_ALGORITHM_ID) {
    return null;
  }
  const iterMatch = /^i=(\d+)$/.exec(parts[2]);
  if (!iterMatch) {
    return null;
  }
  const iterations = Number(iterMatch[1]);
  if (
    !Number.isSafeInteger(iterations) ||
    iterations < MIN_PBKDF2_ITERATIONS ||
    iterations > MAX_PBKDF2_ITERATIONS
  ) {
    return null;
  }
  const salt = fromBase64Url(parts[3]);
  const hash = fromBase64Url(parts[4]);
  if (!salt || !hash || salt.byteLength < PBKDF2_SALT_BYTES || hash.byteLength !== PBKDF2_HASH_BYTES) {
    return null;
  }
  return { iterations, salt, hash };
}

export async function hashPassword(
  password: string,
  iterations: number = PBKDF2_ITERATIONS,
): Promise<string> {
  if (
    !Number.isSafeInteger(iterations) ||
    iterations < MIN_PBKDF2_ITERATIONS ||
    iterations > MAX_PBKDF2_ITERATIONS
  ) {
    throw new RangeError("Invalid PBKDF2 iteration count");
  }
  const salt = generateRandomBytes(PBKDF2_SALT_BYTES);
  const derived = await derivePbkdf2Sha256(password, salt, iterations);
  return `$${PBKDF2_ALGORITHM_ID}$i=${iterations}$${toBase64Url(salt)}$${toBase64Url(derived)}`;
}

export async function verifyPassword(password: string, encodedHash: string): Promise<boolean> {
  const parsed = parsePasswordHash(encodedHash);
  if (!parsed) {
    return false;
  }
  const derived = await derivePbkdf2Sha256(password, parsed.salt, parsed.iterations);
  return constantTimeEqualBytes(derived, parsed.hash);
}

export async function verifyPasswordConstantTime(
  password: string,
  encodedHash: string | null,
): Promise<boolean> {
  if (!encodedHash) {
    await verifyPassword(password, DUMMY_PASSWORD_HASH);
    return false;
  }
  return verifyPassword(password, encodedHash);
}
