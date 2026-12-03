import { ApiError, apiRequest } from '../api/httpClient';
import { invalidResponse, isRecord, validDate, validText } from '../api/responseValidation';
import { isArch, isPlatform, type ClientArch, type ClientPlatform } from './clientReleaseApi';

/** Stable error codes from `SyncError::code` on the server. */
export const REPOSITORY_ERROR_CODES = [
  'not_configured', 'disabled', 'encryption_unavailable', 'credential', 'invalid_repository', 'unauthorized', 'not_found',
  'rate_limited', 'upstream', 'network', 'no_release', 'invalid_version', 'no_packages', 'size_mismatch', 'digest_mismatch', 'storage',
] as const;
export type RepositoryErrorCode = typeof REPOSITORY_ERROR_CODES[number];

export interface ReleaseRepository {
  encryptionAvailable: boolean;
  configured: boolean;
  repositoryUrl: string | null;
  enabled: boolean;
  revision: number | null;
  lastCheckedAt: string | null;
  lastStatus: 'succeeded' | 'failed' | null;
  /** Unknown codes from a newer server are kept as `upstream` so the console still shows a failure. */
  lastError: RepositoryErrorCode | null;
  lastVersion: string | null;
  syncing: boolean;
}

export interface ReleaseRepositoryInput {
  repositoryUrl: string;
  enabled: boolean;
  /** Empty keeps the stored token. */
  token: string;
  revision: number | null;
}

export interface RepositoryProbe {
  ok: boolean;
  error: RepositoryErrorCode | null;
  fullName: string | null;
  isPrivate: boolean | null;
  latestVersion: string | null;
  packages: { platform: ClientPlatform; arch: ClientArch; fileName: string }[];
}

const REPOSITORY_KEYS = ['EncryptionAvailable', 'Configured', 'RepositoryUrl', 'Enabled', 'Revision', 'LastCheckedAt', 'LastStatus', 'LastError', 'LastVersion', 'Syncing'];
const PROBE_KEYS = ['Ok', 'Error', 'FullName', 'Private', 'LatestVersion', 'Packages'];
const GITHUB_REPOSITORY = /^https:\/\/[^\s/?#@]+\/[A-Za-z0-9._-]+\/[A-Za-z0-9._-]+?(\.git)?\/?$/u;

/** Mirrors the server's accepted form: `https://<host>/<owner>/<repository>`. */
export function isRepositoryUrl(value: string): boolean {
  return value.length <= 2048 && GITHUB_REPOSITORY.test(value.trim());
}

export async function getReleaseRepository(signal?: AbortSignal): Promise<ReleaseRepository> {
  return toRepository(await apiRequest<unknown>('/Admin/ClientReleases/Repository', signal === undefined ? {} : { signal }));
}

export async function saveReleaseRepository(input: ReleaseRepositoryInput): Promise<ReleaseRepository> {
  const token = input.token.trim();
  if (!isRepositoryUrl(input.repositoryUrl) || /\s/u.test(token)) throw new ApiError(400, 'validation', 'Repository settings are invalid.');
  return toRepository(await apiRequest<unknown>('/Admin/ClientReleases/Repository', {
    method: 'PUT',
    body: JSON.stringify({ RepositoryUrl: input.repositoryUrl.trim(), Enabled: input.enabled, Token: token.length === 0 ? null : token, Revision: input.revision }),
  }));
}

export async function deleteReleaseRepository(revision: number): Promise<void> {
  await apiRequest('/Admin/ClientReleases/Repository', { method: 'DELETE', body: JSON.stringify({ Revision: revision }) });
}

/** Tests the typed URL and token; omitted values fall back to the stored settings. */
export async function testReleaseRepository(repositoryUrl: string, token: string): Promise<RepositoryProbe> {
  const value = await apiRequest<unknown>('/Admin/ClientReleases/Repository/Test', {
    method: 'POST',
    body: JSON.stringify({ RepositoryUrl: repositoryUrl.trim() || null, Token: token.trim() || null }),
  });
  if (!isRecord(value) || !exactKeys(value, PROBE_KEYS) || typeof value.Ok !== 'boolean' || !Array.isArray(value.Packages) || !optionalText(value.FullName, 200) || !(value.Private === null || typeof value.Private === 'boolean') || !optionalText(value.LatestVersion, 255)) {
    throw invalidResponse('repository test');
  }
  const packages = value.Packages.map((item: unknown) => {
    if (!isRecord(item) || !exactKeys(item, ['Platform', 'Arch', 'FileName']) || !isPlatform(item.Platform) || !isArch(item.Arch) || !validText(item.FileName, 255)) throw invalidResponse('repository package');
    return { platform: item.Platform, arch: item.Arch, fileName: item.FileName };
  });
  return {
    ok: value.Ok,
    error: value.Error === null ? null : errorCode(value.Error),
    fullName: value.FullName as string | null,
    isPrivate: value.Private,
    latestVersion: value.LatestVersion as string | null,
    packages,
  };
}

/** Starts a background synchronization; poll `getReleaseRepository` for the outcome. */
export async function syncReleaseRepository(): Promise<boolean> {
  const value = await apiRequest<unknown>('/Admin/ClientReleases/Repository/Sync', { method: 'POST' });
  if (!isRecord(value) || !exactKeys(value, ['Started']) || typeof value.Started !== 'boolean') throw invalidResponse('repository sync');
  return value.Started;
}

function toRepository(value: unknown): ReleaseRepository {
  if (!isRecord(value) || !exactKeys(value, REPOSITORY_KEYS) || typeof value.EncryptionAvailable !== 'boolean' || typeof value.Configured !== 'boolean' || !optionalText(value.RepositoryUrl, 2048) || typeof value.Enabled !== 'boolean' || !(value.Revision === null || (typeof value.Revision === 'number' && Number.isInteger(value.Revision) && value.Revision > 0)) || !(value.LastCheckedAt === null || validDate(value.LastCheckedAt)) || !(value.LastStatus === null || value.LastStatus === 'succeeded' || value.LastStatus === 'failed') || !(value.LastError === null || typeof value.LastError === 'string') || !optionalText(value.LastVersion, 64) || typeof value.Syncing !== 'boolean') {
    throw invalidResponse('release repository');
  }
  return {
    encryptionAvailable: value.EncryptionAvailable,
    configured: value.Configured,
    repositoryUrl: value.RepositoryUrl as string | null,
    enabled: value.Enabled,
    revision: value.Revision,
    lastCheckedAt: value.LastCheckedAt,
    lastStatus: value.LastStatus,
    lastError: value.LastError === null ? null : errorCode(value.LastError),
    lastVersion: value.LastVersion as string | null,
    syncing: value.Syncing,
  };
}

function errorCode(value: unknown): RepositoryErrorCode {
  return typeof value === 'string' && (REPOSITORY_ERROR_CODES as readonly string[]).includes(value) ? value as RepositoryErrorCode : 'upstream';
}

function optionalText(value: unknown, max: number): boolean { return value === null || validText(value, max); }
function exactKeys(value: Record<string, unknown>, keys: string[]): boolean { const actual = Object.keys(value); return actual.length === keys.length && keys.every((key) => Object.hasOwn(value, key)); }
